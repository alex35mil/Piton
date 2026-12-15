//! A session's gates: the workflow's approval points, each waiting for the user or not. Chosen by whoever starts the
//! session, kept on its record (a chat's on the chat), changed only by the user, and read by the workflow through
//! `facts`. A gate is `true` when it waits for the user, as the plan gate label marks an issue.

use serde::{Deserialize, Serialize};

/// Every gate the workflow has: `true` waits for the user's approval there, `false` goes on without asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gates {
    /// A Task's plan approval. An issue carrying the plan gate label waits whatever this says.
    pub plan: bool,
    /// Submitting: commit, push, and the pull request.
    pub submit: bool,
    /// Shipping: the merge, Done, and cleanup.
    pub ship: bool,
}

impl Default for Gates {
    /// Today's behavior: a plan waits only when its issue carries the label; submitting and shipping wait for the user.
    fn default() -> Self {
        Self {
            plan: false,
            submit: true,
            ship: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_shape_and_defaults() {
        let json = serde_json::to_value(Gates::default()).unwrap();
        assert_eq!(json, serde_json::json!({"plan": false, "submit": true, "ship": true}));
        assert!(serde_json::from_value::<Gates>(serde_json::json!({"plan": true, "submit": true})).is_err());
        assert!(
            serde_json::from_value::<Gates>(serde_json::json!({"plan": "wait", "submit": true, "ship": true})).is_err()
        );
        assert!(
            serde_json::from_value::<Gates>(
                serde_json::json!({"plan": true, "submit": true, "ship": true, "merge": true})
            )
            .is_err()
        );
    }
}
