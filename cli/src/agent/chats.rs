//! What a chat session's agent may ask (`chat`): its chat's state, a search of the chat's archive and a read of an
//! earlier session's turns, and its memory. Only pi's own process of a chat's session asks; the daemon answers from its
//! chat (`daemon/chats.rs`). Nothing here asks the user: the chat's write mode is the extension's to follow, and
//! `manual` is refused here.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{
    chat::{ChatError, archive::Turn, memory},
    daemon::{ChatRequestError, ChatState, Daemon},
    session::SessionKey,
};

/// What the extension asks. Every variant has fields (`{}` when none), so a stray field is refused: serde ignores
/// them on a unit variant.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ChatOp {
    /// The chat, its subject and settings, and the session before the current one.
    State {},
    /// The archive's best turns for `query`, between `after` and `before` (Unix ms) when given.
    HistorySearch {
        query: String,
        #[serde(default)]
        after: Option<u64>,
        #[serde(default)]
        before: Option<u64>,
    },
    /// The turns around `turn` of an earlier session's `file` (a hit's), `around` on each side.
    HistoryRead {
        file: PathBuf,
        turn: u32,
        #[serde(default = "default_around")]
        around: u32,
    },
    MemoryRead {},
    /// A change to one entry, cited from the session's current turn.
    MemoryWrite {
        change: memory::Change,
    },
}

fn default_around() -> u32 {
    1
}

/// What a `chat` request answers.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatResponse {
    State(Box<ChatState>),
    Hits {
        hits: Vec<crate::state::Hit>,
    },
    Turns {
        turns: Vec<Turn>,
    },
    Memory {
        memory: memory::MemoryView,
    },
    /// Refused or failed, with why. Named apart from the channel's own `refused`, which means the request wasn't
    /// handled at all.
    ChatRefused {
        error: ChatRequestError,
    },
}

pub fn serve(daemon: &Daemon, session: SessionKey, op: ChatOp) -> ChatResponse {
    let refused = |error: ChatError| ChatResponse::ChatRefused {
        error: ChatRequestError::Chat(error),
    };
    match op {
        ChatOp::State {} => match daemon.chat_state(session) {
            Ok(state) => ChatResponse::State(Box::new(state)),
            Err(e) => refused(e),
        },
        ChatOp::HistorySearch { query, after, before } => {
            match daemon.chat_history_search(session, &query, after, before) {
                Ok(hits) => ChatResponse::Hits { hits },
                Err(e) => refused(e),
            }
        }
        ChatOp::HistoryRead { file, turn, around } => match daemon.chat_history_read(session, &file, turn, around) {
            Ok(turns) => ChatResponse::Turns { turns },
            Err(e) => refused(e),
        },
        // A thread reads and writes its project chat's memory.
        ChatOp::MemoryRead {} => match daemon.memory_chat_of(session) {
            Ok(chat) => match daemon.chat_memory(chat.id) {
                Ok(memory) => ChatResponse::Memory { memory },
                Err(error) => ChatResponse::ChatRefused { error },
            },
            Err(e) => refused(e),
        },
        ChatOp::MemoryWrite { change } => match daemon.memory_chat_of(session) {
            Ok(chat) => {
                let writer = memory::Writer::Agent {
                    source: daemon.chat_memory_source(session),
                };
                match daemon.chat_memory_change(chat.id, change, writer) {
                    Ok(memory) => ChatResponse::Memory { memory },
                    Err(error) => ChatResponse::ChatRefused { error },
                }
            }
            Err(e) => refused(e),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ops_parse_strictly() {
        let op: ChatOp = serde_json::from_str(r#"{"kind":"history_read","file":"/f","turn":3}"#).unwrap();
        assert_eq!(
            op,
            ChatOp::HistoryRead {
                file: "/f".into(),
                turn: 3,
                around: 1
            }
        );
        let write: ChatOp =
            serde_json::from_str(r#"{"kind":"memory_write","change":{"kind":"add","text":"x"}}"#).unwrap();
        assert!(matches!(write, ChatOp::MemoryWrite { .. }));
        assert!(serde_json::from_str::<ChatOp>(r#"{"kind":"state","x":1}"#).is_err());
        assert!(serde_json::from_str::<ChatOp>(r#"{"kind":"history_search"}"#).is_err());
    }
}
