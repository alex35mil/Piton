//! Subagents whose session's pi is gone: nobody is left to say how they ended, so they're recorded as stopped. Otherwise a
//! review that a restart cut off would be shown as running forever.

use super::{Daemon, lock};
use crate::session::{SessionKey, now_ms};

impl Daemon {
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
