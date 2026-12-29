//! The agents a session's agent can write to (`list_agents`): its project's chat, the parents' chats, the threads, and
//! the sessions, each with the address `send_message to=agent` takes. The user can reference the same agents in a prompt
//! (`agents.list`, `session/message_text.rs`). The daemon builds the list (`daemon/messages.rs`).

use serde::{Deserialize, Serialize};

use super::Recipient;
use crate::relations::TrackerItem;

/// What an agent is called, on one line: it's written into messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AgentName(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} isn't a name an agent can have")]
pub struct BadAgentName(String);

impl AgentName {
    /// `name` on one line, with single spaces.
    pub fn of(name: &str) -> AgentName {
        match one_line(name) {
            line if line.is_empty() => AgentName("Untitled".into()),
            line => AgentName(line),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn one_line(name: &str) -> String {
    let words: Vec<&str> = name
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect();
    words.join(" ")
}

impl TryFrom<String> for AgentName {
    type Error = BadAgentName;

    fn try_from(name: String) -> Result<Self, BadAgentName> {
        match !name.is_empty() && one_line(&name) == name {
            true => Ok(AgentName(name)),
            false => Err(BadAgentName(name)),
        }
    }
}

impl From<AgentName> for String {
    fn from(name: AgentName) -> String {
        name.0
    }
}

/// One agent of a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentEntry {
    pub address: Recipient,
    pub kind: AgentKind,
    /// What the apps call it: "kiddo's agent", a parent's title, a session's item or title.
    pub name: AgentName,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<TrackerItem>,
    /// The name of the worker its session is in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    pub state: AgentState,
}

/// What an agent is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    /// The project's chat.
    ProjectChat,
    /// An Epic's or a parent Task's chat.
    ParentChat,
    /// A session at the project's source.
    Thread,
    /// A session in a worker.
    Session,
}

/// Whether an agent runs now. A message wakes any of them; a stopped one resumes to take it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Working,
    Idle,
    Stopped,
}

/// The list's order: the project's chat, the parents' chats, then threads and sessions, each kind by name.
pub fn sort(agents: &mut [AgentEntry]) {
    let rank = |kind: AgentKind| match kind {
        AgentKind::ProjectChat => 0,
        AgentKind::ParentChat => 1,
        AgentKind::Thread => 2,
        AgentKind::Session => 3,
    };
    agents.sort_by(|a, b| {
        (rank(a.kind), a.name.as_str().to_lowercase(), a.address.text()).cmp(&(
            rank(b.kind),
            b.name.as_str().to_lowercase(),
            b.address.text(),
        ))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(address: Recipient, kind: AgentKind, name: &str) -> AgentEntry {
        AgentEntry {
            address,
            kind,
            name: AgentName::of(name),
            item: None,
            worker: None,
            state: AgentState::Idle,
        }
    }

    #[test]
    fn a_name_is_one_line() {
        for (name, line) in [
            (" Fix\n\tlogin ", "Fix login"),
            ("a [b], c", "a [b], c"),
            ("\u{7} ", "Untitled"),
        ] {
            assert_eq!(AgentName::of(name).as_str(), line);
        }
        for bad in ["", " a", "a\nb", "a  b"] {
            assert!(AgentName::try_from(bad.to_string()).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_project_s_chat_first_then_by_kind_and_name() {
        let mut agents = vec![
            agent(Recipient::Session { session: 3 }, AgentKind::Session, "a fix"),
            agent(Recipient::Session { session: 4 }, AgentKind::Thread, "Pricing"),
            agent(Recipient::Chat { chat: 2 }, AgentKind::ParentChat, "Offline"),
            agent(Recipient::Session { session: 5 }, AgentKind::Thread, "auth"),
            agent(Recipient::Chat { chat: 1 }, AgentKind::ProjectChat, "kiddo's agent"),
        ];
        sort(&mut agents);
        let names: Vec<&str> = agents.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["kiddo's agent", "Offline", "auth", "Pricing", "a fix"]);
        let json = serde_json::to_value(&agents[0]).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"address": {"kind": "chat", "chat": 1}, "kind": "project_chat", "name": "kiddo's agent", "state": "idle"})
        );
    }
}
