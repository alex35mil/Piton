//! A session's agent sends a message to another agent (`message_send`): to its parent, a child, or any agent of its
//! project (`send`), or the answer to a question it got (`reply`), and lists the agents it can write to
//! (`list_agents`). The daemon resolves the recipient and delivers it (`daemon/messages.rs`); nothing is
//! asked of the user, and nothing waits for an answer: a reply arrives as a message. A chat's agent also chooses which of
//! its children's events it hears beyond the ones always sent (`subscribe`, `unsubscribe`).

use serde::{Deserialize, Serialize};

use crate::{
    daemon::{Daemon, MessageSent},
    messages::{Address, MessageId, MessageRefusal, events::Subscribable},
    session::SessionKey,
};

/// What the agent asks.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MessageSend {
    /// A new message to `to`; a question when `expects_reply`.
    Send {
        to: Address,
        text: String,
        #[serde(default)]
        expects_reply: bool,
    },
    /// The answer to question `question`, sent to this session.
    Reply { question: MessageId, text: String },
    /// The chat hears these child events too, from now on.
    Subscribe { events: Vec<Subscribable> },
    /// The chat no longer hears these child events.
    Unsubscribe { events: Vec<Subscribable> },
    /// The agents of this session's project it can write to.
    ListAgents {},
}

/// What the agent gets back, one line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MessageResponse {
    MessageSent {
        #[serde(flatten)]
        sent: MessageSent,
    },
    MessageRefused {
        refusal: MessageRefusal,
        /// The refusal in words, for the agent.
        message: String,
    },
    /// The events the chat subscribes to now; Done, Canceled, and failures are always sent besides.
    Subscriptions { events: Vec<Subscribable> },
    Agents {
        agents: Vec<crate::messages::agents::AgentEntry>,
    },
}

pub fn serve(daemon: &std::sync::Arc<Daemon>, session: SessionKey, request: MessageSend) -> MessageResponse {
    let answer = match request {
        MessageSend::Send {
            to,
            text,
            expects_reply,
        } => daemon
            .send_message(session, to, text, expects_reply)
            .map(|sent| MessageResponse::MessageSent { sent }),
        MessageSend::Reply { question, text } => daemon
            .reply_to_message(session, question, text)
            .map(|sent| MessageResponse::MessageSent { sent }),
        MessageSend::Subscribe { events } => daemon
            .child_subscriptions(session, &events, &[])
            .map(|s| MessageResponse::Subscriptions { events: s.events() }),
        MessageSend::Unsubscribe { events } => daemon
            .child_subscriptions(session, &[], &events)
            .map(|s| MessageResponse::Subscriptions { events: s.events() }),
        MessageSend::ListAgents {} => daemon
            .project_agents(session)
            .map(|agents| MessageResponse::Agents { agents }),
    };
    answer.unwrap_or_else(|refusal| {
        crate::log!("session {session}: message refused: {refusal}");
        MessageResponse::MessageRefused {
            message: refusal.to_string(),
            refusal,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::Child;

    #[test]
    fn requests_parse_strictly() {
        let send: MessageSend = serde_json::from_value(serde_json::json!({
            "kind": "send", "to": {"kind": "parent"}, "text": "done"
        }))
        .unwrap();
        assert_eq!(
            send,
            MessageSend::Send {
                to: Address::Parent,
                text: "done".into(),
                expects_reply: false
            }
        );
        let child: MessageSend = serde_json::from_value(serde_json::json!({
            "kind": "send", "to": {"kind": "child", "child": {"kind": "item", "item": "#12"}},
            "text": "which file?", "expects_reply": true
        }))
        .unwrap();
        assert!(matches!(
            child,
            MessageSend::Send {
                to: Address::Child {
                    child: Child::Item { .. }
                },
                expects_reply: true,
                ..
            }
        ));
        let reply: MessageSend =
            serde_json::from_value(serde_json::json!({"kind": "reply", "question": 41, "text": "auth.rs"})).unwrap();
        assert_eq!(
            reply,
            MessageSend::Reply {
                question: 41,
                text: "auth.rs".into()
            }
        );
        assert!(
            serde_json::from_value::<MessageSend>(
                serde_json::json!({"kind": "reply", "question": 41, "text": "x", "to": {"kind": "parent"}})
            )
            .is_err(),
            "a reply names no recipient"
        );
        let subscribe: MessageSend =
            serde_json::from_value(serde_json::json!({"kind": "subscribe", "events": ["in_review"]})).unwrap();
        assert_eq!(
            subscribe,
            MessageSend::Subscribe {
                events: vec![Subscribable::InReview]
            }
        );
        assert!(
            serde_json::from_value::<MessageSend>(serde_json::json!({"kind": "subscribe", "events": ["done"]}))
                .is_err(),
            "Done is always sent"
        );
        let list: MessageSend = serde_json::from_value(serde_json::json!({"kind": "list_agents"})).unwrap();
        assert_eq!(list, MessageSend::ListAgents {});
        let agent: MessageSend = serde_json::from_value(serde_json::json!({
            "kind": "send", "to": {"kind": "agent", "agent": {"kind": "project"}}, "text": "see thread 5"
        }))
        .unwrap();
        assert!(matches!(
            agent,
            MessageSend::Send {
                to: Address::Agent {
                    agent: crate::messages::AgentAddress::Project
                },
                ..
            }
        ));
        let answer = MessageResponse::Subscriptions {
            events: vec![Subscribable::InReview],
        };
        assert_eq!(
            serde_json::to_value(&answer).unwrap(),
            serde_json::json!({"type": "subscriptions", "events": ["in_review"]})
        );
    }

    #[test]
    fn answers_carry_the_refusal_and_its_words() {
        let refused = MessageResponse::MessageRefused {
            refusal: MessageRefusal::NoParent,
            message: MessageRefusal::NoParent.to_string(),
        };
        let json = serde_json::to_value(&refused).unwrap();
        assert_eq!(json["type"], "message_refused");
        assert_eq!(json["refusal"]["kind"], "no_parent");
        let sent = MessageResponse::MessageSent {
            sent: MessageSent {
                id: 3,
                recipient: "Epic".into(),
                held: false,
            },
        };
        assert_eq!(
            serde_json::to_value(&sent).unwrap(),
            serde_json::json!({"type": "message_sent", "id": 3, "recipient": "Epic", "held": false})
        );
    }
}
