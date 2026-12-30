//! What blocks a started workflow entity: the other work that has to finish first ([`BlockerKey`]), and whether the entity
//! waits for it or the user said to go on ([`Hold`]). Only open blockers are kept: one that finished is dropped, so an entity
//! is blocked exactly when one is left that it waits for. With a tracker its relations are the truth, and the workflow tools
//! report what they read there; a relation with a local Task is Piton's alone. `state/blockers.rs` keeps them,
//! `daemon/blockers.rs` tells the agent that nothing blocks its work any more.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::{Lifecycle, TrackerItem, TrackerItemId, TrackerItemStatus, WorkflowEntityRef};
use crate::session::SessionKey;

/// A blocker as stored: a tracker item, or a local Task's entity (its row). A tracked entity is always its item.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BlockerKey {
    TrackerItem { item: TrackerItemId },
    Task { entity: i64 },
}

/// What an open blocker does to the entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hold {
    /// The entity waits for it.
    Waits,
    /// The user said to go on without waiting.
    Waived,
}

/// How far a blocker is, as a workflow tool read it on the tracker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Standing {
    /// Its Status, one the configuration maps.
    Status {
        lifecycle: Lifecycle,
    },
    /// Off the board, or at a Status the configuration doesn't map: the tracker's own state says.
    Open,
    Closed,
}

/// A tracker item that blocks, as read.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemBlocker {
    pub item: TrackerItem,
    pub standing: Standing,
}

/// A blocker a workflow tool adds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewBlocker {
    TrackerItem(ItemBlocker),
    /// The work at this directory.
    Directory(PathBuf),
}

/// What a workflow tool does to an entity's blockers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockerChange {
    /// The tracker's relations as just read: they replace the kept ones with tracker items.
    Read {
        blockers: Vec<ItemBlocker>,
    },
    Add {
        blocker: NewBlocker,
    },
    Remove {
        blocker: WorkflowEntityRef,
    },
    /// The user said to go on despite the ones open now.
    Waive,
}

/// An open blocker, for whoever reads them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BlockerView {
    #[serde(flatten)]
    pub blocker: ShownBlocker,
    pub hold: Hold,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ShownBlocker {
    TrackerItem {
        item: TrackerItem,
    },
    /// A local Task, by its directory (relative to `.piton/.local/`).
    Task {
        directory: PathBuf,
        title: String,
    },
}

impl ShownBlocker {
    /// `#12 Fix login`, or a local Task's title.
    pub fn name(&self) -> String {
        match self {
            ShownBlocker::TrackerItem { item } => item_name(item),
            ShownBlocker::Task { title, .. } => title.clone(),
        }
    }
}

/// An item as a sentence names it.
pub fn item_name(item: &TrackerItem) -> String {
    match &item.reference {
        Some(reference) => format!("{reference} {}", item.title),
        None => item.title.clone(),
    }
}

/// An entity nothing blocks any more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unblocked {
    /// The work, as a sentence names it.
    pub name: String,
    /// The sessions on it, newest first: its agent is one of them.
    pub sessions: Vec<SessionKey>,
    pub why: UnblockedBy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnblockedBy {
    /// The last blockers finished: their names.
    Finished(Vec<String>),
    /// The last relation was removed.
    Removed,
}

/// Whether work at this Status is finished, so it blocks nothing: Done or Canceled. None when the configuration doesn't map
/// the Status.
pub fn finished(status: &TrackerItemStatus) -> Option<bool> {
    match status {
        TrackerItemStatus::Lifecycle { lifecycle } => Some(match lifecycle {
            Lifecycle::Done | Lifecycle::Canceled => true,
            Lifecycle::Backlog | Lifecycle::Todo | Lifecycle::InProgress | Lifecycle::InReview => false,
        }),
        TrackerItemStatus::Unmapped { .. } => None,
    }
}
