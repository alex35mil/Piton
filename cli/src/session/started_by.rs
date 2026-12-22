//! Who started a session: the user (the apps, the CLI), or an agent the user asked (`start_session`): a chat's or a
//! session's ([`Starter`]). The session list groups an itemless one a parent's chat started under that parent. See
//! "Agents start sessions" in docs/design.md.

use serde::{Deserialize, Serialize};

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
/// a worker). The user's "for this chat" or "for this session" answer is its own.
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

#[cfg(test)]
mod tests {
    use super::*;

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
