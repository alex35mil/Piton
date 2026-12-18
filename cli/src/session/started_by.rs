//! Who started a session: the user (the apps, the CLI), or an agent the user asked (`start_session`): a chat's or a
//! session's ([`Starter`]). A session an agent started counts toward that agent's limit while its Task is unfinished
//! ([`holds_slot`]); the session list groups an itemless one a parent's chat started under that parent. See "Agents
//! start sessions" in docs/design.md.

use serde::{Deserialize, Serialize};

use crate::relations::{Lifecycle, TrackerItemStatus};

/// Who started a session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StartedBy {
    /// The user, from the apps or the CLI.
    #[default]
    User,
    /// A chat's agent, through `start_session`.
    Chat { chat: crate::chat::ChatId },
    /// A standalone session's agent (a thread, or a session in a worker), through `start_session`.
    Session { session: super::SessionKey },
}

/// An agent that starts sessions: a chat (a project's or a parent's) or a standalone session (a thread, or a session in
/// a worker). Its limit and the user's "for this chat" or "for this session" answer are its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Starter {
    Chat { chat: crate::chat::ChatId },
    Session { session: super::SessionKey },
}

impl From<Starter> for StartedBy {
    fn from(starter: Starter) -> Self {
        match starter {
            Starter::Chat { chat } => StartedBy::Chat { chat },
            Starter::Session { session } => StartedBy::Session { session },
        }
    }
}

/// What the relations know about the work a started session's item is for, apart from its Status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    /// No workflow entity: the workflows never started this item.
    NoEntity,
    /// A workflow entity, with whether it has a pull request yet.
    Entity { pull_request: bool },
}

/// Whether a session a chat started for an item still holds one of the chat's slots: its Task is unfinished. The best
/// signal the item has decides: its Status (In Review, Done, and Canceled free the slot), else a pull request, else it
/// isn't counted (nothing tells a finished session from a blocked one).
pub fn holds_slot(status: Option<&TrackerItemStatus>, work: Work) -> bool {
    match status {
        Some(TrackerItemStatus::Lifecycle { lifecycle }) => match lifecycle {
            Lifecycle::Backlog | Lifecycle::Todo | Lifecycle::InProgress => true,
            Lifecycle::InReview | Lifecycle::Done | Lifecycle::Canceled => false,
        },
        Some(TrackerItemStatus::Unmapped { .. }) => true,
        None => match work {
            Work::Entity { pull_request } => !pull_request,
            Work::NoEntity => false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(lifecycle: Lifecycle) -> TrackerItemStatus {
        TrackerItemStatus::Lifecycle { lifecycle }
    }

    #[test]
    fn a_status_decides_when_there_is_one() {
        for (lifecycle, holds) in [
            (Lifecycle::Backlog, true),
            (Lifecycle::Todo, true),
            (Lifecycle::InProgress, true),
            (Lifecycle::InReview, false),
            (Lifecycle::Done, false),
            (Lifecycle::Canceled, false),
        ] {
            for work in [Work::NoEntity, Work::Entity { pull_request: true }] {
                assert_eq!(holds_slot(Some(&status(lifecycle)), work), holds, "{lifecycle:?}");
            }
        }
        let unmapped = TrackerItemStatus::Unmapped { name: "Blocked".into() };
        assert!(holds_slot(Some(&unmapped), Work::NoEntity));
    }

    #[test]
    fn without_a_status_a_pull_request_frees_it_and_no_work_isnt_counted() {
        assert!(holds_slot(None, Work::Entity { pull_request: false }));
        assert!(!holds_slot(None, Work::Entity { pull_request: true }));
        assert!(!holds_slot(None, Work::NoEntity));
    }

    #[test]
    fn wire_shape() {
        assert_eq!(
            serde_json::to_value(StartedBy::User).unwrap(),
            serde_json::json!({"kind": "user"})
        );
        assert_eq!(
            serde_json::to_value(StartedBy::Chat { chat: 3 }).unwrap(),
            serde_json::json!({"kind": "chat", "chat": 3})
        );
        assert_eq!(
            serde_json::to_value(StartedBy::from(Starter::Session { session: 9 })).unwrap(),
            serde_json::json!({"kind": "session", "session": 9})
        );
    }
}
