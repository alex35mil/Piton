//! An item as the apps show it: its name, a board's card, and what the user can choose and do. The apps only draw it, so
//! every word and every decision about what's shown is here. `state/shown_items.rs` reads what it's made of.

use serde::Serialize;

use super::{
    attempt::StageName,
    item::{ItemId, ItemKind, ItemNumber, ItemState},
    rules::{ItemRules, LabelChoice, Priority},
};
use crate::{project::identity::ProjectRef, session::status_labels::StatusLabels};

/// The columns of a board, in order.
const COLUMNS: [ItemState; 5] = [
    ItemState::Backlog,
    ItemState::Todo,
    ItemState::InProgress,
    ItemState::Done,
    ItemState::Canceled,
];

/// What an item is called: its reference on the tracker once it's linked, else its number in Piton.
pub fn item_name(number: ItemNumber, reference: Option<&str>) -> String {
    reference.map_or_else(|| number.to_string(), str::to_string)
}

/// Where the user can move an item that's in `state`. `worked_on`: an attempt at it is live, which has to be finished or
/// dropped before the item can wait again.
pub fn moves(state: ItemState, worked_on: bool) -> Vec<ItemState> {
    let takes = |to: &ItemState| match to {
        ItemState::Backlog | ItemState::Todo => !worked_on,
        ItemState::InProgress | ItemState::Done | ItemState::Canceled => true,
    };
    COLUMNS.into_iter().filter(|to| *to != state).filter(takes).collect()
}

/// An item as others name it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemLink {
    pub id: ItemId,
    pub name: String,
    pub title: String,
    pub state: ItemState,
}

/// A Priority: its place, and its name while the configuration has one for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShownPriority {
    pub place: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl ShownPriority {
    pub fn of(priority: Priority, rules: Option<&ItemRules>) -> Self {
        Self {
            place: priority.0,
            name: rules
                .and_then(|rules| rules.priority_name(priority))
                .map(str::to_string),
        }
    }
}

/// `labels` of an item of `kind`, as the configuration spells them when it can be read.
pub fn shown_labels(kind: ItemKind, labels: Vec<String>, rules: Option<&ItemRules>) -> Vec<String> {
    match rules {
        Some(rules) => {
            let shown = rules.shown_labels(kind, &labels);
            shown.into_iter().map(str::to_string).collect()
        }
        None => labels,
    }
}

/// How many of an item's subtasks are finished, the canceled ones left out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Subtasks {
    pub done: u32,
    pub total: u32,
}

impl Subtasks {
    pub fn count(&mut self, state: ItemState) {
        let (done, total) = match state {
            ItemState::Backlog | ItemState::Todo | ItemState::InProgress => (0, 1),
            ItemState::Done => (1, 1),
            ItemState::Canceled => (0, 0),
        };
        self.done += done;
        self.total += total;
    }
}

/// An item on its project's board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Card {
    pub id: ItemId,
    pub name: String,
    /// Its page on the tracker.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub title: String,
    pub kind: ItemKind,
    pub column: ItemState,
    /// Its place in the user's order, which is one for the board: compared byte by byte.
    pub place: String,
    /// How far the work on it is, while Piton works on it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<StageName>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<ShownPriority>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<ItemId>,
    /// The names of what it waits for now.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub waits_for: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtasks: Option<Subtasks>,
    /// Two versions of something of it wait for the user's choice.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub asks: bool,
    pub moves: Vec<ItemState>,
}

/// A state or a stage with the word shown for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Named<T> {
    pub id: T,
    pub name: String,
}

/// What there is to choose from in a project, and the words for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Choices {
    /// The states, in a board's order.
    pub columns: Vec<Named<ItemState>>,
    pub stages: Vec<Named<StageName>>,
    /// By name, the most urgent first: a Priority is its place in them, from 1.
    pub priorities: Vec<String>,
    pub task_labels: Vec<LabelChoice>,
    pub epic_labels: Vec<LabelChoice>,
}

impl Choices {
    /// Without rules there's nothing to choose a Priority or a label from.
    pub fn of(rules: Option<&ItemRules>, words: &StatusLabels) -> Self {
        let labels = |kind| rules.map(|rules| rules.label_choices(kind)).unwrap_or_default();
        Self {
            columns: COLUMNS
                .map(|id| Named {
                    id,
                    name: column_name(id).to_string(),
                })
                .to_vec(),
            stages: [StageName::Planning, StageName::Implementing, StageName::Ready]
                .map(|id| Named {
                    id,
                    name: stage_word(id, words).to_string(),
                })
                .to_vec(),
            priorities: rules.map(|rules| rules.priorities().to_vec()).unwrap_or_default(),
            task_labels: labels(ItemKind::Task { kind: None }),
            epic_labels: labels(ItemKind::Epic),
        }
    }
}

/// The words trackers use too.
fn column_name(state: ItemState) -> &'static str {
    match state {
        ItemState::Backlog => "Backlog",
        ItemState::Todo => "Todo",
        ItemState::InProgress => "In Progress",
        ItemState::Done => "Done",
        ItemState::Canceled => "Canceled",
    }
}

/// The user's own word for a stage, as a session shows it.
fn stage_word(stage: StageName, words: &StatusLabels) -> &str {
    match stage {
        StageName::Planning => &words.planning,
        StageName::Implementing => &words.implementing,
        StageName::Ready => &words.ready,
        StageName::Kept => column_name(ItemState::Done),
        StageName::Dropped => &words.canceled,
    }
}

/// What a board has besides its cards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoardHead {
    pub project: ProjectRef,
    pub choices: Choices,
    /// Why nothing on it can be changed now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locked: Option<String>,
}

/// A board's parts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "part", rename_all = "snake_case")]
pub enum BoardPart {
    Board(BoardHead),
    Card(Card),
}

/// An item a search found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FoundItem {
    pub id: ItemId,
    pub project: ProjectRef,
    pub name: String,
    pub title: String,
    pub kind: ItemKind,
    pub state: ItemState,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_linked_item_goes_by_its_reference() {
        assert_eq!(item_name(ItemNumber(12), None), "P-12");
        assert_eq!(item_name(ItemNumber(12), Some("ENG-4")), "ENG-4");
    }

    #[test]
    fn canceled_subtasks_dont_count() {
        let mut subtasks = Subtasks::default();
        for state in COLUMNS {
            subtasks.count(state);
        }
        assert_eq!(subtasks, Subtasks { done: 1, total: 4 });
    }
}
