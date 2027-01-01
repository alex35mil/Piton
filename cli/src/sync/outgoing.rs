//! What's saved before it's sent: a write of an issue's fields ([`Write`]), and the creation of an issue ([`Creation`]).
//! Its answer, or a later reading when none came, says what both sides agree on afterwards.
//!
//! **Nothing here can be sent as it is.** What leaves the database for a tracker is [`Unchecked`]: nobody can read what's in
//! it. The check of everything that leaves Piton (#1148) adds the one function that opens it, in this file, and the
//! requests to a tracker take what that returns.

use serde::{Deserialize, Serialize};

use super::{
    copy::{Agreed, Agreement, ChangedBy, Field, Ours, Question, Reading, StatusWatch, TrackerText, Versions},
    merge,
    rules::{self, Verdict},
    status::Status,
};
use crate::{relations::TrackerItemId, tracker::connection::Period};

/// A value on its way out, and what the tracker had before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Sent<T> {
    pub sent: T,
    pub was: T,
}

/// The fields of an issue that are being written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Write {
    /// When it was decided, from a reading that began then.
    at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) title: Option<Sent<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) text: Option<Sent<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) status: Option<Sent<Status>>,
    /// An automation changed the Status, and this is the same once more.
    #[serde(default)]
    pub(super) status_repeated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) priority: Option<Sent<Option<u32>>>,
}

/// What a tracker answered to a write: the fields it took, as it has them now. A field that's missing wasn't answered.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Answer {
    pub title: Option<String>,
    pub text: Option<AnsweredText>,
    pub status: bool,
    pub priority: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnsweredText {
    pub text: TrackerText,
    /// What the text's history had right before Piton's write, when the tracker can tell.
    pub overwritten: Option<TrackerText>,
}

/// Whether a text whose answer never came had arrived, as the tracker's history of it tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arrival {
    Arrived {
        /// What was there right before.
        overwritten: Option<TrackerText>,
    },
    DidNot,
    /// The history can't tell, or can't be read.
    Unknown,
}

/// What became of a write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub agreed: Agreed,
    pub watch: Option<StatusWatch>,
    /// What still has no answer.
    pub rest: Option<Write>,
    /// The item's text from now on, with an edit that Piton's write had replaced.
    pub text: Option<String>,
    pub ask: Option<Question>,
}

impl Write {
    pub(super) fn at(at: u64) -> Self {
        Self {
            at,
            title: None,
            text: None,
            status: None,
            status_repeated: false,
            priority: None,
        }
    }

    pub(super) fn or_nothing(self) -> Option<Self> {
        let Write {
            at: _,
            title,
            text,
            status,
            status_repeated: _,
            priority,
        } = &self;
        let nothing = title.is_none() && text.is_none() && status.is_none() && priority.is_none();
        (!nothing).then_some(self)
    }

    /// This write, saved at `at`: what it's known by from then on.
    pub fn saved(mut self, at: u64) -> Self {
        self.at = at;
        self
    }

    pub fn saved_at(&self) -> u64 {
        self.at
    }

    pub fn sent_text(&self) -> Option<&str> {
        self.text.as_ref().map(|text| text.sent.as_str())
    }

    pub fn has(&self, field: Field) -> bool {
        match field {
            Field::Title => self.title.is_some(),
            Field::Text => self.text.is_some(),
            Field::Status => self.status.is_some(),
            Field::Priority => self.priority.is_some(),
        }
    }

    /// The tracker answered.
    pub fn answered(mut self, agreed: Agreed, watch: Option<StatusWatch>, ours: &Ours, answer: Answer) -> Resolved {
        let mut resolved = Resolved {
            agreed,
            watch,
            rest: None,
            text: None,
            ask: None,
        };
        if let (Some(sent), Some(theirs)) = (self.title.take_if(|_| answer.title.is_some()), answer.title) {
            resolved.agreed.title = Some(Agreement::written(
                resolved.agreed.title.as_ref(),
                sent,
                theirs,
                self.at,
            ));
        }
        if let (Some(sent), Some(text)) = (self.text.take_if(|_| answer.text.is_some()), answer.text) {
            resolved.text_arrived(self.at, sent, text.text.into_string(), text.overwritten, ours);
        }
        if let Some(sent) = self.status.take_if(|_| answer.status) {
            resolved.status_arrived(self.at, sent, self.status_repeated);
        }
        if let Some(sent) = self.priority.take_if(|_| answer.priority) {
            resolved.priority_arrived(self.at, sent);
        }
        resolved.rest = self.or_nothing();
        resolved
    }

    /// No answer came, and this is what the tracker has now. `arrival` is about the text.
    pub fn reread(
        mut self,
        agreed: Agreed,
        watch: Option<StatusWatch>,
        ours: &Ours,
        reading: &Reading,
        arrival: Arrival,
    ) -> Resolved {
        let mut resolved = Resolved {
            agreed,
            watch,
            rest: None,
            text: None,
            ask: None,
        };
        let at = self.at;
        let later = |changed: Option<u64>| changed.is_some_and(|changed| changed > at);
        if let (Some(sent), Some(theirs)) = (self.title.take_if(|_| reading.title.is_some()), &reading.title) {
            match landed(&sent, &ours.title, theirs, false) {
                Landed::Yes => {
                    let theirs = sent.sent.clone();
                    resolved.agreed.title = Some(Agreement::written(resolved.agreed.title.as_ref(), sent, theirs, at));
                }
                Landed::AsBefore => {}
                Landed::NobodyKnows => resolved.agreed.title = None,
            }
        }
        if let (Some(sent), Some(theirs)) = (self.text.take_if(|_| reading.text.is_some()), &reading.text) {
            resolved.text_reread(at, sent, theirs.as_str(), arrival, ours);
        }
        if let (Some(sent), Some(read)) = (self.status.take_if(|_| reading.status.is_some()), &reading.status) {
            // What no person set there came after Piton's write, and because of it.
            let other = read.status != sent.sent && read.status != sent.was;
            let automatic = other && read.changed.by != ChangedBy::Person;
            match landed(
                &sent,
                &ours.own_status(),
                &read.status,
                automatic || later(read.changed.at) && !other,
            ) {
                Landed::Yes => resolved.status_arrived(at, sent, self.status_repeated),
                Landed::AsBefore => {}
                Landed::NobodyKnows => resolved.agreed.status = None,
            }
        }
        if let (Some(sent), Some((theirs, changed))) =
            (self.priority.take_if(|_| reading.priority.is_some()), &reading.priority)
        {
            let back = *theirs == sent.was && later(*changed);
            match landed(&sent, &ours.priority, theirs, back) {
                Landed::Yes => resolved.priority_arrived(at, sent),
                Landed::AsBefore => {}
                Landed::NobodyKnows => resolved.agreed.priority = None,
            }
        }
        resolved.rest = self.or_nothing();
        resolved
    }
}

/// Whether a value without an answer arrived, by what the tracker has now.
enum Landed {
    Yes,
    /// It didn't, or that makes no difference: what was agreed before still is.
    AsBefore,
    /// Both sides changed since, and nobody can tell what either change came on top of.
    NobodyKnows,
}

fn landed<T: PartialEq>(sent: &Sent<T>, ours: &T, theirs: &T, surely: bool) -> Landed {
    match surely || *theirs == sent.sent {
        true => Landed::Yes,
        false if *theirs == sent.was || *ours == sent.sent => Landed::AsBefore,
        false => Landed::NobodyKnows,
    }
}

impl Resolved {
    fn status_arrived(&mut self, at: u64, sent: Sent<Status>, repeated: bool) {
        // What Piton sent, not what came back: an automation can be faster than the answer.
        let theirs = sent.sent.clone();
        self.agreed.status = Some(Agreement::written(self.agreed.status.as_ref(), sent, theirs, at));
        self.watch = Some(StatusWatch {
            written_at: at,
            repeated,
        });
    }

    fn priority_arrived(&mut self, at: u64, sent: Sent<Option<u32>>) {
        let theirs = sent.sent;
        self.agreed.priority = Some(Agreement::written(self.agreed.priority.as_ref(), sent, theirs, at));
    }

    fn text_arrived(
        &mut self,
        at: u64,
        sent: Sent<String>,
        theirs: String,
        overwritten: Option<TrackerText>,
        ours: &Ours,
    ) {
        let unseen = overwritten
            .map(TrackerText::into_string)
            .filter(|text| *text != sent.was && *text != sent.sent);
        if let Some(unseen) = &unseen {
            self.put_back(unseen, &sent.sent, ours);
        }
        let mut agreed = Agreement::written(self.agreed.text.as_ref(), sent, theirs, at);
        if let Some(unseen) = unseen {
            agreed.replaced(unseen, at);
        }
        self.agreed.text = Some(agreed);
    }

    /// Piton's write of `sent` replaced `unseen`, which someone had written since the last reading. It's merged with what was
    /// sent, as if it had been seen in time, and that with what changed in Piton since.
    fn put_back(&mut self, unseen: &str, sent: &str, ours: &Ours) {
        let base = self.agreed.text.as_ref().map(|agreed| &agreed.pair);
        let fits = base
            .and_then(|base| merge::merge(&base.ours, sent, &merge::in_our_form(base, unseen)))
            .and_then(|both| merge::merge(sent, &ours.text, &both));
        match fits {
            Some(both) => self.text = Some(both).filter(|both| *both != ours.text),
            None => {
                self.ask = Some(Question::Text(Versions {
                    agreed: base.map(|base| base.ours.clone()),
                    ours: ours.text.clone(),
                    theirs: unseen.to_string(),
                }));
            }
        }
    }

    fn text_reread(&mut self, at: u64, sent: Sent<String>, theirs: &str, arrival: Arrival, ours: &Ours) {
        match arrival {
            Arrival::Arrived { overwritten } => {
                let as_sent = sent.sent.clone();
                self.text_arrived(at, sent, as_sent, overwritten, ours);
            }
            Arrival::Unknown if theirs == sent.sent => self.text_arrived(at, sent, theirs.to_string(), None, ours),
            Arrival::DidNot => {}
            Arrival::Unknown if theirs == sent.was => {}
            Arrival::Unknown => {
                // Merged with what was agreed before, a line that someone restored on purpose would change again.
                let before = self.agreed.text.as_ref().map(|agreed| &agreed.pair);
                let theirs = theirs.to_string();
                let same_either_way = ours.text == sent.sent
                    && match rules::lines(before, &ours.text, &theirs) {
                        Verdict::Take(taken) => taken == theirs,
                        Verdict::Agreed => true,
                        Verdict::Unchanged | Verdict::Send | Verdict::Merge { .. } | Verdict::Ask => false,
                    };
                if !same_either_way {
                    self.agreed.text = None;
                }
            }
        }
    }
}

/// An issue that's being created: its title and text, as they were when that was saved. The other fields follow as a write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Creation {
    at: u64,
    title: String,
    text: String,
}

/// A new issue, as the tracker answered: with the Status and Priority it gave it by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created {
    pub title: String,
    pub text: TrackerText,
    pub status: Status,
    pub priority: Option<u32>,
}

/// An issue whose creation got no answer, found by Piton's ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// What it has now.
    pub now: Created,
    /// The tracker says that nobody changed it since it was created, so another text is only its own form.
    pub untouched: bool,
    /// The Status and Priority a new issue gets by itself.
    pub new_status: Status,
    pub new_priority: Option<u32>,
}

impl Creation {
    pub fn of(title: String, text: String, at: u64) -> Self {
        Self { at, title, text }
    }

    pub fn saved_at(&self) -> u64 {
        self.at
    }

    pub fn created(self, now: Created) -> Agreed {
        let new = (now.status.clone(), now.priority);
        self.found(Found {
            now,
            untouched: true,
            new_status: new.0,
            new_priority: new.1,
        })
    }

    /// Another title or text than was sent is someone's change, and so is a Status or Priority a new issue doesn't get.
    pub fn found(self, found: Found) -> Agreed {
        let Found {
            now,
            untouched,
            new_status,
            new_priority,
        } = found;
        let as_sent = |sent: String, now: String| match untouched {
            true => Some(Agreement::of(sent, now)),
            false => Some(Agreement::of(sent.clone(), sent)),
        };
        fn as_new<T: PartialEq + Clone>(now: T, new: T) -> Option<Agreement<T>> {
            (now == new).then(|| Agreement::of(now.clone(), now))
        }
        Agreed {
            title: as_sent(self.title, now.title),
            text: as_sent(self.text, now.text.into_string()),
            status: as_new(now.status, new_status),
            priority: as_new(now.priority, new_priority),
        }
    }
}

/// An item's issue and the saved write or creation an answer belongs to. An answer to an earlier one changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedFor {
    /// The `remote_items` row.
    pub copy: u64,
    pub at: u64,
}

/// A write, with where it goes.
#[derive(Clone, PartialEq, Eq)]
pub struct ToWrite {
    pub issue: TrackerItemId,
    pub through: Period,
    pub write: Write,
}

/// An issue to create, with Piton's own ID for it and where it goes.
#[derive(Clone, PartialEq, Eq)]
pub struct ToCreate {
    pub token: String,
    pub through: Period,
    pub creation: Creation,
}

/// Something for a tracker that nobody checked yet, so nobody can read or send it.
#[derive(Clone, PartialEq, Eq)]
pub struct Unchecked<T> {
    pub saved: SavedFor,
    content: T,
}

impl<T> Unchecked<T> {
    pub fn new(saved: SavedFor, content: T) -> Self {
        Self { saved, content }
    }

    /// For the made-up tracker.
    #[cfg(test)]
    pub fn open(self) -> T {
        self.content
    }
}

impl<T> std::fmt::Debug for Unchecked<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Unchecked")
            .field("saved", &self.saved)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
impl Write {
    /// What it changes, for the made-up tracker.
    pub fn fields(self) -> (Option<String>, Option<String>, Option<Status>, Option<Option<u32>>) {
        (
            self.title.map(|sent| sent.sent),
            self.text.map(|sent| sent.sent),
            self.status.map(|sent| sent.sent),
            self.priority.map(|sent| sent.sent),
        )
    }
}

#[cfg(test)]
impl Creation {
    pub fn fields(self) -> (String, String) {
        (self.title, self.text)
    }
}
