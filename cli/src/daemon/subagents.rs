//! The agents that work for a session (`session/subagent.rs`): what the code that runs one says of it, and those whose
//! session's pi is gone. Nobody is left to say how these ended, so they're recorded as stopped. Otherwise a review that a
//! restart cut off would be shown as running forever.

use serde_json::{Map, Value};

use super::{Daemon, lock};
use crate::{
    session::{
        SessionKey, now_ms,
        subagent::{SubagentEnd, SubagentId, SubagentKind, SubagentModel},
        usage::{Used, UsedBy},
    },
    state::RunOf,
    work::ItemError,
};

/// Why something said of a subagent isn't kept.
#[derive(Debug, thiserror::Error)]
pub enum SubagentError {
    /// It isn't this session's, or it ended.
    #[error("this session has no running subagent {}", .0.0)]
    NotRunning(SubagentId),
    #[error("the record says nothing was used")]
    NoUsage,
    #[error(transparent)]
    State(#[from] ItemError),
}

impl Daemon {
    pub fn subagent_started(
        &self,
        session: SessionKey,
        kind: SubagentKind,
        runs_on: &SubagentModel,
    ) -> Result<SubagentId, SubagentError> {
        Ok(lock(&self.state).start_subagent(session, kind, runs_on, now_ms())?)
    }

    /// `subagent`'s pi wrote `record`, which has usage, in its run that started at `run_started`.
    pub fn subagent_reported(
        &self,
        session: SessionKey,
        subagent: SubagentId,
        run_started: u64,
        record: &Map<String, Value>,
    ) -> Result<(), SubagentError> {
        let state = lock(&self.state);
        let runs_on = state
            .running_subagent(session, subagent)?
            .ok_or(SubagentError::NotRunning(subagent))?
            .runs_on;
        let current = || {
            Some(UsedBy::Model {
                model: runs_on.model,
                thinking: runs_on.thinking,
            })
        };
        let used = Used::of_record(record, current).ok_or(SubagentError::NoUsage)?;
        let run = RunOf {
            session,
            subagent: Some(subagent),
            started_at: run_started,
        };
        Ok(state.add_usage(run, &used, now_ms()).map_err(ItemError::from)?)
    }

    pub fn subagent_ended(
        &self,
        session: SessionKey,
        subagent: SubagentId,
        end: SubagentEnd,
    ) -> Result<(), SubagentError> {
        let state = lock(&self.state);
        state
            .running_subagent(session, subagent)?
            .ok_or(SubagentError::NotRunning(subagent))?;
        Ok(state.end_subagent(subagent, end, now_ms())?)
    }

    /// Session `key`'s pi ended, and its subagents with it.
    pub(super) fn subagents_pi_ended(&self, key: SessionKey) {
        if let Err(e) = lock(&self.state).stop_subagents_of(key, now_ms()) {
            crate::log!("session {key}: can't record that its subagents stopped: {e}");
        }
    }

    /// No pi runs yet: what's left running is from a daemon that ended without saying so.
    pub(super) fn subagents_at_start(&self) {
        if let Err(e) = lock(&self.state).stop_all_subagents(now_ms()) {
            crate::log!("can't record that the last run's subagents stopped: {e}");
        }
    }
}
