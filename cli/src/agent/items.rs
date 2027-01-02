//! A session's agent reads its project's items (`item`): the list, one of them, or one document. Which ones it reaches is
//! `daemon/own_work.rs`'s: it names them as people do (`P-12`), and gets only its own project's. Nothing is changed, and
//! nothing is asked of the user. It's what Piton saved last, so a file's newest edit may not be in it yet.

use serde::{Deserialize, Serialize};

use crate::{
    daemon::{Daemon, OwnBlockedBy, OwnWork, OwnWorkRefusal},
    session::SessionKey,
    work::{CommentAuthor, Hold, Item, ItemKind, ItemNumber, ItemState},
    work_files::WorkPath,
};

/// What the agent asks.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ItemOp {
    /// The project's items, in the user's order.
    List {},
    Read {
        item: String,
    },
    /// A document's text, by its path in the work folder of the item's attempt.
    Document {
        item: String,
        attempt: u32,
        path: String,
    },
}

/// What it gets back, one line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ItemAnswer {
    Items { items: Vec<Listed> },
    Item { item: Box<Whole> },
    ItemDocument { text: String },
    ItemRefused { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Listed {
    /// `P-12`.
    item: String,
    kind: &'static str,
    title: String,
    state: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Whole {
    #[serde(flatten)]
    listed: Listed,
    text: String,
    parent: Option<String>,
    comments: Vec<Said>,
    blockers: Vec<Blocker>,
    attempts: Vec<Attempt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Said {
    /// `user`, `agent`, or a person's name on the tracker.
    by: String,
    text: String,
}

/// What blocks it: by its name, or only that it's in another project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Blocker {
    #[serde(flatten)]
    by: BlockerName,
    hold: &'static str,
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
    number: u32,
    documents: Vec<String>,
}

pub fn serve(daemon: &Daemon, session: SessionKey, op: ItemOp) -> ItemAnswer {
    let answer = daemon.own_work(session).map_err(Refused::from);
    answer
        .and_then(|own| read(&own, op))
        .unwrap_or_else(|Refused(message)| {
            crate::log!("session {session}: an item isn't given: {message}");
            ItemAnswer::ItemRefused { message }
        })
}

/// Why, in words for the agent.
struct Refused(String);

impl From<OwnWorkRefusal> for Refused {
    fn from(refusal: OwnWorkRefusal) -> Self {
        Refused(refusal.to_string())
    }
}

fn read(own: &OwnWork<'_>, op: ItemOp) -> Result<ItemAnswer, Refused> {
    match op {
        ItemOp::List {} => Ok(ItemAnswer::Items {
            items: own.items()?.iter().map(listed).collect(),
        }),
        ItemOp::Read { item } => Ok(ItemAnswer::Item {
            item: Box::new(whole(own, number(&item)?)?),
        }),
        ItemOp::Document { item, attempt, path } => {
            let path = WorkPath::parse(&path).map_err(|e| Refused(e.to_string()))?;
            Ok(ItemAnswer::ItemDocument {
                text: own.document_text(number(&item)?, attempt, &path)?,
            })
        }
    }
}

fn number(item: &str) -> Result<ItemNumber, Refused> {
    ItemNumber::parse(item).ok_or_else(|| Refused(format!("{item:?} isn't an item: they're written P-12")))
}

fn whole(own: &OwnWork<'_>, number: ItemNumber) -> Result<Whole, Refused> {
    let item = own.item(number)?;
    let comments = own.comments(number)?.into_iter().map(|comment| Said {
        by: match comment.author {
            CommentAuthor::User => "user".into(),
            CommentAuthor::Agent(_) => "agent".into(),
            CommentAuthor::Person { name } => name,
        },
        text: comment.text,
    });
    let blockers = own.blockers(number)?.into_iter().map(|blocker| Blocker {
        by: match blocker.by {
            OwnBlockedBy::Item(item) => BlockerName::Item { item: item.to_string() },
            OwnBlockedBy::Issue(issue) => BlockerName::Issue { issue },
            OwnBlockedBy::Elsewhere => BlockerName::AnotherProject,
        },
        hold: match blocker.hold {
            Hold::Waits => "waits",
            Hold::Waived => "waived",
            Hold::Finished => "finished",
        },
    });
    let attempts = own.attempts(number)?.into_iter().map(|attempt| {
        let documents = own.documents(number, attempt.number)?;
        Ok(Attempt {
            number: attempt.number,
            documents: documents.into_iter().map(|its| its.path.to_string()).collect(),
        })
    });
    Ok(Whole {
        listed: listed(&item),
        text: item.text.text,
        parent: own.parent(number)?.map(|parent| parent.to_string()),
        comments: comments.collect(),
        blockers: blockers.collect(),
        attempts: attempts.collect::<Result<_, OwnWorkRefusal>>()?,
    })
}

fn listed(item: &Item) -> Listed {
    Listed {
        item: item.number.to_string(),
        kind: match item.kind {
            ItemKind::Task { .. } => "task",
            ItemKind::Epic => "epic",
            ItemKind::Review => "review",
        },
        title: item.title.clone(),
        state: match item.state.state() {
            ItemState::Backlog => "backlog",
            ItemState::Todo => "todo",
            ItemState::InProgress => "in_progress",
            ItemState::Done => "done",
            ItemState::Canceled => "canceled",
        },
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn ops_parse_strictly() {
        let parse = serde_json::from_value::<ItemOp>;
        let read = json!({"kind": "read", "item": "P-7"});
        assert_eq!(parse(read).unwrap(), ItemOp::Read { item: "P-7".into() });
        assert_eq!(parse(json!({"kind": "list"})).unwrap(), ItemOp::List {});
        for refused in [
            json!({"kind": "read", "item": 7}),
            json!({"kind": "read", "item": "P-7", "project": 2}),
            json!({"kind": "list", "project": 2}),
        ] {
            assert!(parse(refused.clone()).is_err(), "{refused}");
        }
    }

    #[test]
    fn a_blocker_elsewhere_is_answered_without_a_name() {
        let blocker = Blocker {
            by: BlockerName::AnotherProject,
            hold: "waits",
        };
        assert_eq!(
            serde_json::to_value(blocker).unwrap(),
            json!({"kind": "another_project", "hold": "waits"})
        );
    }
}
