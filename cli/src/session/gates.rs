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

impl Gates {
    /// Every gate waits: for gates nobody can say.
    pub const ALL_WAIT: Self = Self {
        plan: true,
        submit: true,
        ship: true,
    };

    /// What an Epic or a parent Task takes from gates that weren't chosen for it (the configured defaults, or the ones a
    /// session had before its work became the parent's): the same plan and submit. Its ship decides whether it completes
    /// without asking, which only the user turns off, for that parent: it waits.
    pub fn for_parent(self) -> Self {
        Self { ship: true, ..self }
    }

    /// These, with the user's `changes`.
    pub fn with(self, changes: GateChanges) -> Self {
        Self {
            plan: changes.plan.unwrap_or(self.plan),
            submit: changes.submit.unwrap_or(self.submit),
            ship: changes.ship.unwrap_or(self.ship),
        }
    }
}

/// The gates the user changed, each as it is from now on. The others stay as they are, not as the app showed them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateChanges {
    #[serde(default)]
    pub plan: Option<bool>,
    #[serde(default)]
    pub submit: Option<bool>,
    #[serde(default)]
    pub ship: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_parent_s_ship_waits_whatever_it_takes_the_rest_from() {
        let unattended = Gates {
            plan: true,
            submit: false,
            ship: false,
        };
        assert_eq!(
            unattended.for_parent(),
            Gates {
                plan: true,
                submit: false,
                ship: true,
            }
        );
        assert_eq!(Gates::default().for_parent(), Gates::default());
    }

    #[test]
    fn a_change_leaves_the_other_gates_as_they_are() {
        let changes: GateChanges = serde_json::from_value(serde_json::json!({"plan": true})).unwrap();
        assert_eq!(
            Gates::default().with(changes),
            Gates {
                plan: true,
                ..Gates::default()
            }
        );
        let unattended = Gates {
            plan: false,
            submit: false,
            ship: false,
        };
        assert_eq!(
            unattended.with(changes),
            Gates {
                plan: true,
                ..unattended
            }
        );
        assert!(serde_json::from_value::<GateChanges>(serde_json::json!({"merge": true})).is_err());
    }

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
