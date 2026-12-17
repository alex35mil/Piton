//! A child's events the daemon reports to its parent itself, with no agent involved: its item's Status changed, or its
//! session failed. A parent hears only what it acts on: Done, Canceled, and a failure always; another Status only when
//! its chat subscribed to it ([`Subscriptions`]), as a parent driving its Tasks does for In Review, which frees a slot.
//! What's sent wakes the parent, as an agent's message does. Each is sent once per change: a Status when the relations'
//! kept value changes (so a restart or a read that confirms it sends nothing), a failure when it differs from the last
//! one sent ([`LastSent`]). A child waiting for the user isn't one: no parent can answer it, and the user sees the
//! question in the child.

use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::{
    relations::{Lifecycle, TrackerItemStatus},
    session::SessionKey,
};

/// What happened to a child.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ChildEvent {
    /// Its item's Status is now this.
    Status { status: TrackerItemStatus },
    /// Its session failed at a step, or its pi exited by itself while it worked, with why.
    Failed { error: String },
}

impl ChildEvent {
    /// The notice's text. The child is its sender, so the text doesn't name it.
    pub fn text(&self) -> String {
        match self {
            ChildEvent::Status { status } => format!("{}.", status_name(status)),
            ChildEvent::Failed { error } => format!("Failed: {error}"),
        }
    }

    /// Whether a parent whose chat has `subscriptions` hears it.
    pub fn sent(&self, subscriptions: &Subscriptions) -> bool {
        match self {
            ChildEvent::Failed { .. } => true,
            ChildEvent::Status { status } => match status {
                TrackerItemStatus::Lifecycle { lifecycle } => match lifecycle {
                    Lifecycle::Done | Lifecycle::Canceled => true,
                    Lifecycle::InProgress => subscriptions.has(Subscribable::InProgress),
                    Lifecycle::InReview => subscriptions.has(Subscribable::InReview),
                    // Not progress a parent acts on.
                    Lifecycle::Backlog | Lifecycle::Todo => false,
                },
                TrackerItemStatus::Unmapped { .. } => false,
            },
        }
    }
}

fn status_name(status: &TrackerItemStatus) -> String {
    match status {
        TrackerItemStatus::Lifecycle { lifecycle } => match lifecycle {
            Lifecycle::Backlog => "Backlog",
            Lifecycle::Todo => "Todo",
            Lifecycle::InProgress => "In Progress",
            Lifecycle::InReview => "In Review",
            Lifecycle::Done => "Done",
            Lifecycle::Canceled => "Canceled",
        }
        .to_string(),
        TrackerItemStatus::Unmapped { name } => name.clone(),
    }
}

/// A child's event a chat may subscribe to. Done, Canceled, and a failure are always sent, so they aren't here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Subscribable {
    InProgress,
    InReview,
}

/// The events a chat subscribed to, for all its children. Empty until its agent subscribes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Subscriptions(BTreeSet<Subscribable>);

impl Subscriptions {
    pub fn has(&self, event: Subscribable) -> bool {
        self.0.contains(&event)
    }

    pub fn subscribe(&mut self, events: &[Subscribable]) {
        self.0.extend(events.iter().copied());
    }

    pub fn unsubscribe(&mut self, events: &[Subscribable]) {
        for event in events {
            self.0.remove(event);
        }
    }

    /// In order.
    pub fn events(&self) -> Vec<Subscribable> {
        self.0.iter().copied().collect()
    }
}

/// The failure last sent for each child session, so a repeated one sends nothing. Kept until the daemon restarts: a
/// session's state is the live session's, and a restart ends no run of its own.
#[derive(Debug, Default)]
pub struct LastSent(HashMap<SessionKey, ChildEvent>);

impl LastSent {
    /// Whether `event` about `session` is a change to send: true the first time and whenever it differs from the last.
    /// A Status is never decided here: the relations' kept value decides it.
    pub fn is_new(&mut self, session: SessionKey, event: &ChildEvent) -> bool {
        match self.0.get(&session) {
            Some(last) if last == event => false,
            Some(_) | None => {
                self.0.insert(session, event.clone());
                true
            }
        }
    }

    /// The session works again (a new run): its next failure is new even when the same as the last.
    pub fn session_moved(&mut self, session: SessionKey) {
        self.0.remove(&session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(lifecycle: Lifecycle) -> ChildEvent {
        ChildEvent::Status {
            status: TrackerItemStatus::Lifecycle { lifecycle },
        }
    }

    #[test]
    fn each_failure_is_sent_once_per_run() {
        let mut last = LastSent::default();
        let failed = ChildEvent::Failed { error: "x".into() };
        assert!(last.is_new(5, &failed));
        assert!(!last.is_new(5, &failed), "a repeat sends nothing");
        let other = ChildEvent::Failed { error: "y".into() };
        assert!(last.is_new(5, &other), "another failure");
        assert!(last.is_new(6, &failed), "another session has its own");
        last.session_moved(5);
        assert!(last.is_new(5, &other), "a new run's failure is news");
    }

    #[test]
    fn a_parent_hears_what_it_acts_on_and_what_it_subscribed_to() {
        let none = Subscriptions::default();
        let mut review = Subscriptions::default();
        review.subscribe(&[Subscribable::InReview]);
        for (event, unsubscribed, subscribed) in [
            (status(Lifecycle::Done), true, true),
            (status(Lifecycle::Canceled), true, true),
            (ChildEvent::Failed { error: "x".into() }, true, true),
            (status(Lifecycle::InReview), false, true),
            (status(Lifecycle::InProgress), false, false),
            (status(Lifecycle::Todo), false, false),
            (status(Lifecycle::Backlog), false, false),
            (
                ChildEvent::Status {
                    status: TrackerItemStatus::Unmapped { name: "QA".into() },
                },
                false,
                false,
            ),
        ] {
            assert_eq!(event.sent(&none), unsubscribed, "{event:?}");
            assert_eq!(event.sent(&review), subscribed, "{event:?} with In Review");
        }
    }

    #[test]
    fn subscriptions_add_and_remove() {
        let mut subscriptions = Subscriptions::default();
        subscriptions.subscribe(&[Subscribable::InReview, Subscribable::InProgress, Subscribable::InReview]);
        assert_eq!(
            subscriptions.events(),
            vec![Subscribable::InProgress, Subscribable::InReview]
        );
        subscriptions.unsubscribe(&[Subscribable::InProgress]);
        assert_eq!(subscriptions.events(), vec![Subscribable::InReview]);
        assert_eq!(
            serde_json::to_value(&subscriptions).unwrap(),
            serde_json::json!(["in_review"])
        );
    }

    #[test]
    fn notices_say_what_happened() {
        assert_eq!(status(Lifecycle::InReview).text(), "In Review.");
        assert_eq!(status(Lifecycle::Done).text(), "Done.");
        assert_eq!(
            ChildEvent::Failed {
                error: "launch: pi exited".into()
            }
            .text(),
            "Failed: launch: pi exited"
        );
        let wire = serde_json::to_value(ChildEvent::Failed { error: "x".into() }).unwrap();
        assert_eq!(wire, serde_json::json!({"event": "failed", "error": "x"}));
    }
}
