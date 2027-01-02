//! What an agent gets to see of its project's items, in the words its tools take (`pi/extensions/items/answers.ts` declares
//! the same for scripts).

use serde::Serialize;

use super::NOT_SET;
use crate::{
    daemon::{
        More, OwnBlockedBy, OwnBlocker, OwnFound, OwnItem, OwnWork, OwnWorkRefusal, comment_version, item_version,
    },
    work::{CommentAuthor, Hold, Item, ItemKind, ItemNumber, ItemRules, ItemState, StageName, TaskKind, shown_labels},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Answer {
    Found(Found),
    Item(Box<Whole>),
    Changed(Box<Changed>),
    Commented(Commented),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Found {
    items: Vec<Listed>,
    /// How many more there are. None: perhaps some, not counted.
    more: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Listed {
    /// `P-12`.
    item: String,
    title: String,
    kind: &'static str,
    state: ItemState,
    priority: String,
    parent: String,
    waits: bool,
}

/// An item without its words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Facts {
    #[serde(flatten)]
    listed: Listed,
    labels: Vec<String>,
    blocked_by: Vec<Blocker>,
    missing_labels: Vec<MissingLabels>,
}

/// An item after a change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Changed {
    #[serde(flatten)]
    pub facts: Facts,
    /// Only when the agent wrote its title or text now (`OwnChanged::Item`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Whole {
    #[serde(flatten)]
    facts: Facts,
    /// Of the title and text.
    version: String,
    text: String,
    subtasks: Vec<Subtask>,
    comments: Vec<Said>,
    attempts: Vec<Attempt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Commented {
    pub item: String,
    pub comment: u32,
    pub version: String,
}

/// A label group the project asks for and the item has nothing of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct MissingLabels {
    group: String,
    one: bool,
    labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Subtask {
    item: String,
    title: String,
    state: ItemState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Said {
    /// Its place on the item, 1 the oldest.
    comment: usize,
    by: Author,
    text: String,
    version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Author {
    User,
    Agent,
    /// Someone on the tracker.
    Person {
        name: String,
    },
}

/// What blocks it: by its name, or only that it's in another project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Blocker {
    #[serde(flatten)]
    by: BlockerName,
    hold: Hold,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum BlockerName {
    Item { item: String },
    Issue { issue: String },
    AnotherProject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Attempt {
    attempt: u32,
    stage: StageName,
    folder: String,
    documents: Vec<String>,
}

impl Found {
    pub fn of(found: OwnFound, rules: Option<&ItemRules>) -> Self {
        Found {
            items: found.items.iter().map(|own| Listed::of(own, rules)).collect(),
            more: match found.more {
                More::Counted(more) => Some(more),
                More::Perhaps => None,
            },
        }
    }
}

impl Listed {
    fn of(own: &OwnItem, rules: Option<&ItemRules>) -> Self {
        let OwnItem { item, parent, waits } = own;
        Listed {
            item: item.number.to_string(),
            title: item.title.clone(),
            kind: kind(item.kind),
            state: item.state.state(),
            priority: match item.priority {
                // One the configuration has no name for now.
                Some(priority) => rules
                    .and_then(|rules| rules.priority_name(priority))
                    .map_or_else(|| format!("number {}", priority.0), str::to_string),
                None => NOT_SET.into(),
            },
            parent: parent.map_or_else(|| NOT_SET.into(), |parent| parent.to_string()),
            waits: *waits,
        }
    }
}

impl Facts {
    pub fn read(own: &OwnWork<'_>, number: ItemNumber, rules: Option<&ItemRules>) -> Result<Self, OwnWorkRefusal> {
        Self::of(own, own.item(number)?, rules)
    }

    fn of(own: &OwnWork<'_>, item: Item, rules: Option<&ItemRules>) -> Result<Self, OwnWorkRefusal> {
        let blockers = own.blockers(item.number)?;
        let missing = match rules {
            Some(rules) => missing_labels(rules, &item),
            None => Vec::new(),
        };
        let own = OwnItem {
            parent: own.parent(item.number)?,
            waits: item.state.closed_at().is_none()
                && blockers.iter().any(|blocker| match blocker.hold {
                    Hold::Waits => true,
                    Hold::Waived | Hold::Finished => false,
                }),
            item,
        };
        Ok(Facts {
            listed: Listed::of(&own, rules),
            labels: shown_labels(own.item.kind, own.item.labels, rules),
            blocked_by: blockers.into_iter().map(Blocker::of).collect(),
            missing_labels: missing,
        })
    }
}

impl Whole {
    pub fn read(own: &OwnWork<'_>, number: ItemNumber, rules: Option<&ItemRules>) -> Result<Self, OwnWorkRefusal> {
        let item = own.item(number)?;
        let text = item.text.text.clone();
        let comments = own
            .comments(number)?
            .into_iter()
            .enumerate()
            .map(|(place, comment)| Said {
                comment: place + 1,
                version: comment_version(&comment),
                by: match comment.author {
                    CommentAuthor::User => Author::User,
                    CommentAuthor::Agent(_) => Author::Agent,
                    CommentAuthor::Person { name } => Author::Person { name },
                },
                text: comment.text,
            });
        let subtasks = own.subtasks(number)?.into_iter().map(|item| Subtask {
            item: item.number.to_string(),
            title: item.title,
            state: item.state.state(),
        });
        let attempts = own.attempts(number)?.into_iter().map(|attempt| {
            let documents = own.documents(number, attempt.number)?;
            Ok(Attempt {
                attempt: attempt.number,
                stage: attempt.stage.name(),
                folder: own.folder(number, attempt.number),
                documents: documents.into_iter().map(|its| its.path.to_string()).collect(),
            })
        });
        Ok(Whole {
            version: item_version(&item),
            text,
            subtasks: subtasks.collect(),
            comments: comments.collect(),
            attempts: attempts.collect::<Result<_, OwnWorkRefusal>>()?,
            facts: Facts::of(own, item, rules)?,
        })
    }
}

impl Blocker {
    fn of(blocker: OwnBlocker) -> Self {
        Blocker {
            by: match blocker.by {
                OwnBlockedBy::Item(item) => BlockerName::Item { item: item.to_string() },
                OwnBlockedBy::Issue(issue) => BlockerName::Issue { issue },
                OwnBlockedBy::Elsewhere => BlockerName::AnotherProject,
            },
            hold: blocker.hold,
        }
    }
}

fn missing_labels(rules: &ItemRules, item: &Item) -> Vec<MissingLabels> {
    let missing = rules.missing_labels(item.kind, &item.labels);
    let choices = rules.label_choices(item.kind).into_iter();
    choices
        .filter(|choice| missing.contains(&choice.key.as_str()))
        .map(|choice| MissingLabels {
            group: choice.key,
            one: choice.one,
            labels: choice.names,
        })
        .collect()
}

/// `task`: nobody said yet which kind.
fn kind(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Epic => "epic",
        ItemKind::Review => "review",
        ItemKind::Task { kind } => match kind {
            None => "task",
            Some(TaskKind::Feature) => "feature",
            Some(TaskKind::Bugfix) => "bugfix",
            Some(TaskKind::Refactor) => "refactor",
            Some(TaskKind::Chore) => "chore",
            Some(TaskKind::Research) => "research",
            Some(TaskKind::Audit) => "audit",
        },
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_blocker_elsewhere_is_answered_without_a_name() {
        let blocker = Blocker::of(OwnBlocker {
            by: OwnBlockedBy::Elsewhere,
            hold: Hold::Waits,
        });
        assert_eq!(
            serde_json::to_value(blocker).unwrap(),
            json!({"kind": "another_project", "hold": "waits"})
        );
    }
}
