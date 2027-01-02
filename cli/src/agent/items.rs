//! A session's agent works with its project's items (`item`), one request for each tool of the pi package's `items` extension.
//! It names them as people do (`P-12`). Which ones it reaches is `daemon/own_work.rs`'s, and what it changes
//! `daemon/own_work_changes.rs`'s: this only reads the request and answers ([`answer`]). Nothing is asked of the user: their
//! permission rules decide about the tools. An answer is what Piton saved last.

mod answer;

use serde::{Deserialize, Serialize};

pub use self::answer::{Answer, Changed, Commented, Facts, Found, Whole};
use crate::{
    daemon::{Daemon, NewOwnItem, OwnChange, OwnChanged, OwnEdit, OwnStage, OwnWorkRefusal, Setting, Side, Words},
    session::SessionKey,
    work::{ItemKind, ItemNumber, ItemState, TaskKind},
};

/// What a tool takes for no Priority or no parent, and what an answer says then. The configuration refuses it as a name.
pub const NOT_SET: &str = crate::config::tables::tracker::PRIORITY_NOT_SET;

/// What the agent asks.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ItemOp {
    Find {
        #[serde(default)]
        query: String,
        #[serde(default)]
        states: Vec<ItemState>,
        #[serde(default)]
        parent: Option<String>,
    },
    Read {
        item: String,
    },
    Create(Box<Create>),
    Change(Box<Change>),
    Comment {
        item: String,
        text: String,
        #[serde(default)]
        users_own_words: bool,
    },
    EditComment {
        item: String,
        comment: u32,
        version: String,
        text: String,
        #[serde(default)]
        users_own_words: bool,
    },
    Stage {
        item: String,
        #[serde(default)]
        attempt: Option<u32>,
        stage: OwnStage,
    },
    Waive {
        item: String,
        #[serde(default)]
        on_users_word: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    title: String,
    kind: NewKind,
    #[serde(default)]
    text: String,
    #[serde(default)]
    users_own_words: bool,
    #[serde(default)]
    state: NewState,
    #[serde(default)]
    priority: Option<String>,
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    blocked_by: Vec<String>,
    #[serde(default)]
    on_users_word: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    item: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    users_own_words: bool,
    #[serde(default)]
    kind: Option<TaskKind>,
    #[serde(default)]
    state: Option<ItemState>,
    #[serde(default)]
    priority: Option<String>,
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    add_labels: Vec<String>,
    #[serde(default)]
    remove_labels: Vec<String>,
    #[serde(default)]
    add_blocked_by: Vec<String>,
    #[serde(default)]
    remove_blocked_by: Vec<String>,
    #[serde(default)]
    place: Option<Place>,
    #[serde(default)]
    on_users_word: bool,
}

/// What a new item is: an Epic, or what a Task is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum NewKind {
    Epic,
    #[serde(untagged)]
    Task(TaskKind),
}

/// Work an agent adds hasn't started.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum NewState {
    #[default]
    Backlog,
    Todo,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Place {
    side: Side,
    item: String,
}

/// What it gets back, one line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ItemAnswer {
    ItemAnswer {
        answer: Answer,
    },
    /// With what to do next, where there's something.
    ItemRefused {
        message: String,
    },
}

pub fn serve(daemon: &Daemon, session: SessionKey, op: ItemOp) -> ItemAnswer {
    match answered(daemon, session, op) {
        Ok(answer) => ItemAnswer::ItemAnswer { answer },
        Err(Refused(message)) => {
            crate::log!("session {session}: an item's request is refused: {message}");
            ItemAnswer::ItemRefused { message }
        }
    }
}

/// Why, in words for the agent.
#[derive(Debug, PartialEq, Eq)]
struct Refused(String);

impl From<OwnWorkRefusal> for Refused {
    fn from(refusal: OwnWorkRefusal) -> Self {
        Refused(refusal.to_string())
    }
}

/// What an op asks for, its names read.
#[derive(Debug, PartialEq, Eq)]
enum Asked {
    Find {
        query: String,
        states: Vec<ItemState>,
        parent: Option<ItemNumber>,
    },
    Read(ItemNumber),
    Change(OwnChange),
}

fn answered(daemon: &Daemon, session: SessionKey, op: ItemOp) -> Result<Answer, Refused> {
    let asked = asked(op)?;
    let own = daemon.own_work(session)?;
    // A project whose configuration can't be read now still shows its items.
    let rules = || own.rules(daemon).ok();
    match asked {
        Asked::Find { query, states, parent } => {
            let found = own.find(&query, &states, parent)?;
            Ok(Answer::Found(Found::of(found, rules().as_ref())))
        }
        Asked::Read(item) => Ok(Answer::Item(Box::new(Whole::read(&own, item, rules().as_ref())?))),
        Asked::Change(change) => Ok(match daemon.change_own_work(session, change)? {
            OwnChanged::Item { item, version } => {
                let facts = Facts::read(&own, item, rules().as_ref())?;
                Answer::Changed(Box::new(Changed { facts, version }))
            }
            OwnChanged::Comment { item, comment, version } => Answer::Commented(Commented {
                item: item.to_string(),
                comment,
                version,
            }),
        }),
    }
}

fn number(item: &str) -> Result<ItemNumber, Refused> {
    ItemNumber::parse(item).ok_or_else(|| Refused(format!("{item:?} isn't an item: they're written P-12")))
}

fn numbers(items: &[String]) -> Result<Vec<ItemNumber>, Refused> {
    items.iter().map(|item| number(item)).collect()
}

/// A parent or a Priority as a tool takes it: a name, or [`NOT_SET`].
fn setting(value: String) -> Setting<String> {
    match value == NOT_SET {
        true => Setting::Clear,
        false => Setting::To(value),
    }
}

fn parent(value: String) -> Result<Setting<ItemNumber>, Refused> {
    Ok(match setting(value) {
        Setting::Clear => Setting::Clear,
        Setting::To(item) => Setting::To(number(&item)?),
    })
}

/// A new item's: one that's cleared was never there.
fn given<T>(setting: Setting<T>) -> Option<T> {
    match setting {
        Setting::Clear => None,
        Setting::To(value) => Some(value),
    }
}

fn asked(op: ItemOp) -> Result<Asked, Refused> {
    Ok(match op {
        ItemOp::Find { query, states, parent } => Asked::Find {
            query,
            states,
            parent: parent.as_deref().map(number).transpose()?,
        },
        ItemOp::Read { item } => Asked::Read(number(&item)?),
        ItemOp::Create(new) => Asked::Change(OwnChange::Create(NewOwnItem {
            title: new.title,
            kind: match new.kind {
                NewKind::Epic => ItemKind::Epic,
                NewKind::Task(kind) => ItemKind::Task { kind: Some(kind) },
            },
            words: Words {
                text: new.text,
                users_own: new.users_own_words,
            },
            state: match new.state {
                NewState::Backlog => ItemState::Backlog,
                NewState::Todo => ItemState::Todo,
            },
            priority: new.priority.map(setting).and_then(given),
            parent: new.parent.map(parent).transpose()?.and_then(given),
            labels: new.labels,
            blocked_by: numbers(&new.blocked_by)?,
            on_users_word: new.on_users_word,
        })),
        ItemOp::Change(change) => Asked::Change(OwnChange::Edit(OwnEdit {
            item: number(&change.item)?,
            version: change.version,
            title: change.title,
            words: change.text.map(|text| Words {
                text,
                users_own: change.users_own_words,
            }),
            kind: change.kind,
            state: change.state,
            priority: change.priority.map(setting),
            parent: change.parent.map(parent).transpose()?,
            add_labels: change.add_labels,
            remove_labels: change.remove_labels,
            add_blocked_by: numbers(&change.add_blocked_by)?,
            remove_blocked_by: change.remove_blocked_by,
            place: match change.place {
                Some(Place { side, item }) => Some((side, number(&item)?)),
                None => None,
            },
            on_users_word: change.on_users_word,
        })),
        ItemOp::Comment {
            item,
            text,
            users_own_words: users_own,
        } => Asked::Change(OwnChange::Comment {
            item: number(&item)?,
            words: Words { text, users_own },
        }),
        ItemOp::EditComment {
            item,
            comment,
            version,
            text,
            users_own_words: users_own,
        } => Asked::Change(OwnChange::EditComment {
            item: number(&item)?,
            comment,
            version,
            words: Words { text, users_own },
        }),
        ItemOp::Stage { item, attempt, stage } => Asked::Change(OwnChange::Stage {
            item: number(&item)?,
            attempt,
            to: stage,
        }),
        ItemOp::Waive { item, on_users_word } => Asked::Change(OwnChange::Waive {
            item: number(&item)?,
            on_users_word,
        }),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn read(op: Value) -> Result<Asked, Refused> {
        asked(serde_json::from_value(op).unwrap())
    }

    #[test]
    fn ops_parse_strictly() {
        let parse = serde_json::from_value::<ItemOp>;
        let read = json!({"action": "read", "item": "P-7"});
        assert_eq!(parse(read).unwrap(), ItemOp::Read { item: "P-7".into() });
        assert!(parse(json!({"action": "find"})).is_ok());
        for refused in [
            json!({"action": "read", "item": 7}),
            json!({"action": "read", "item": "P-7", "project": 2}),
            json!({"action": "find", "project": 2}),
            json!({"action": "create", "title": "A", "kind": "feature", "project": 2}),
            json!({"action": "create", "title": "A", "kind": "review"}),
            json!({"action": "create", "title": "A", "kind": "feature", "state": "done"}),
            json!({"action": "change", "item": "P-7", "kind": "epic"}),
            json!({"action": "change", "item": "P-7", "project": 2}),
            json!({"action": "stage", "item": "P-7", "stage": "dropped"}),
            json!({"action": "delete", "item": "P-7"}),
            json!({"action": "share", "item": "P-7"}),
        ] {
            assert!(parse(refused.clone()).is_err(), "{refused}");
        }
    }

    #[test]
    fn what_a_call_leaves_out_stays_and_not_set_clears() {
        let edit = |change: Value| {
            let Ok(Asked::Change(OwnChange::Edit(edit))) = read(change) else {
                panic!("not an edit");
            };
            edit
        };
        let nothing = edit(json!({"action": "change", "item": "p7", "add_labels": []}));
        assert_eq!(
            (nothing.item, nothing.priority, nothing.parent),
            (ItemNumber(7), None, None)
        );
        let cleared = edit(json!({"action": "change", "item": "P-7", "priority": "not set", "parent": "not set"}));
        assert_eq!(
            (cleared.priority, cleared.parent),
            (Some(Setting::Clear), Some(Setting::Clear))
        );
        // A Priority can be called that.
        let none = edit(json!({"action": "change", "item": "P-7", "priority": "none"}));
        assert_eq!(none.priority, Some(Setting::To("none".into())));
    }

    #[test]
    fn a_new_item_waits_in_the_backlog_unless_it_says_todo() {
        let new = |new: Value| {
            let Ok(Asked::Change(OwnChange::Create(new))) = read(new) else {
                panic!("not a new item");
            };
            new
        };
        let epic = new(json!({"action": "create", "title": "A", "kind": "epic", "parent": "not set"}));
        assert_eq!(
            (epic.kind, epic.state, epic.parent),
            (ItemKind::Epic, ItemState::Backlog, None)
        );
        let fix = new(json!({"action": "create", "title": "A", "kind": "bugfix", "state": "todo"}));
        let bugfix = ItemKind::Task {
            kind: Some(TaskKind::Bugfix),
        };
        assert_eq!((fix.kind, fix.state), (bugfix, ItemState::Todo));
    }

    #[test]
    fn a_name_that_isnt_an_items_is_refused_wherever_it_stands() {
        for op in [
            json!({"action": "read", "item": "#7"}),
            json!({"action": "find", "parent": "7"}),
            json!({"action": "create", "title": "A", "kind": "epic", "blocked_by": ["ENG-7"]}),
            json!({"action": "change", "item": "P-7", "parent": "none"}),
            json!({"action": "change", "item": "P-7", "place": {"side": "above", "item": "4"}}),
            json!({"action": "waive", "item": ""}),
        ] {
            let Refused(why) = read(op.clone()).unwrap_err();
            assert!(why.contains("P-12"), "{op}: {why}");
        }
    }
}
