//! An item and its issue: a reading of the issue, what both last agreed on, and the decision for all fields at once
//! ([`decide`]). It changes nothing itself.

use serde::{Deserialize, Serialize};

use super::{
    outgoing::{Sent, Write},
    rules::{self, Pair, Times, Verdict},
    status::{Status, Taken, lifecycle, taken},
};
use crate::{
    relations::{Lifecycle, TrackerItemStatus},
    work::ItemState,
};

/// How long after a write a reading may still show what was there before, and an automation may act on a Status (ms).
pub const MINUTE: u64 = 60_000;

/// The fields that are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Field {
    Title,
    Text,
    Status,
    Priority,
}

/// A text as the tracker has it, without what Piton adds when it publishes. Line ends are always `\n`, since an edit in a
/// browser brings others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackerText(String);

impl TrackerText {
    pub fn new(text: &str) -> Self {
        Self(text.replace("\r\n", "\n"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(super) fn into_string(self) -> String {
        self.0
    }
}

/// Who changed a value on the tracker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangedBy {
    Person,
    /// Such as GitHub's, which moves an issue when it's closed.
    Automation,
    Unknown,
}

/// The last change of a value on the tracker, as far as it says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub at: Option<u64>,
    pub by: ChangedBy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusRead {
    pub status: Status,
    pub changed: Change,
}

/// What an issue has, as read from the tracker. None: that field wasn't read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    /// When the read began.
    pub at: u64,
    pub title: Option<String>,
    pub text: Option<TrackerText>,
    pub status: Option<StatusRead>,
    /// The Priority's place among the project's, and when it was last changed.
    pub priority: Option<(Option<u32>, Option<u64>)>,
}

/// What a field's two sides last agreed on, and what the tracker had before Piton's last writes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Agreement<T> {
    pub pair: Pair<T>,
    /// Each for a minute after it was replaced.
    #[serde(default = "Vec::new", skip_serializing_if = "Vec::is_empty")]
    before: Vec<Before<T>>,
}

/// A value that one of Piton's writes replaced, which a late answer may still show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Before<T> {
    value: T,
    replaced_at: u64,
}

impl<T: PartialEq + Clone> Agreement<T> {
    pub fn of(ours: T, theirs: T) -> Self {
        let pair = Pair { ours, theirs };
        let before = Vec::new();
        Self { pair, before }
    }

    /// The same field, agreed on anew. What was there before Piton's last write can still come late.
    fn anew(earlier: Option<&Self>, ours: T, theirs: T) -> Self {
        Self {
            pair: Pair { ours, theirs },
            before: earlier.map_or_else(Vec::new, |earlier| earlier.before.clone()),
        }
    }

    /// Piton's write at `replaced_at` replaced `unseen` too.
    pub fn replaced(&mut self, unseen: T, replaced_at: u64) {
        let value = unseen;
        self.before.push(Before { value, replaced_at });
    }

    /// After a write at `at` that replaced `was` and was returned as `theirs`.
    pub fn written(earlier: Option<&Self>, sent: Sent<T>, theirs: T, at: u64) -> Self {
        let mut written = Self::anew(earlier, sent.sent, theirs);
        written
            .before
            .retain(|before| at < before.replaced_at.saturating_add(MINUTE));
        written.replaced(sent.was, at);
        written
    }

    /// Whether `theirs`, read at `read_at`, may only be a late answer: what Piton replaced less than a minute before.
    /// `changed` is when the tracker says it was last changed: after the write, someone put it back.
    fn is_late(&self, theirs: &T, changed: Option<u64>, read_at: u64) -> bool {
        self.pair.theirs != *theirs
            && self.before.iter().any(|before| {
                before.value == *theirs
                    && read_at < before.replaced_at.saturating_add(MINUTE)
                    && changed.is_none_or(|changed| changed <= before.replaced_at)
            })
    }
}

/// What both sides of an item last agreed on. None: they never did.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Agreed {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) title: Option<Agreement<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) text: Option<Agreement<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) status: Option<Agreement<Status>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) priority: Option<Agreement<Option<u32>>>,
}

impl Agreed {
    /// Piton's half of `value`'s field is this from now on: it couldn't take the tracker's, or the user settled it.
    pub fn ours_is(&mut self, value: Value) {
        fn put<T>(agreement: &mut Option<Agreement<T>>, ours: T) {
            if let Some(agreement) = agreement {
                agreement.pair.ours = ours;
            }
        }
        match value {
            Value::Title(title) => put(&mut self.title, title),
            Value::Text(text) => put(&mut self.text, text),
            Value::Status(status) => put(&mut self.status, status),
            Value::Priority(priority) => put(&mut self.priority, priority),
        }
    }
}

/// When each field was last changed in Piton (Unix ms). None: not since it has an issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Edited {
    pub title: Option<u64>,
    pub text: Option<u64>,
    /// When the Status worked out for it changed: not each stage of its attempt.
    pub status: Option<u64>,
    pub priority: Option<u64>,
}

/// The item as Piton has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ours {
    pub title: String,
    pub text: String,
    pub state: ItemState,
    /// The one worked out for it.
    pub status: Lifecycle,
    /// An attempt at it is live.
    pub worked_on: bool,
    pub priority: Option<u32>,
    pub edited: Edited,
}

impl Ours {
    /// The Status worked out for it, as a tracker has one.
    pub fn own_status(&self) -> Status {
        a_status(self.status)
    }

    pub fn value(&self, field: Field) -> Value {
        match field {
            Field::Title => Value::Title(self.title.clone()),
            Field::Text => Value::Text(self.text.clone()),
            Field::Status => Value::Status(self.own_status()),
            Field::Priority => Value::Priority(self.priority),
        }
    }
}

pub(super) fn a_status(lifecycle: Lifecycle) -> Status {
    Some(TrackerItemStatus::Lifecycle { lifecycle })
}

/// A field with its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Title(String),
    Text(String),
    Status(Status),
    Priority(Option<u32>),
}

/// The versions the user chooses between.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Versions<T> {
    /// What Piton had when both last agreed; none when they never did.
    pub agreed: Option<T>,
    pub ours: T,
    pub theirs: T,
}

/// A change on both sides that Piton won't settle by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Question {
    Title(Versions<String>),
    Text(Versions<String>),
    Status(Versions<Status>),
    Priority(Versions<Option<u32>>),
}

impl Question {
    pub fn field(&self) -> Field {
        match self {
            Question::Title(_) => Field::Title,
            Question::Text(_) => Field::Text,
            Question::Status(_) => Field::Status,
            Question::Priority(_) => Field::Priority,
        }
    }
}

/// Piton's last Status write, until it's clear whether it held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusWatch {
    pub written_at: u64,
    /// It was written once more already: after that it's left alone.
    pub repeated: bool,
}

/// What a reading means for an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// What both agree on once `take` is done.
    pub agreed: Agreed,
    pub watch: Option<StatusWatch>,
    pub take: Take,
    /// To be saved, and then sent.
    pub send: Option<Write>,
    pub ask: Vec<Question>,
}

/// What the item gets from the tracker.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Take {
    pub title: Option<String>,
    /// Merged with Piton's own change when that's sent too.
    pub text: Option<String>,
    pub priority: Option<Option<u32>>,
    pub state: Option<ItemState>,
}

/// What to do about one field.
struct Settled<T> {
    agreed: Option<Agreement<T>>,
    take: Option<T>,
    send: Option<Sent<T>>,
    ask: Option<Versions<T>>,
}

/// What `verdict` does. `theirs` is the tracker's value, or what it had before when its answer is late.
fn settled<T: PartialEq + Clone>(
    agreed: Option<Agreement<T>>,
    ours: &T,
    theirs: &T,
    verdict: Verdict<T>,
) -> Settled<T> {
    let mut settled = Settled {
        agreed: None,
        take: None,
        send: None,
        ask: None,
    };
    let sends = |sent: T| {
        Some(Sent {
            sent,
            was: theirs.clone(),
        })
    };
    match verdict {
        Verdict::Unchanged => settled.agreed = agreed,
        Verdict::Agreed => settled.agreed = Some(Agreement::anew(agreed.as_ref(), ours.clone(), theirs.clone())),
        Verdict::Send => {
            settled.agreed = agreed;
            settled.send = sends(ours.clone());
        }
        Verdict::Take(value) => {
            settled.agreed = Some(Agreement::anew(agreed.as_ref(), value.clone(), theirs.clone()));
            settled.take = Some(value);
        }
        Verdict::Merge { value, theirs: form } => {
            settled.agreed = Some(Agreement::anew(agreed.as_ref(), form, theirs.clone()));
            settled.send = sends(value.clone());
            settled.take = Some(value);
        }
        // From here on, the tracker's value is what both start from, so the user's answer is an ordinary change.
        Verdict::Ask => {
            settled.agreed = Some(Agreement::anew(agreed.as_ref(), theirs.clone(), theirs.clone()));
            settled.ask = Some(Versions {
                agreed: agreed.map(|agreed| agreed.pair.ours),
                ours: ours.clone(),
                theirs: theirs.clone(),
            });
        }
    }
    settled
}

/// Whether a reading of a field may be late. Then nothing is known about it: nothing is taken, and nothing sent over what may
/// be someone's change after all.
fn late<T: PartialEq + Clone>(agreed: Option<&Agreement<T>>, theirs: &T, changed: Option<u64>, read_at: u64) -> bool {
    agreed.is_some_and(|agreed| agreed.is_late(theirs, changed, read_at))
}

/// Settles what `reading` shows with the item as it is. Fields in `open` have a question the user hasn't answered.
pub fn decide(agreed: Agreed, ours: &Ours, watch: Option<StatusWatch>, open: &[Field], reading: Reading) -> Decision {
    let waits = |field| open.contains(&field);
    let read_at = reading.at;
    let mut decision = Decision {
        agreed: Agreed::default(),
        watch,
        take: Take::default(),
        send: None,
        ask: Vec::new(),
    };
    let mut write = Write::at(read_at);

    let title = reading
        .title
        .filter(|theirs| !waits(Field::Title) && !late(agreed.title.as_ref(), theirs, None, read_at));
    decision.agreed.title = match title {
        None => agreed.title,
        Some(theirs) => {
            let pair = agreed.title.as_ref().map(|agreed| &agreed.pair);
            let verdict = rules::ask(pair, &ours.title, &theirs);
            let settled = settled(agreed.title, &ours.title, &theirs, verdict);
            decision.take.title = settled.take;
            decision.ask.extend(settled.ask.map(Question::Title));
            write.title = settled.send;
            settled.agreed
        }
    };
    let text = reading
        .text
        .map(TrackerText::into_string)
        .filter(|theirs| !waits(Field::Text) && !late(agreed.text.as_ref(), theirs, None, read_at));
    decision.agreed.text = match text {
        None => agreed.text,
        Some(theirs) => {
            let pair = agreed.text.as_ref().map(|agreed| &agreed.pair);
            let verdict = rules::lines(pair, &ours.text, &theirs);
            let settled = settled(agreed.text, &ours.text, &theirs, verdict);
            decision.take.text = settled.take;
            decision.ask.extend(settled.ask.map(Question::Text));
            write.text = settled.send;
            settled.agreed
        }
    };
    let priority = reading.priority.filter(|(theirs, changed)| {
        !waits(Field::Priority) && !late(agreed.priority.as_ref(), theirs, *changed, read_at)
    });
    decision.agreed.priority = match priority {
        None => agreed.priority,
        Some((theirs, changed)) => {
            let pair = agreed.priority.as_ref().map(|agreed| &agreed.pair);
            let times = Times {
                ours: ours.edited.priority,
                theirs: changed,
            };
            let verdict = rules::newer(pair, &ours.priority, &theirs, times);
            let settled = settled(agreed.priority, &ours.priority, &theirs, verdict);
            decision.take.priority = settled.take;
            decision.ask.extend(settled.ask.map(Question::Priority));
            write.priority = settled.send;
            settled.agreed
        }
    };
    let status = reading
        .status
        .filter(|read| !waits(Field::Status) && !late(agreed.status.as_ref(), &read.status, read.changed.at, read_at));
    match status {
        None => decision.agreed.status = agreed.status,
        Some(read) => {
            let settled = settle_status(agreed.status, ours, watch, read, read_at);
            decision.agreed.status = settled.agreed;
            decision.watch = settled.watch;
            decision.take.state = settled.state;
            decision.ask.extend(settled.ask.map(Question::Status));
            write.status = settled.send;
            write.status_repeated = settled.repeats;
        }
    }
    decision.send = write.or_nothing();
    decision
}

struct SettledStatus {
    agreed: Option<Agreement<Status>>,
    watch: Option<StatusWatch>,
    state: Option<ItemState>,
    send: Option<Sent<Status>>,
    /// What's sent is the same once more, after an automation changed it.
    repeats: bool,
    ask: Option<Versions<Status>>,
}

fn settle_status(
    agreed: Option<Agreement<Status>>,
    ours: &Ours,
    watch: Option<StatusWatch>,
    read: StatusRead,
    read_at: u64,
) -> SettledStatus {
    let StatusRead {
        status: theirs,
        changed,
    } = read;
    let own = ours.own_status();
    // An issue with no Status says nothing that could differ from Piton's.
    let agreed = match (&agreed, &theirs) {
        (None, None) => Some(Agreement::of(None, None)),
        (Some(_), _) | (None, Some(_)) => agreed,
    };
    let pair = agreed.as_ref().map(|agreed| &agreed.pair);
    let (own_changed, theirs_changed) = pair.map_or((true, true), |pair| (pair.ours != own, pair.theirs != theirs));
    // A Status that changed right after Piton wrote it may be an automation's doing.
    let soon = watch.filter(|watch| {
        let until = watch.written_at.saturating_add(MINUTE);
        theirs_changed && theirs != own && changed.at.is_none_or(|at| at <= until)
    });
    let mut held = watch.filter(|watch| !theirs_changed && read_at < watch.written_at.saturating_add(MINUTE));
    let (verdict, repeats) = match (soon, changed.by) {
        // Until this write arrives, what's there is still the automation's doing.
        (Some(watch), ChangedBy::Automation) if own_changed || !watch.repeated => {
            held = Some(watch);
            (Verdict::Send, !own_changed)
        }
        (Some(_), ChangedBy::Automation) => {
            return SettledStatus {
                agreed: Some(Agreement::anew(agreed.as_ref(), own, theirs)),
                watch: None,
                state: None,
                send: None,
                repeats: false,
                ask: None,
            };
        }
        (Some(_), ChangedBy::Unknown) => (Verdict::Ask, false),
        (Some(_), ChangedBy::Person) | (None, _) => {
            let times = Times {
                ours: ours.edited.status,
                theirs: changed.at,
            };
            (rules::newer(pair, &own, &theirs, times), false)
        }
    };
    let settled = settled(agreed, &own, &theirs, verdict);
    let mut status = SettledStatus {
        agreed: settled.agreed,
        watch: held,
        state: None,
        send: settled.send,
        repeats,
        ask: settled.ask,
    };
    if settled.take.is_some() {
        let ours_then = match taken(&theirs, ours.worked_on) {
            Taken::Moves(state) if state != ours.state => {
                status.state = Some(state);
                a_status(lifecycle(state))
            }
            Taken::Moves(_) | Taken::Stands => own,
        };
        status.agreed = Some(Agreement::anew(status.agreed.as_ref(), ours_then, theirs));
    }
    status
}
