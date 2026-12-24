//! Why the session's agent stops for the user: the agent says so (`request_user`), or the workflow where the work waits
//! for an approval. A session has at most one; it goes with the run it was made in, and is told when that run settles
//! (`session/task/attention.rs`). It decides and approves nothing.

use serde::{Deserialize, Serialize};

/// What the user is needed for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserRequestReason {
    Decision,
    Approval,
    Blocked,
    Review,
}

impl UserRequestReason {
    /// How a notification starts.
    pub fn label(self) -> &'static str {
        match self {
            UserRequestReason::Decision => "Your decision",
            UserRequestReason::Approval => "Your approval",
            UserRequestReason::Blocked => "Blocked",
            UserRequestReason::Review => "Your review",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserRequest {
    pub reason: UserRequestReason,
    /// What's needed, in a line.
    pub headline: String,
    /// What the user has to know to answer. Without it, the reply says.
    #[serde(default)]
    pub context: Option<String>,
}
