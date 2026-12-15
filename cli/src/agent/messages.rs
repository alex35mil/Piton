//! A session's agent sends a message to another agent (`message_send`): to its parent or a child (`send`), or the answer
//! to a question it got (`reply`). The daemon resolves the recipient and delivers it (`daemon/messages.rs`); nothing is
//! asked of the user, and nothing waits for an answer: a reply arrives as a message.

use serde::{Deserialize, Serialize};

use crate::{
    daemon::{Daemon, MessageSent},
    messages::{Address, MessageId, MessageRefusal},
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
}

pub fn serve(daemon: &std::sync::Arc<Daemon>, session: SessionKey, request: MessageSend) -> MessageResponse {
    let sent = match request {
        MessageSend::Send {
            to,
            text,
            expects_reply,
        } => daemon.send_message(session, to, text, expects_reply),
        MessageSend::Reply { question, text } => daemon.reply_to_message(session, question, text),
    };
    match sent {
        Ok(sent) => MessageResponse::MessageSent { sent },
        Err(refusal) => {
            crate::log!("session {session}: message refused: {refusal}");
            MessageResponse::MessageRefused {
                message: refusal.to_string(),
                refusal,
            }
        }
    }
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
