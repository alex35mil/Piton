//! A session's gates: the workflow's approval points, each one waiting for the user or proceeding on its own. Chosen by
//! whoever starts the session, kept on its record (a chat's on the chat), changed only by the user, and read by the
//! workflow through `facts`.

use serde::{Deserialize, Serialize};

/// What the workflow does at one gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GateMode {
    /// Stop and ask the user.
    Wait,
    /// Continue without asking.
    Proceed,
}

/// Every gate the workflow has, each with its mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gates {
    /// A Task's plan approval. An issue carrying the plan gate label waits whatever this says.
    pub plan: GateMode,
    /// Submitting: commit, push, and the pull request.
    pub submit: GateMode,
    /// Shipping: the merge, Done, and cleanup.
    pub ship: GateMode,
}

impl Default for Gates {
    /// Today's behavior: a plan waits only when its issue carries the label; submitting and shipping wait for the user.
    fn default() -> Self {
        Self {
            plan: GateMode::Proceed,
            submit: GateMode::Wait,
            ship: GateMode::Wait,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_shape_and_defaults() {
        let json = serde_json::to_value(Gates::default()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"plan": "proceed", "submit": "wait", "ship": "wait"})
        );
        assert!(serde_json::from_value::<Gates>(serde_json::json!({"plan": "wait", "submit": "wait"})).is_err());
        assert!(
            serde_json::from_value::<Gates>(
                serde_json::json!({"plan": "wait", "submit": "wait", "ship": "wait", "merge": "wait"})
            )
            .is_err()
        );
    }
}
