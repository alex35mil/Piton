//! What the session's sandbox closes (`sandbox_limits`): pi's process asks when it has something run outside that sandbox
//! and must keep it to the same limits. Taken from the policy the session started with, so nothing is resolved again,
//! least of all from inside the sandbox. It never asks the user.

use serde::Serialize;

use crate::{daemon::Daemon, launch::sandbox::Limits, session::SessionKey};

/// What's answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SandboxLimitsAnswer {
    Sandboxed(Limits),
    /// A host session.
    NotSandboxed,
    Ended,
}

pub fn answer(daemon: &Daemon, session: SessionKey) -> SandboxLimitsAnswer {
    match daemon.session(session) {
        Some(handle) => match handle.limits {
            Some(limits) => SandboxLimitsAnswer::Sandboxed((*limits).clone()),
            None => SandboxLimitsAnswer::NotSandboxed,
        },
        None => SandboxLimitsAnswer::Ended,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::sandbox::Passage;

    /// The lines the pi package reads.
    #[test]
    fn the_answer_s_lines() {
        let line = |answer: &SandboxLimitsAnswer| serde_json::to_value(answer).unwrap();
        let limits = Limits {
            network: Passage::Open,
            listening: Passage::Closed,
            closed_to_reading: Vec::new(),
        };
        assert_eq!(
            line(&SandboxLimitsAnswer::Sandboxed(limits)),
            serde_json::json!({
                "type": "sandboxed", "network": "open", "listening": "closed", "closed_to_reading": [],
            })
        );
        assert_eq!(
            line(&SandboxLimitsAnswer::NotSandboxed),
            serde_json::json!({ "type": "not_sandboxed" })
        );
    }
}
