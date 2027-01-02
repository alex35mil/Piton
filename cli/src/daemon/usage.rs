//! Keeping what a session's runs used, as its pi reports it. A reviewer's comes through the channel (`subagents.rs`).

use super::{Daemon, lock};
use crate::{
    session::{SessionKey, now_ms, usage::ResponseUsage},
    state::RunOf,
};

impl Daemon {
    /// A response of session `key`'s own agent ended. Saved at once, so a run that's cut off has what it used until then.
    pub(super) fn response_used(&self, key: SessionKey, response: &ResponseUsage) {
        let now = now_ms();
        let run = RunOf {
            session: key,
            subagent: None,
            started_at: response.run_started.unwrap_or(now),
        };
        if let Err(e) = lock(&self.state).add_usage(run, &response.used, now) {
            crate::log!("session {key}: can't save what a response used: {e}");
        }
    }
}
