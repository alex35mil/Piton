//! A subagent: an agent that works for one session, where that session runs, and reports back to it. A reviewer is one
//! (`work/review.rs` has its reviews). The user sees it inside its session. `state/subagents.rs` keeps them.
//!
//! ```text
//!   Running ──▶ Done | Failed | Stopped
//! ```

use super::SessionKey;
use crate::pi::models::{ModelRef, ThinkingLevel};

/// A subagent's row, unique on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
pub struct SubagentId(pub u64);

/// What a subagent is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentKind {
    Review,
}

/// What a subagent runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentModel {
    pub model: ModelRef,
    /// None: the model's own default.
    pub thinking: Option<ThinkingLevel>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentState {
    Running,
    Ended { end: SubagentEnd, at: u64 },
}

/// How a subagent ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentEnd {
    /// It answered.
    Done,
    /// It ended without an answer its session can use.
    Failed,
    /// Its session's pi ended first, so nobody can say what became of it.
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subagent {
    pub id: SubagentId,
    /// The session it worked for, which may be deleted by now.
    pub session: SessionKey,
    pub kind: SubagentKind,
    pub runs_on: SubagentModel,
    pub state: SubagentState,
    pub started_at: u64,
}
