//! An item's page as the apps show it, in parts, so a change sends only what it changed: the item itself, and each comment,
//! attempt, document, file, and blocker. A document's text and a file's content are asked for by themselves.
//! `state/shown_items.rs` reads the parts.

use serde::Serialize;

use super::{
    attempt::{AttemptId, StageName},
    authorship::WrittenWith,
    blocker::{BlockedBy, Followed, Hold},
    comment::{CommentAuthor, CommentId},
    item::{ItemId, ItemKind, ItemState, Mover},
    shown::{Choices, ItemLink, ShownPriority},
};
use crate::{
    project::identity::ProjectRef,
    session::context::{Checks, PullState},
    work_files::{DocumentConflict, DocumentId, RevisionNumber},
};

/// A page's parts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "part", rename_all = "snake_case")]
pub enum PagePart {
    Item(Box<PageItem>),
    Comment(PageComment),
    Attempt(PageAttempt),
    Document(PageDocument),
    File(PageFile),
    Blocker(PageBlocker),
    Subtasks { items: Vec<ItemLink> },
    History { changes: Vec<PageChange> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageItem {
    pub id: ItemId,
    pub project: ProjectRef,
    pub name: String,
    /// Its number in Piton, also when it goes by another name: `P-12`.
    pub number: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub title: String,
    pub text: String,
    /// What an agent wrote the text with; none of the user's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written_with: Option<WrittenWith>,
    pub kind: ItemKind,
    pub state: ItemState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<StageName>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<ShownPriority>,
    pub labels: Vec<String>,
    /// The keys of the label groups it should still have one of.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_labels: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<ItemLink>,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<u64>,
    pub choices: Choices,
    pub can: Can,
    /// Why it can't be changed now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locked: Option<String>,
}

/// What the user can do with an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Can {
    pub moves: Vec<ItemState>,
    /// Put it under another item.
    pub take_parent: bool,
    pub take_subtasks: bool,
    /// Say that the work goes on although something blocks it.
    pub waive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageComment {
    pub id: CommentId,
    pub author: CommentAuthor,
    pub text: String,
    pub created_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<u64>,
    /// Whether the user can edit it.
    pub editable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageAttempt {
    pub id: AttemptId,
    /// Its number in the item, from 1.
    pub number: u32,
    pub stage: StageName,
    /// The branch that's only its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub in_parts: bool,
    pub deliveries: Vec<PageDelivery>,
    pub started_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    /// What of its work folder isn't saved, and why.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<PageProblem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageProblem {
    /// Below the attempt's folder; none: it's about the whole folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageDelivery {
    /// Its place in its attempt, from 1.
    pub position: u32,
    /// What a part does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub branch: String,
    pub target: String,
    pub state: ShownDelivery,
    pub pull_requests: Vec<PagePullRequest>,
}

/// Where a delivery stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ShownDelivery {
    Open,
    Submitted,
    Merged {
        #[serde(skip_serializing_if = "Option::is_none")]
        commit: Option<String>,
        at: u64,
    },
    Dropped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PagePullRequest {
    pub number: u64,
    pub url: String,
    pub title: String,
    /// None until it's read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<PullState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks: Option<Checks>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageDocument {
    pub id: DocumentId,
    pub attempt: AttemptId,
    /// Below the attempt's folder: `plan.md`.
    pub path: String,
    /// The revision it shows.
    pub shown: RevisionNumber,
    /// Versions that clash with the shown one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<DocumentConflict>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageFile {
    pub attempt: AttemptId,
    pub path: String,
    /// Names its content, which is asked for by it (`item.file`).
    pub content: String,
    pub size: u64,
    pub at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageBlocker {
    pub by: BlockedBy,
    pub name: String,
    pub title: String,
    /// The project it's in, when that's another one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub hold: Hold,
    /// Of an issue that isn't an item: whether Piton still hears of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub followed: Option<Followed>,
}

/// One entry of an item's history, of its state or an attempt's stage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageChange {
    pub became: Became,
    pub by: Mover,
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Became {
    State { state: ItemState },
    Stage { attempt: AttemptId, stage: StageName },
}
