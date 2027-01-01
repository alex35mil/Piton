//! Failed starts, for every way a session's run can fail: deciding who handles one (`session::failed_start`), telling the
//! agent that started it, the chat that manages it, and the user, telling the user later when the agent hasn't retried it,
//! and that agent's retry (`agent/failed_starts.rs`). What's kept is in `state/failed_starts.rs`.

use std::{sync::Arc, time::Duration};

use serde::Serialize;

use super::{Daemon, RetryAnswers, RouteError, StartRefusal};
use crate::{
    config::{PermissionMode, tables::sessions::SessionPermission},
    messages::{Recipient, events::ChildEvent},
    notifications::Trigger,
    project::deletion::DeletionState,
    session::{
        self, Record, SessionKey, StartedBy, StepError,
        failed_start::{FailedStart, Handling, NextStep, NoRetry, Remedy, told_as},
        lock,
    },
};

/// Why an agent can't retry a session, for it to tell the user.
#[derive(Debug, Clone, Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RetryRefusal {
    /// Another agent's to retry, the user's alone, or no failed start of anything this agent started.
    #[error("session {session} has no failed start this agent may retry")]
    NotYours { session: SessionKey },
    #[error("session {session} is {state}: only a failed start is retried")]
    NotFailed { session: SessionKey, state: &'static str },
    #[error("session {session} was retried already: it's the user's now")]
    RetriedAlready { session: SessionKey },
    #[error("only the user can settle this one: {error}")]
    TheUsers { error: String },
    #[error("off: `start_session = \"deny\"` in [sessions.permissions]")]
    Denied,
    #[error("{message}")]
    Settings { message: String },
    /// The limit on working sessions. The retry isn't used up.
    #[error("{refusal}")]
    Start { refusal: StartRefusal },
    #[error("{error}")]
    Route { error: RouteError },
}

/// What came of keeping something about a session's failed start.
enum Keeping {
    Kept,
    /// The session was deleted meanwhile: there's nothing to keep, and nothing to tell anyone.
    SessionGone,
    /// The database didn't take it: a later restart or retry won't know of it, so the user is told now.
    Failed,
}

impl Daemon {
    /// The agent that may retry session `record`'s failed start, one at most, so two never compete for it. A session an
    /// agent started is that agent's until it has run, and no one's once that agent is gone. The user's own, and one
    /// that ran before, is the managing chat's: an agent isn't woken for a resume of what it started long ago.
    fn retrying_agent(&self, record: &Record) -> Option<Recipient> {
        match Self::starter(record) {
            Some(starter) => Some(starter).filter(|starter| self.takes_messages(*starter)),
            None => self.managing_chat(record.key).map(|chat| Recipient::Chat { chat }),
        }
    }

    /// The agent that started `record`, while the session has never run.
    fn starter(record: &Record) -> Option<Recipient> {
        match (record.placement.on_first_run(), record.started_by) {
            (true, StartedBy::Chat { chat }) => Some(Recipient::Chat { chat }),
            (true, StartedBy::Session { session }) => Some(Recipient::Session { session }),
            (true, StartedBy::User) | (false, _) => None,
        }
    }

    /// Session `key`'s run just failed: the agent that may retry it, the chat that manages it, and the user hear it, each
    /// as [`Handling`] says.
    pub(super) fn start_failed(self: &Arc<Self>, key: SessionKey) {
        let Some(record) = self.records.get(key) else { return };
        let Some(error) = record.placement.failure() else {
            return;
        };
        let agent = self.retrying_agent(&record);
        let handling = Handling::of(
            self.failed_start(key),
            Remedy::of(error),
            record.started_by,
            agent.is_some(),
        );
        let Some(handling) = handling else { return };
        let start = FailedStart::handled(handling, session::now_ms());
        // Before the agent hears it, so its retry finds it.
        let kept = match self.keep_failed_start(key, start) {
            Keeping::Kept => true,
            Keeping::Failed => false,
            Keeping::SessionGone => return,
        };
        let tell = |to: Recipient| {
            let event = ChildEvent::StartFailed {
                error: error.to_string(),
                next: NextStep::of(handling, agent == Some(to)),
            };
            self.notify_agent(key, to, event)
        };
        let agent_told = agent.is_some_and(tell);
        let manager = self.managing_chat(key).map(|chat| Recipient::Chat { chat });
        if let Some(manager) = manager.filter(|manager| agent != Some(*manager)) {
            tell(manager);
        }
        match (start, kept && agent_told) {
            (FailedStart::WithAgent { tell_at }, true) => self.tell_unless_retried(key, tell_at),
            (FailedStart::WithAgent { .. }, false) => self.hand_to_user(key, error),
            (FailedStart::WithUser | FailedStart::Retried, _) => self.tell_failed_start(key, error),
        }
    }

    /// At start: the runs the last daemon's end interrupted (`interrupted`) just failed, and the ones left with an
    /// agent before it still reach the user in time.
    pub(super) fn failed_starts_at_start(self: &Arc<Self>, interrupted: Vec<SessionKey>) {
        let kept = lock(&self.state).failed_starts().unwrap_or_else(|e| {
            crate::log!("failed starts: can't read them: {e}");
            Vec::new()
        });
        for (key, start) in kept {
            match start {
                FailedStart::WithAgent { tell_at } => self.tell_unless_retried(key, tell_at),
                FailedStart::WithUser | FailedStart::Retried => {}
            }
        }
        for key in interrupted {
            self.start_failed(key);
        }
    }

    /// Session `key` runs, or its failed start was discarded: its next failure is a new one.
    pub(super) fn failed_start_over(&self, key: SessionKey) {
        if let Err(e) = lock(&self.state).delete_failed_start(key) {
            crate::log!("session {key}: can't forget its failed start: {e}");
        }
    }

    /// Session `key`'s failed start is retried: another failure is the user's.
    pub(super) fn failed_start_retried(&self, key: SessionKey) {
        self.keep_failed_start(key, FailedStart::Retried);
    }

    /// Session `by`'s agent retries session `key`'s failed start, in place, once, when it's the one that may. It answers
    /// nothing for the user, and asks nothing: the start itself was approved.
    pub async fn retry_failed_start(self: &Arc<Self>, by: SessionKey, key: SessionKey) -> Result<(), RetryRefusal> {
        let not_yours = || RetryRefusal::NotYours { session: key };
        let agent = self.recipient_of(by).ok_or_else(not_yours)?;
        let record = self.records.get(key).ok_or_else(not_yours)?;
        if self.retrying_agent(&record) != Some(agent) {
            return Err(not_yours());
        }
        let project = record.project;
        match self.session_permission(&project, SessionPermission::StartSession) {
            Ok(PermissionMode::Allow | PermissionMode::Ask) => {}
            Ok(PermissionMode::Deny) => return Err(RetryRefusal::Denied),
            Err(message) => return Err(RetryRefusal::Settings { message }),
        }
        // Its steps hold the lock while they run: someone retried it.
        let held = self
            .records
            .lock_of(key)
            .try_lock_owned()
            .map_err(|_| RetryRefusal::NotFailed {
                session: key,
                state: "creating",
            })?;
        let record = self.records.get(key).ok_or_else(not_yours)?;
        // The user is deleting its worker, or decides about one whose deletion failed.
        match self.session_deletion(&record) {
            Some(DeletionState::Deleting | DeletionState::Clearing) => {
                return Err(RetryRefusal::NotFailed {
                    session: key,
                    state: "deleting",
                });
            }
            Some(DeletionState::Failed { message }) => {
                return Err(RetryRefusal::TheUsers {
                    error: format!("its worker wasn't deleted: {message}"),
                });
            }
            Some(DeletionState::NotCleared { message }) => {
                return Err(RetryRefusal::TheUsers {
                    error: format!("its worker was deleted, but not all of its files: {message}"),
                });
            }
            None => {}
        }
        let Some(error) = record.placement.failure() else {
            return Err(RetryRefusal::NotFailed {
                session: key,
                state: record.placement.name(),
            });
        };
        FailedStart::agent_may_retry(self.failed_start(key), error).map_err(|no| match no {
            NoRetry::RetriedAlready => RetryRefusal::RetriedAlready { session: key },
            NoRetry::TheUsers => RetryRefusal::TheUsers {
                error: error.to_string(),
            },
        })?;
        self.under_cap(&project, || self.retry_held(key, RetryAnswers::default(), held))
            .await
            .map_err(|refusal| RetryRefusal::Start { refusal })?
            .map_err(|error| RetryRefusal::Route { error })?;
        crate::log!("session {key}: retried by {agent:?}");
        Ok(())
    }

    /// Tells the user about session `key`'s failed start at `tell_at` (Unix ms), unless it's retried or gone by then.
    fn tell_unless_retried(self: &Arc<Self>, key: SessionKey, tell_at: u64) {
        let daemon = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(tell_at.saturating_sub(session::now_ms()))).await;
            if daemon.records.get(key).is_none() {
                return;
            }
            let _held = daemon.records.lock_of(key).lock_owned().await;
            match daemon.failed_start(key) {
                // The one this waited for, not a later failure's.
                Some(FailedStart::WithAgent { tell_at: at }) if at == tell_at => {}
                Some(FailedStart::WithAgent { .. } | FailedStart::WithUser | FailedStart::Retried) | None => return,
            }
            let Some(record) = daemon.records.get(key) else { return };
            let Some(error) = record.placement.failure() else {
                return;
            };
            crate::log!("session {key}: no agent retried it: telling the user");
            daemon.hand_to_user(key, error);
        });
    }

    /// Session `key`'s failed start, which an agent had, is the user's now.
    fn hand_to_user(self: &Arc<Self>, key: SessionKey, error: &StepError) {
        match self.keep_failed_start(key, FailedStart::WithUser) {
            Keeping::Kept | Keeping::Failed => self.tell_failed_start(key, error),
            Keeping::SessionGone => {}
        }
    }

    fn tell_failed_start(self: &Arc<Self>, key: SessionKey, error: &StepError) {
        self.notify(key, &Trigger::StartFailed { why: told_as(error) });
    }

    fn failed_start(&self, key: SessionKey) -> Option<FailedStart> {
        lock(&self.state).failed_start(key).unwrap_or_else(|e| {
            crate::log!("session {key}: can't read its failed start: {e}");
            None
        })
    }

    fn keep_failed_start(&self, key: SessionKey, start: FailedStart) -> Keeping {
        match lock(&self.state).put_failed_start(key, start) {
            Ok(true) => Keeping::Kept,
            Ok(false) => Keeping::SessionGone,
            Err(e) => {
                crate::log!("session {key}: can't keep its failed start: {e}");
                Keeping::Failed
            }
        }
    }
}
