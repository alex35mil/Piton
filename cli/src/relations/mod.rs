//! Work relations: how sessions, tracker items, workflow entities, branches, pull requests, and workers link, and
//! the last-known state of tracker items and pull requests. The model lives here; `state/relations.rs` keeps it in the state
//! database, `daemon/relations.rs` runs the operations every caller shares, and `agent/relations.rs` answers a
//! session's workflow tools over `agent.sock`. Each link is a named, typed relation, never a generic graph.
//!
//! - [`tracker_item`]: a tracker item's stable ID and its facts as last seen.
//! - [`workflow_entity`]: Epics, Tasks, and parent Tasks: planned or started, their branch contracts, their pull
//!   requests.
//! - [`state`]: last-known Status, PR state, and checks, with their source and time, and when a new value
//!   replaces what's kept.
//! - [`stage`]: where a started entity's work stands, what the user sees of it, and the Status worked out from it.
//! - [`publication`]: what that Status still owes the tracker.
//! - [`blocker`]: what has to finish before a started entity's work goes on.
//! - [`refusal`]: why a request was refused.
//! - [`work`]: what the daemon's readers take from them: a work item's base, its plan, pull requests, and children,
//!   the items a session took up, the parents.

pub mod blocker;
pub mod publication;
mod refusal;
pub mod stage;
mod state;
mod tracker_item;
mod work;
pub mod workflow_entity;

pub use self::{
    publication::{CHECKED_AFTER_MS, Finish, Publication, Seen},
    refusal::{RelationError, RelationRefusal},
    stage::{SessionWork, ShownStage},
    state::{Change, INTENT_HOLDS_MS, ItemRead, Keeping, Kept, KeptItem, Lifecycle, Source, TrackerItemStatus, keep},
    tracker_item::{TrackerItem, TrackerItemId, TrackerItemView},
    work::{
        ChildRecord, LinkedRecord, LocalWork, ParentKind, ParentRecord, RecordedPullRequest, SessionTrackerItem,
        WorkBase, WorkRecord,
    },
    workflow_entity::{
        ChildView, FoundPart, OwnerView, ParentView, Part, PartsRead, PullRequestFacts, PullRequestView, Repository,
        WorkflowEntityFacts, WorkflowEntityKind, WorkflowEntityOwner, WorkflowEntityRef, WorkflowEntityShape,
        WorkflowEntityStart, WorkflowEntityState, WorkflowEntitySummary, WorkflowEntityView, WorkflowState,
    },
};

/// A source's worker as the state database keeps it: its folder, the item it's for, and its base branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerRow {
    pub path: std::path::PathBuf,
    /// The stable ID of what it's for (an incoming pull request's too), as its creation was given it.
    pub item: Option<String>,
    /// None for a clone Piton has no record of making: only its folder is known.
    pub base: Option<String>,
}
