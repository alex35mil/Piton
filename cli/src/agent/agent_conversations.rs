//! A session's agent reads another agent's conversation, or searches it (`agent_conversation`): any agent
//! `message_send` could write to, and an archived session. The daemon reads it from pi's files
//! (`daemon/agent_conversations.rs`); nothing is asked of the user, and the other agent hears nothing.

use serde::{Deserialize, Serialize};

use crate::{
    daemon::Daemon,
    messages::{
        AgentAddress,
        conversation::{ConversationRefusal, Matches, Page},
    },
    session::SessionKey,
};

/// What the agent asks. Times are Unix milliseconds.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentConversationOp {
    /// The newest messages, or the ones before `before`.
    Read {
        agent: AgentAddress,
        #[serde(default)]
        before: Option<i64>,
        #[serde(default)]
        limit: Option<usize>,
    },
    /// The newest messages with every word of `query`, before `before` when given.
    Search {
        agent: AgentAddress,
        query: String,
        #[serde(default)]
        before: Option<i64>,
    },
}

/// What the agent gets back, one line. `name` is what the agent whose conversation it is shows as.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type")]
pub enum AgentConversationResponse {
    #[serde(rename = "conversation_page")]
    Page {
        name: String,
        #[serde(flatten)]
        page: Page,
    },
    #[serde(rename = "conversation_matches")]
    Matches {
        name: String,
        #[serde(flatten)]
        matches: Matches,
    },
    /// Named apart from the channel's own `refused`, which means the request wasn't handled at all.
    #[serde(rename = "conversation_refused")]
    Refused {
        refusal: ConversationRefusal,
        /// The refusal in words, for the agent.
        message: String,
    },
}

impl From<ConversationRefusal> for AgentConversationResponse {
    fn from(refusal: ConversationRefusal) -> AgentConversationResponse {
        AgentConversationResponse::Refused {
            message: refusal.to_string(),
            refusal,
        }
    }
}

pub fn serve(daemon: &Daemon, session: SessionKey, op: AgentConversationOp) -> AgentConversationResponse {
    let answer = match op {
        AgentConversationOp::Read { agent, before, limit } => daemon
            .read_agent_conversation(session, agent, before, limit)
            .map(|(name, page)| AgentConversationResponse::Page { name, page }),
        AgentConversationOp::Search { agent, query, before } => daemon
            .search_agent_conversation(session, agent, &query, before)
            .map(|(name, matches)| AgentConversationResponse::Matches { name, matches }),
    };
    answer.unwrap_or_else(|refusal| {
        crate::log!("session {session}: another agent's conversation refused: {refusal}");
        refusal.into()
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{messages::conversation::Spoken, search::Role};

    #[test]
    fn ops_parse_strictly() {
        let read = json!({"kind": "read", "agent": {"kind": "session", "session": 87}, "before": 5});
        assert_eq!(
            serde_json::from_value::<AgentConversationOp>(read).unwrap(),
            AgentConversationOp::Read {
                agent: AgentAddress::Session { session: 87 },
                before: Some(5),
                limit: None
            }
        );
        let stray = json!({"kind": "read", "agent": {"kind": "project"}, "query": "x"});
        assert!(serde_json::from_value::<AgentConversationOp>(stray).is_err());
        let wordless = json!({"kind": "search", "agent": {"kind": "project"}});
        assert!(serde_json::from_value::<AgentConversationOp>(wordless).is_err());
    }

    #[test]
    fn answers_are_flat_and_a_refusal_says_why() {
        let page = AgentConversationResponse::Page {
            name: "Auth".into(),
            page: Page {
                messages: vec![Spoken {
                    role: Role::User,
                    at: 5,
                    text: "hi".into(),
                    omitted: None,
                }],
                more: true,
            },
        };
        assert_eq!(
            serde_json::to_value(&page).unwrap(),
            json!({"type": "conversation_page", "name": "Auth", "messages": [{"role": "user", "at": 5, "text": "hi"}], "more": true})
        );
        let refused = serde_json::to_value(AgentConversationResponse::from(ConversationRefusal::ToSelf)).unwrap();
        assert_eq!(refused["type"], "conversation_refused");
        assert_eq!(refused["refusal"]["kind"], "to_self");
    }
}
