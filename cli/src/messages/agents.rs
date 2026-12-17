//! The agents a session's agent can write to (`list_agents`): its project's chat, the parents' chats, the threads, and
//! the sessions, each with the address `send_message to=agent` takes. The daemon builds the list
//! (`daemon/messages.rs`); the same list can serve the apps when the user references an agent in a prompt.

use serde::Serialize;

use super::AgentAddress;
use crate::relations::TrackerItem;

/// One agent of a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentEntry {
    pub address: AgentAddress,
    pub kind: AgentKind,
    /// What the apps call it: "kiddo's agent", a parent's title, a session's item or title.
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<TrackerItem>,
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
        (rank(a.kind), a.name.to_lowercase(), a.address.text()).cmp(&(
            rank(b.kind),
            b.name.to_lowercase(),
            b.address.text(),
        ))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(address: AgentAddress, kind: AgentKind, name: &str) -> AgentEntry {
        AgentEntry {
            address,
            kind,
            name: name.into(),
            item: None,
            state: AgentState::Idle,
        }
    }

    #[test]
    fn the_project_s_chat_first_then_by_kind_and_name() {
        let mut agents = vec![
            agent(AgentAddress::Session { session: 3 }, AgentKind::Session, "a fix"),
            agent(AgentAddress::Session { session: 4 }, AgentKind::Thread, "Pricing"),
            agent(AgentAddress::Chat { chat: 2 }, AgentKind::ParentChat, "Offline"),
            agent(AgentAddress::Session { session: 5 }, AgentKind::Thread, "auth"),
            agent(AgentAddress::Chat { chat: 1 }, AgentKind::ProjectChat, "kiddo's agent"),
        ];
        sort(&mut agents);
        let names: Vec<_> = agents.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["kiddo's agent", "Offline", "auth", "Pricing", "a fix"]);
        let json = serde_json::to_value(&agents[0]).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"address": {"kind": "chat", "chat": 1}, "kind": "project_chat", "name": "kiddo's agent", "state": "idle"})
        );
    }
}
