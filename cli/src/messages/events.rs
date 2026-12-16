//! A child's events the daemon reports to its parent itself, with no agent involved: its item's Status changed, its
//! session failed, or ended. Each is sent once per change: a Status when the relations' kept value changes (so a restart
//! or a read that confirms it sends nothing), a session's state when it differs from the last one sent ([`LastSent`]).
//! A notice never wakes its parent: it waits for the parent's next run (the agent sees it then, if it's driving the
//! work), so a child's events cost nothing while the user drives. A child waiting for the user isn't one: no parent
//! can answer it, and the user sees the question in the child.

use std::collections::HashMap;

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
    /// Its session failed at a step, with why.
    Failed { error: String },
    /// Its session stopped.
    Ended,
}

impl ChildEvent {
    /// The notice's text, about `child` (its name as the parent sees it).
    pub fn text(&self, child: &str) -> String {
        match self {
            ChildEvent::Status { status } => format!("{child}: Status is now {}.", status_name(status)),
            ChildEvent::Failed { error } => format!("{child} failed: {error}"),
            ChildEvent::Ended => format!("{child}'s session ended."),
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

/// The session state last sent for each child session, so a repeated one sends nothing. Kept until the daemon restarts:
/// a session's state is the live session's, and a restart ends no run of its own.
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

    /// The session works again (a new run): its next wait, failure, or end is new even when the same as the last.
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
    fn each_session_change_is_sent_once() {
        let mut last = LastSent::default();
        let failed = ChildEvent::Failed { error: "x".into() };
        assert!(last.is_new(5, &failed));
        assert!(!last.is_new(5, &failed), "a repeat sends nothing");
        assert!(last.is_new(5, &ChildEvent::Ended), "the session's state changed");
        assert!(last.is_new(6, &ChildEvent::Ended), "another session has its own");
        last.session_moved(5);
        assert!(last.is_new(5, &ChildEvent::Ended), "a new run's end is news");
    }

    #[test]
    fn notices_say_what_happened() {
        assert_eq!(
            status(Lifecycle::InReview).text("Task #12 Fix login"),
            "Task #12 Fix login: Status is now In Review."
        );
        assert_eq!(
            ChildEvent::Failed {
                error: "launch: pi exited".into()
            }
            .text("#12"),
            "#12 failed: launch: pi exited"
        );
        let wire = serde_json::to_value(ChildEvent::Ended).unwrap();
        assert_eq!(wire, serde_json::json!({"event": "ended"}));
    }
}
