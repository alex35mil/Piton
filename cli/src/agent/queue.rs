//! The queue extension's requests (`queue`): pi's process hands the daemon each message pi would have queued, and asks,
//! at each of pi's boundaries, for the one message to hand pi: the user's, or a batch of other agents' messages
//! (`crate::messages`). The session owns the queue (`session/queue.rs`); this file is the channel's side of it.
//! Neither asks the user.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::oneshot;

use crate::{
    daemon::Daemon,
    session::{
        SessionCmd, SessionKey,
        queue::{Boundary, Ended, Lane},
    },
};

/// What the extension asks.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum QueueOp {
    /// A message pi would have queued in `lane`, with pi's image blocks (`{type, data, mimeType}`).
    Add {
        lane: Lane,
        text: String,
        #[serde(default)]
        images: Vec<Value>,
    },
    /// pi reached `boundary` after a turn or run that `ended` so: the message to hand it, if any. A turn's end gets its
    /// answer only once no steer is being edited, however long that takes.
    Next { boundary: Boundary, ended: Ended },
    /// The run was aborted while a `next` waits: that one is answered at once, with nothing.
    Stopped,
}

/// What a `queue` request answers.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum QueueResponse {
    /// Queued.
    Added,
    /// The message to hand pi now, or none.
    Next { handover: Option<Handover> },
    /// The queue is kept as after any abort, and nothing waits any more.
    Stopped,
    /// The session ended.
    Ended,
}

/// The message handed to pi, as the extension sends it. `deliver_as` is pi's `steer` or `followUp`; at `settled` the
/// extension starts a run with it instead.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Handover {
    /// The user's: `sendUserMessage`, images as pi's blocks.
    User {
        deliver_as: &'static str,
        text: String,
        images: Vec<Value>,
    },
    /// Other agents' messages: one `sendMessage` of Piton's custom type, never a user message (no template or skill
    /// expands from it). `details` is what the apps show and what tells the daemon they arrived.
    Messages {
        deliver_as: &'static str,
        custom_type: &'static str,
        text: String,
        details: crate::messages::BatchDetails,
    },
}

/// Hands the request to the session and waits for its answer.
pub async fn serve(daemon: &Daemon, session: SessionKey, op: QueueOp) -> QueueResponse {
    let Some(handle) = daemon.session(session) else {
        return QueueResponse::Ended;
    };
    let (reply, answer) = oneshot::channel();
    if handle.tx.send(SessionCmd::Queue { op, reply }).is_err() {
        return QueueResponse::Ended;
    }
    answer.await.unwrap_or(QueueResponse::Ended)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ops_parse() {
        let add: QueueOp = serde_json::from_value(serde_json::json!({
            "kind": "add", "lane": "follow_up", "text": "later",
            "images": [{"type": "image", "data": "AA", "mimeType": "image/png"}]
        }))
        .unwrap();
        assert!(matches!(add, QueueOp::Add { lane: Lane::FollowUp, ref images, .. } if images.len() == 1));
        let next: QueueOp =
            serde_json::from_value(serde_json::json!({"kind": "next", "boundary": "turn_end", "ended": "normally"}))
                .unwrap();
        assert_eq!(
            next,
            QueueOp::Next {
                boundary: Boundary::TurnEnd,
                ended: Ended::Normally
            }
        );
        let stray = serde_json::from_value::<QueueOp>(
            serde_json::json!({"kind": "next", "boundary": "x", "ended": "normally"}),
        );
        assert!(stray.is_err());
    }
}
