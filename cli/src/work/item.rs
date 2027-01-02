//! An item: one piece of the user's work, from Backlog to done. A Task, an Epic, or a review of someone else's pull
//! request. Its number is permanent in its project and written `P-12`.

use serde::{Deserialize, Serialize};

use super::{
    authorship::{AuthoredText, Revision, Writer},
    rank::Rank,
    refusal::ItemRefusal,
    rules::Priority,
};
use crate::project::identity::ProjectId;

/// An item's row, unique on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ItemId(pub u64);

/// An item's permanent number in its project. Never given to another item, also when creating one fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ItemNumber(pub u32);

impl std::fmt::Display for ItemNumber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "P-{}", self.0)
    }
}

impl ItemNumber {
    /// The number `text` names as a person writes it: `P-12`, `p-12`, `P12`, or `p12`. None for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        let rest = text.trim().strip_prefix(['P', 'p'])?;
        let digits = rest.strip_prefix('-').unwrap_or(rest);
        if digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok().map(ItemNumber)
    }
}

/// What a Task is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Feature,
    Bugfix,
    Refactor,
    Chore,
    Research,
    Audit,
}

/// What an item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ItemKind {
    /// `kind`: none until someone says what it is.
    Task {
        #[serde(rename = "work", skip_serializing_if = "Option::is_none")]
        kind: Option<TaskKind>,
    },
    Epic,
    /// A review of someone else's pull request.
    Review,
}

/// Where an item stands. Any state can follow any other: the user and a tracker can move an item anywhere, and closed
/// work can be reopened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    Backlog,
    Todo,
    InProgress,
    Done,
    Canceled,
}

/// An item's state as kept: a closed one with when it was closed (Unix ms).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeptState {
    Backlog,
    Todo,
    InProgress,
    Done { at: u64 },
    Canceled { at: u64 },
}

impl KeptState {
    pub fn state(self) -> ItemState {
        match self {
            KeptState::Backlog => ItemState::Backlog,
            KeptState::Todo => ItemState::Todo,
            KeptState::InProgress => ItemState::InProgress,
            KeptState::Done { .. } => ItemState::Done,
            KeptState::Canceled { .. } => ItemState::Canceled,
        }
    }

    /// When it was closed; none while it's open.
    pub fn closed_at(self) -> Option<u64> {
        match self {
            KeptState::Backlog | KeptState::Todo | KeptState::InProgress => None,
            KeptState::Done { at } | KeptState::Canceled { at } => Some(at),
        }
    }
}

impl ItemState {
    /// This state, entered at `at`.
    pub fn entered(self, at: u64) -> KeptState {
        match self {
            ItemState::Backlog => KeptState::Backlog,
            ItemState::Todo => KeptState::Todo,
            ItemState::InProgress => KeptState::InProgress,
            ItemState::Done => KeptState::Done { at },
            ItemState::Canceled => KeptState::Canceled { at },
        }
    }
}

/// Who changed an item's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mover {
    User,
    Agent,
    /// Someone changed it on the tracker.
    Tracker,
    /// Piton itself, following something that happened.
    Piton,
}

/// One entry of an item's history: only ever added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateChange {
    /// None: the item was created.
    pub was: Option<ItemState>,
    pub became: ItemState,
    pub by: Mover,
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: ItemId,
    pub project: ProjectId,
    pub number: ItemNumber,
    pub kind: ItemKind,
    pub title: String,
    /// The request; a tracker's description.
    pub text: AuthoredText,
    pub state: KeptState,
    pub priority: Option<Priority>,
    /// Its place in the user's order: one for the project, whatever the states.
    pub rank: Rank,
    pub parent: Option<ItemId>,
    /// By name, as the project had each first; `ItemRules::shown_labels` spells them as configured.
    pub labels: Vec<String>,
    pub created_at: u64,
    /// Its last change, a comment's included, but not a move in the order.
    pub updated_at: u64,
}

/// An item to add. It's last in the order.
#[derive(Debug, Clone)]
pub struct NewItem {
    pub project: ProjectId,
    pub kind: ItemKind,
    pub title: String,
    pub text: String,
    /// Whose words `text` is.
    pub writer: Writer,
    pub state: ItemState,
    /// Who creates it, for its history.
    pub by: Mover,
    /// Its place among the project's Priorities, 1 the most urgent.
    pub priority: Option<u32>,
    pub parent: Option<ItemId>,
    pub labels: Vec<String>,
}

/// New words, and the ones they were written from: refused when another edit replaced those meanwhile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub from: String,
    pub to: String,
}

impl Edit {
    /// This edit of what's there `now`, put together with what changed since line by line. One that clashes stays as it is,
    /// so [`Edit::over`] refuses it.
    pub fn onto(self, now: &str) -> Self {
        if self.from == now {
            return self;
        }
        match crate::sync::merge(&self.from, now, &self.to) {
            Some(both) => Self {
                from: now.to_string(),
                to: both,
            },
            None => self,
        }
    }

    /// The new words, when `now`, what's there, is still what they were written from.
    pub fn over(self, now: &str) -> Result<String, ItemRefusal> {
        match self.from == now {
            true => Ok(self.to),
            false => Err(ItemRefusal::Changed {
                now: now.to_string(),
                refused: self.to,
            }),
        }
    }
}

/// Where an item goes in the order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Beside {
    /// Right above this item.
    Above(ItemId),
    /// Right below it.
    Below(ItemId),
}

/// A change of one item. There's no other way to change one.
#[derive(Debug, Clone)]
pub enum ItemChange {
    Title(Edit),
    Text {
        edit: Edit,
        revision: Revision,
    },
    /// What a Task is.
    TaskKind(TaskKind),
    State {
        to: ItemState,
        by: Mover,
    },
    /// A place among the project's Priorities, 1 the most urgent; none for no Priority.
    Priority(Option<u32>),
    Parent(Option<ItemId>),
    /// A label by its name. In a group that allows one, it replaces the one the item has.
    AddLabel(String),
    RemoveLabel(String),
    Move(Beside),
}

/// `text` as a title: one line, with the spaces around it removed.
pub fn title(text: &str) -> Result<String, ItemRefusal> {
    let title = text.trim();
    match (title.is_empty(), title.contains(['\r', '\n'])) {
        (true, _) => Err(ItemRefusal::EmptyTitle),
        (false, true) => Err(ItemRefusal::TitleNotOneLine),
        (false, false) => Ok(title.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_found_as_people_write_it() {
        for text in ["P-12", "p-12", "P12", "p12", " p12 "] {
            assert_eq!(ItemNumber::parse(text), Some(ItemNumber(12)), "{text:?}");
        }
        for text in [
            "",
            "P",
            "P-",
            "12",
            "#12",
            "P-0",
            "P-012",
            "P--12",
            "P-+12",
            "PR-12",
            "P-12a",
            "P 12",
            "ENG-12",
            "P-99999999999",
        ] {
            assert_eq!(ItemNumber::parse(text), None, "{text:?}");
        }
        assert_eq!(ItemNumber(12).to_string(), "P-12");
    }

    #[test]
    fn a_title_is_one_line() {
        assert_eq!(title("  Fix login \n").unwrap(), "Fix login");
        assert_eq!(title(" \n"), Err(ItemRefusal::EmptyTitle));
        assert_eq!(title("Fix\nlogin"), Err(ItemRefusal::TitleNotOneLine));
    }
}
