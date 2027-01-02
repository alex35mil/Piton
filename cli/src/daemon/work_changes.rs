//! The user's changes of their work from an app ([`WorkChange`]). They go through the operations an agent's change does,
//! `State::change_item` and its siblings, with the rules the project has now, as the user's. Each has the app's own key, so
//! one that's sent again is applied once (`State::once`).

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{Daemon, work_files::WorkFilesError};
use crate::{
    project::identity::ProjectId,
    session::{lock, now_ms},
    state::{ChangeKey, State, StateError, Within},
    work::{
        AttemptId, Beside, BlockedBy, BlockerChange, CommentAuthor, CommentId, Edit, FoundItem, ItemChange, ItemError,
        ItemId, ItemKind, ItemRefusal, ItemRules, ItemState, Mover, NewBlocker, NewItem, Revision, TaskKind, Writer,
    },
    work_files::{RevisionNumber, SeenConflict, WorkPath},
};

/// What the user does in an app.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkChange {
    /// A new item, last in the order.
    Add {
        project: ProjectId,
        kind: NewKind,
        title: String,
        #[serde(default)]
        text: String,
        state: ItemState,
        #[serde(default)]
        priority: Option<u32>,
        #[serde(default)]
        parent: Option<ItemId>,
        #[serde(default)]
        labels: Vec<String>,
    },
    Title {
        item: ItemId,
        #[serde(flatten)]
        words: NewWords,
    },
    Text {
        item: ItemId,
        #[serde(flatten)]
        words: NewWords,
    },
    /// What a Task is.
    Kind {
        item: ItemId,
        work: TaskKind,
    },
    State {
        item: ItemId,
        to: ItemState,
    },
    Priority {
        item: ItemId,
        place: Option<u32>,
    },
    Parent {
        item: ItemId,
        parent: Option<ItemId>,
    },
    AddLabel {
        item: ItemId,
        label: String,
    },
    RemoveLabel {
        item: ItemId,
        label: String,
    },
    /// Right above or below another one.
    Place {
        item: ItemId,
        side: Side,
        other: ItemId,
    },
    Comment {
        item: ItemId,
        text: String,
    },
    EditComment {
        comment: CommentId,
        #[serde(flatten)]
        words: NewWords,
    },
    /// The item waits for another one from now on.
    Block {
        item: ItemId,
        by: ItemId,
    },
    Unblock {
        item: ItemId,
        by: BlockedBy,
    },
    /// The work goes on although something blocks it.
    Waive {
        item: ItemId,
    },
    EditDocument {
        attempt: AttemptId,
        path: String,
        /// The revision the text was written from; none for a new document.
        base: Option<RevisionNumber>,
        text: String,
    },
    /// The user's choice between two versions of a document, or a text of their own.
    SettleDocument {
        attempt: AttemptId,
        seen: SeenConflict,
        text: String,
    },
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NewKind {
    Task {
        #[serde(default)]
        work: Option<TaskKind>,
    },
    Epic,
}

/// Where an item goes beside another one: an agent's move says it too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Above,
    Below,
}

/// New words, and the ones they were written from.
#[derive(Debug, Clone, Deserialize)]
pub struct NewWords {
    from: String,
    to: String,
    /// The user wrote all of it anew, so none of it is an agent's any more.
    #[serde(default)]
    anew: bool,
}

impl NewWords {
    fn edit(self) -> Edit {
        Edit {
            from: self.from,
            to: self.to,
        }
    }

    /// These words put together with what's there `now`, and whose they are then. Written anew, they're only the user's when
    /// nothing else got into them.
    fn onto(self, now: &str) -> (Edit, Revision) {
        let (anew, written) = (self.anew, self.to.clone());
        let edit = self.edit().onto(now);
        let revision = match anew && edit.to == written {
            true => Revision::UserRewrite,
            false => Revision::UserEdit,
        };
        (edit, revision)
    }
}

/// Why a change wasn't applied. Nothing changed.
#[derive(Debug, thiserror::Error)]
pub enum WorkChangeError {
    #[error(transparent)]
    Work(#[from] ItemError),
    #[error(transparent)]
    Files(#[from] WorkFilesError),
    /// The project's folder or its settings can't be read.
    #[error("{0}")]
    Project(String),
    #[error("{0:?} isn't a path in a work folder")]
    Path(String),
}

impl From<StateError> for WorkChangeError {
    fn from(error: StateError) -> Self {
        WorkChangeError::Work(error.into())
    }
}

/// What the app gets to know of a refusal besides the message.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ChangeRefusal<'a> {
    /// The words changed since, in the same lines: both versions, for the user to put together.
    Changed {
        now: &'a str,
        yours: &'a str,
    },
    Other,
}

impl WorkChangeError {
    pub fn refusal(&self) -> ChangeRefusal<'_> {
        match self {
            WorkChangeError::Work(ItemError::Refused(ItemRefusal::Changed { now, refused })) => {
                ChangeRefusal::Changed { now, yours: refused }
            }
            WorkChangeError::Work(ItemError::Refused(_) | ItemError::State(_))
            | WorkChangeError::Files(_)
            | WorkChangeError::Project(_)
            | WorkChangeError::Path(_) => ChangeRefusal::Other,
        }
    }
}

impl WorkChange {
    /// The project it's in.
    fn project(&self, state: &State) -> Result<ProjectId, ItemError> {
        let of = |item: ItemId| Ok(state.item(item)?.ok_or(ItemRefusal::UnknownItem)?.project);
        match self {
            WorkChange::Add { project, .. } => Ok(*project),
            WorkChange::Title { item, .. }
            | WorkChange::Text { item, .. }
            | WorkChange::Kind { item, .. }
            | WorkChange::State { item, .. }
            | WorkChange::Priority { item, .. }
            | WorkChange::Parent { item, .. }
            | WorkChange::AddLabel { item, .. }
            | WorkChange::RemoveLabel { item, .. }
            | WorkChange::Place { item, .. }
            | WorkChange::Comment { item, .. }
            | WorkChange::Block { item, .. }
            | WorkChange::Unblock { item, .. }
            | WorkChange::Waive { item } => of(*item),
            WorkChange::EditComment { comment, .. } => of(state.item_comment(*comment)?.item),
            WorkChange::EditDocument { attempt, .. } | WorkChange::SettleDocument { attempt, .. } => {
                let attempt = state.attempt(*attempt)?.ok_or(ItemRefusal::UnknownAttempt)?;
                Ok(attempt.project)
            }
        }
    }
}

impl Daemon {
    /// Applies `change` unless `key` was applied before: the item it's about, and the count of changes it's in
    /// (`Daemon::work_sent`). Reads the project's settings: call it from a blocking task.
    pub fn change_work(&self, key: &ChangeKey, change: WorkChange) -> Result<(ItemId, u64), WorkChangeError> {
        let project = {
            let state = lock(&self.state);
            if let Some(item) = state.applied(key)? {
                return Ok((item, state.work_changes()));
            }
            change.project(&state)?
        };
        let rules = self.item_rules(project).map_err(WorkChangeError::Project)?;
        let rules = Arc::new(rules);
        self.show_rules(project, &rules);
        if let WorkChange::State { item, to } = &change {
            self.save_before_move(*item, *to)?;
        }
        let item = match change {
            WorkChange::EditDocument {
                attempt,
                path,
                base,
                text,
            } => {
                let path = WorkPath::parse(&path).map_err(|_| WorkChangeError::Path(path))?;
                self.edit_document(attempt, &path, base, &text, &Writer::User, Some(key))?;
                item_of(&lock(&self.state), attempt)?
            }
            WorkChange::SettleDocument { attempt, seen, text } => {
                self.settle_document(attempt, seen, &text, &Writer::User, Some(key))?;
                item_of(&lock(&self.state), attempt)?
            }
            change @ (WorkChange::Add { .. }
            | WorkChange::Title { .. }
            | WorkChange::Text { .. }
            | WorkChange::Kind { .. }
            | WorkChange::State { .. }
            | WorkChange::Priority { .. }
            | WorkChange::Parent { .. }
            | WorkChange::AddLabel { .. }
            | WorkChange::RemoveLabel { .. }
            | WorkChange::Place { .. }
            | WorkChange::Comment { .. }
            | WorkChange::EditComment { .. }
            | WorkChange::Block { .. }
            | WorkChange::Unblock { .. }
            | WorkChange::Waive { .. }) => {
                let at = now_ms();
                let state = lock(&self.state);
                state.once(key, at, || apply(&state, change, &rules, at))?
            }
        };
        Ok((item, lock(&self.state).work_changes()))
    }

    /// The items a search finds, of `project` or of all.
    pub fn find_items(&self, query: &str, project: Option<ProjectId>) -> Result<Vec<FoundItem>, ItemError> {
        let within = Within {
            project,
            ..Within::default()
        };
        lock(&self.state).find_items(query, &within)
    }

    /// What `project`'s configuration says about its items now, or why it can't be read.
    pub(super) fn item_rules(&self, project: ProjectId) -> Result<ItemRules, String> {
        let place = self.project_place(project).map_err(|e| e.to_string())?;
        let config = self.place_config(&place)?;
        ItemRules::of(&config).map_err(ToString::to_string)
    }
}

fn item_of(state: &State, attempt: AttemptId) -> Result<ItemId, ItemError> {
    Ok(state.attempt_item(attempt)?.ok_or(ItemRefusal::UnknownAttempt)?)
}

/// One change of the items' tables, as the user's. The item it's about.
fn apply(state: &State, change: WorkChange, rules: &ItemRules, at: u64) -> Result<ItemId, ItemError> {
    let by = Mover::User;
    let (item, change) = match change {
        WorkChange::Add {
            project,
            kind,
            title,
            text,
            state: to,
            priority,
            parent,
            labels,
        } => {
            let new = NewItem {
                project,
                kind: match kind {
                    NewKind::Task { work } => ItemKind::Task { kind: work },
                    NewKind::Epic => ItemKind::Epic,
                },
                title,
                text,
                writer: Writer::User,
                state: to,
                by,
                priority,
                parent,
                labels,
            };
            return Ok(state.add_item(new, rules, at)?.id);
        }
        WorkChange::Comment { item, text } => {
            return Ok(state
                .add_item_comment(item, CommentAuthor::User, &text, rules, at)?
                .item);
        }
        WorkChange::EditComment { comment, words } => {
            let (edit, revision) = words.onto(&state.item_comment(comment)?.text);
            return Ok(state.edit_item_comment(comment, edit, revision, rules, at)?.item);
        }
        WorkChange::Block { item, by: other } => {
            state.change_item_blockers(item, BlockerChange::Add(NewBlocker::Item(other)), by, at)?;
            return Ok(item);
        }
        WorkChange::Unblock { item, by: blocker } => {
            let remove = BlockerChange::Remove {
                blocker,
                by_attempt: None,
            };
            state.change_item_blockers(item, remove, by, at)?;
            return Ok(item);
        }
        WorkChange::Waive { item } => {
            state.change_item_blockers(item, BlockerChange::Waive, by, at)?;
            return Ok(item);
        }
        WorkChange::Title { item, words } => (item, ItemChange::Title(words.edit())),
        WorkChange::Text { item, words } => {
            let now = state.item(item)?.ok_or(ItemRefusal::UnknownItem)?.text.text;
            let (edit, revision) = words.onto(&now);
            (item, ItemChange::Text { edit, revision })
        }
        WorkChange::Kind { item, work } => (item, ItemChange::TaskKind(work)),
        WorkChange::State { item, to } => (item, ItemChange::State { to, by }),
        WorkChange::Priority { item, place } => (item, ItemChange::Priority(place)),
        WorkChange::Parent { item, parent } => (item, ItemChange::Parent(parent)),
        WorkChange::AddLabel { item, label } => (item, ItemChange::AddLabel(label)),
        WorkChange::RemoveLabel { item, label } => (item, ItemChange::RemoveLabel(label)),
        WorkChange::Place { item, side, other } => {
            let beside = match side {
                Side::Above => Beside::Above(other),
                Side::Below => Beside::Below(other),
            };
            (item, ItemChange::Move(beside))
        }
        // `Daemon::change_work` did these: they read the work folder too.
        WorkChange::EditDocument { .. } | WorkChange::SettleDocument { .. } => {
            return Err(ItemRefusal::UnknownAttempt.into());
        }
    };
    Ok(state.change_item(item, change, rules, at)?.id)
}

#[cfg(test)]
mod tests;
