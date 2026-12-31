//! Why a change of an item was refused ([`ItemRefusal`]), with what the caller needs to tell the user, and the one error
//! the items' operations return ([`ItemError`]).

use std::path::PathBuf;

use super::item::ItemKind;
use crate::project::identity::ProjectId;

/// A change that breaks the items' rules. Nothing changed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ItemRefusal {
    #[error("no project {project}")]
    UnknownProject { project: ProjectId },
    #[error("no such item")]
    UnknownItem,
    #[error("no such comment")]
    UnknownComment,
    #[error("a title can't be empty")]
    EmptyTitle,
    #[error("a title is one line")]
    TitleNotOneLine,
    #[error("a comment can't be empty")]
    EmptyComment,
    /// The rules given are from the configuration of another project than the item's, whose source is at `rules`.
    #[error("those are the rules of {}, and the item is in another project", rules.display())]
    AnotherProjectsRules { rules: PathBuf },
    /// The words an edit was written from aren't there any more. `now` is what is, and `refused` what the edit would have
    /// put there, so the caller can merge the two or show them.
    #[error("it changed since you read it; it's now: {now}")]
    Changed { now: String, refused: String },
    #[error("only a Task has a kind such as feature or bugfix")]
    NotATask,
    /// `names`: the project's Priorities, the most urgent first.
    #[error("there's no Priority {place}: this project has {}", names.join(", "))]
    UnknownPriority { place: u32, names: Vec<String> },
    /// The two items are in different projects.
    #[error("that item is in another project")]
    AnotherProject,
    #[error("{} has no parent", match kind {
        ItemKind::Epic => "an Epic",
        ItemKind::Review => "a review",
        ItemKind::Task { .. } => "this Task",
    })]
    TakesNoParent { kind: ItemKind },
    #[error("a review has no subtasks")]
    ReviewAsParent,
    #[error("an item can't be its own parent")]
    OwnParent,
    /// A subtask has no subtasks: an Epic has Tasks, and a Task has subtasks.
    #[error("subtasks can't have subtasks of their own")]
    TooDeep,
    #[error("a label is one line that isn't empty")]
    NotALabel,
    /// The label belongs to a group that isn't for this type of item.
    #[error("the label {name:?} isn't for this type of item")]
    LabelNotForItem { name: String },
    #[error("the label {name:?} follows the item's kind; change the kind instead")]
    KindLabel { name: String },
    /// Several of a group that allows one.
    #[error("an item has only one of these labels: {}", names.join(", "))]
    OnlyOneLabel { names: Vec<String> },
    #[error("an item can't be moved beside itself")]
    BesideItself,
    #[error("an agent can't edit the user's comment")]
    UsersComment,
    #[error("only {name} can edit this comment, on the tracker")]
    PersonsComment { name: String },
}

#[derive(Debug, thiserror::Error)]
pub enum ItemError {
    #[error(transparent)]
    Refused(#[from] ItemRefusal),
    #[error(transparent)]
    State(#[from] crate::state::StateError),
}
