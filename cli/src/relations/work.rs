//! What the daemon's readers take from the relations: a work item's base branch, for a new worker ([`WorkBase`]); its
//! published plan, pull requests, and children, for its session's widgets ([`WorkRecord`]); the items a session
//! took up, for its Work widget's History and the session list ([`SessionTrackerItem`]); and each parent's children, for the session
//! list's groups ([`ParentRecord`]). `state/relations.rs` answers them.

use serde::Serialize;

use super::{Kept, ShownStage, TrackerItemId, TrackerItemStatus, TrackerItemView};
use crate::session::{
    SessionKey,
    context::{Checks, PullState},
};

/// Where a work item's base came from in the relations, with the branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkBase {
    /// A started Task: the branch it starts from.
    Task { branch: String },
    /// A planned Task not started yet: its parent's child base (the umbrella branch under `umbrella`, else the base).
    PlannedTask { branch: String },
    /// An Epic or a parent Task itself: its umbrella branch when it has one, else its base.
    Parent { branch: String },
}

impl WorkBase {
    pub fn into_branch(self) -> String {
        match self {
            WorkBase::Task { branch } | WorkBase::PlannedTask { branch } | WorkBase::Parent { branch } => branch,
        }
    }
}

/// What the relations say about a work item, for its session's widgets.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkRecord {
    /// How far it is ([`ChildRecord::status`]).
    pub status: Option<TrackerItemStatus>,
    /// Why that Status isn't on the tracker yet, when the last try to write it failed.
    pub unpublished: Option<String>,
    /// The open blockers it waits for, while it's being planned or done.
    pub blocked_by: Vec<LinkedRecord>,
    /// The published plan's page (a GitHub issue comment, a Linear document).
    pub plan: Option<String>,
    /// Its own pull requests, in the order they were recorded.
    pub pull_requests: Vec<RecordedPullRequest>,
    /// An Epic's or a parent Task's children, planned and started, in plan order; none for a Task.
    pub children: Vec<ChildRecord>,
}

/// Work the Work widget names beside the session's own: what it's called, who works on it, and where it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedRecord {
    /// None for a local Task, which has only its title.
    pub item: Option<TrackerItemId>,
    pub reference: Option<String>,
    pub title: String,
    pub url: Option<String>,
    /// The sessions that work on it now, newest first, archived ones too: which one to open is the daemon's
    /// (`daemon/linked_work.rs`).
    pub sessions: Vec<SessionKey>,
    /// Its stage as one with no agent running shows it; for work that never started here, how it finished on the tracker.
    pub stage: Option<ShownStage>,
}

/// A local Task a session works on: it has no tracker item, so its title names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalWork {
    pub title: String,
    pub work: WorkRecord,
}

/// One of a parent's children, for its Work: its item with its kept state, how far it is, and its latest pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildRecord {
    pub item: TrackerItemView,
    pub link: LinkedRecord,
    /// Worked out from its stage once it started here, else the tracker's Status as last known; none when neither says.
    pub status: Option<TrackerItemStatus>,
    pub pull_request: Option<RecordedPullRequest>,
}

/// An item a session took up, in the order it did: its item with its kept state, its pull requests in the order they
/// were recorded, and when what it shows last changed (its latest PR's state, else the item's Status; Unix ms), from
/// the change log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTrackerItem {
    pub item: TrackerItemView,
    pub link: LinkedRecord,
    /// How far it is ([`ChildRecord::status`]).
    pub status: Option<TrackerItemStatus>,
    pub pull_requests: Vec<RecordedPullRequest>,
    pub changed_at: Option<u64>,
}

/// A pull request the relations record, with its last-known state and checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedPullRequest {
    pub repository: super::Repository,
    pub number: u64,
    pub url: String,
    pub part: Option<super::Part>,
    pub state: Option<Kept<PullState>>,
    pub checks: Option<Kept<Option<Checks>>>,
}

/// A parent of work: an Epic or a parent Task, with its children's items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentRecord {
    pub item: TrackerItemId,
    /// `#12`, `ENG-12`; none for a Linear Project.
    pub reference: Option<String>,
    pub title: String,
    pub kind: ParentKind,
    /// Its children's items, planned and started, in plan order.
    pub children: Vec<TrackerItemId>,
    /// How far it is ([`ChildRecord::status`]).
    pub status: Option<TrackerItemStatus>,
}

impl ParentRecord {
    /// Whether its work is still going: not Done or Canceled. A Status nothing has said, or one the configuration
    /// doesn't map, counts as going.
    pub fn open(&self) -> bool {
        use super::Lifecycle;
        match &self.status {
            Some(TrackerItemStatus::Lifecycle {
                lifecycle: Lifecycle::Done | Lifecycle::Canceled,
            }) => false,
            Some(TrackerItemStatus::Lifecycle {
                lifecycle: Lifecycle::Backlog | Lifecycle::Todo | Lifecycle::InProgress | Lifecycle::InReview,
            })
            | Some(TrackerItemStatus::Unmapped { .. })
            | None => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParentKind {
    Epic,
    Task,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relations::{Lifecycle, TrackerItemStatus};

    #[test]
    fn a_parent_is_going_until_done_or_canceled() {
        let parent = |status| ParentRecord {
            item: "github:o/r#1".parse().unwrap(),
            reference: Some("#1".into()),
            title: "E".into(),
            kind: ParentKind::Epic,
            children: Vec::new(),
            status,
        };
        let lifecycle = |lifecycle| Some(TrackerItemStatus::Lifecycle { lifecycle });
        assert!(parent(None).open(), "nothing said yet");
        assert!(parent(lifecycle(Lifecycle::InProgress)).open());
        assert!(parent(Some(TrackerItemStatus::Unmapped { name: "Blocked".into() })).open());
        assert!(!parent(lifecycle(Lifecycle::Done)).open());
        assert!(!parent(lifecycle(Lifecycle::Canceled)).open());
    }
}
