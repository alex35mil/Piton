//! The view protocol's chat requests (`chat.*`): each one the daemon's shared chat operation (`daemon/chats.rs`), with
//! its refusal as the reply's error. A chat's session is then watched and answered through the `session.*` requests by
//! its key.

use std::sync::Arc;

use futures_util::FutureExt;
use serde_json::{Value, json};

use super::Handled;
use crate::{
    chat::{ChatId, ChatScope, memory},
    daemon::{Caller, Daemon},
};

/// The most earlier sessions one `chat.history` page carries.
const HISTORY_PAGE: usize = 5;

fn reply<T: serde::Serialize, E: std::fmt::Display>(result: Result<T, E>) -> Result<Value, String> {
    result
        .map_err(|e| e.to_string())
        .and_then(|value| serde_json::to_value(value).map_err(|e| e.to_string()))
}

pub(super) fn open(daemon: &Arc<Daemon>, scope: ChatScope) -> Handled {
    let daemon = daemon.clone();
    // Reads the project's configuration and relations: off the connection's loop.
    Handled::Later(
        async move {
            tokio::task::spawn_blocking(move || reply(daemon.open_chat(scope, Caller::Apps)))
                .await
                .map_err(|e| e.to_string())?
        }
        .boxed(),
    )
}

pub(super) fn send(
    daemon: &Arc<Daemon>,
    chat: ChatId,
    message_id: String,
    text: String,
    draft: Option<crate::session::DraftKey>,
) -> Handled {
    let daemon = daemon.clone();
    Handled::Later(async move { reply(daemon.chat_send(chat, message_id, text, draft).await) }.boxed())
}

pub(super) fn stop(daemon: &Arc<Daemon>, chat: ChatId) -> Handled {
    let daemon = daemon.clone();
    Handled::Later(async move { reply(daemon.chat_stop(chat).await) }.boxed())
}

pub(super) fn clear(daemon: &Arc<Daemon>, chat: ChatId) -> Handled {
    let daemon = daemon.clone();
    Handled::Later(async move { reply(daemon.chat_clear(chat).await) }.boxed())
}

pub(super) fn history(daemon: &Arc<Daemon>, chat: ChatId, before: Option<u64>, limit: Option<usize>) -> Handled {
    let daemon = daemon.clone();
    let limit = limit.unwrap_or(HISTORY_PAGE).clamp(1, HISTORY_PAGE);
    Handled::Later(async move { reply(daemon.chat_history(chat, before, limit).await) }.boxed())
}

pub(super) fn memory(daemon: &Arc<Daemon>, chat: ChatId) -> Handled {
    let daemon = daemon.clone();
    Handled::Later(
        async move {
            tokio::task::spawn_blocking(move || reply(daemon.chat_memory(chat)))
                .await
                .map_err(|e| e.to_string())?
        }
        .boxed(),
    )
}

pub(super) fn memory_change(daemon: &Arc<Daemon>, chat: ChatId, change: memory::Change) -> Handled {
    let daemon = daemon.clone();
    Handled::Later(
        async move {
            tokio::task::spawn_blocking(move || {
                reply(daemon.chat_memory_change(chat, change, memory::Writer::User)).map(|view| json!({"memory": view}))
            })
            .await
            .map_err(|e| e.to_string())?
        }
        .boxed(),
    )
}
