//! Something the user should hear that needs nothing from them: the agent says so (`tell_user`), or the workflow when an
//! Epic or a parent Task is finished. A session has at most one, the last said. It's told when the run settles
//! (`session/task/attention.rs`), and unlike a request (`user_request.rs`) the work going on doesn't take it back.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserNews {
    /// What happened, in a line.
    pub headline: String,
    /// What the user has to know about it. Without it, the reply says.
    #[serde(default)]
    pub context: Option<String>,
}
