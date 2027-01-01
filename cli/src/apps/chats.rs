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
    project::identity::ProjectId,
};

fn reply<T: serde::Serialize, E: std::fmt::Display>(result: Result<T, E>) -> Result<Value, String> {
    result
        .map_err(|e| e.to_string())
        .and_then(|value| serde_json::to_value(value).map_err(|e| e.to_string()))
}

pub(super) fn open(daemon: &Arc<Daemon>, scope: ChatScope<ProjectId>) -> Handled {
    let scope = match scope.try_named(|project| daemon.project_place(project).map(|place| place.source().to_path_buf()))
    {
        Ok(scope) => scope,
        Err(e) => return Handled::Now(Err(e.to_string())),
    };
    let daemon = daemon.clone();
    // A parent's item may be read from the tracker: off the connection's loop.
    Handled::Later(async move { reply(daemon.open_chat(scope, Caller::Apps).await) }.boxed())
}

pub(super) fn send(
    daemon: &Arc<Daemon>,
    chat: ChatId,
    message_id: String,
    text: crate::session::message_text::MessageText,
    mode: crate::session::SendMode,
    draft: Option<crate::session::DraftKey>,
) -> Handled {
    let daemon = daemon.clone();
    Handled::Later(async move { reply(daemon.chat_send(chat, message_id, text, mode, draft).await) }.boxed())
}

pub(super) fn restore(daemon: &Arc<Daemon>, chat: ChatId) -> Handled {
    let daemon = daemon.clone();
    Handled::Later(async move { reply(daemon.restore_chat(chat).await.map(|()| json!({}))) }.boxed())
}

pub(super) fn delete(daemon: &Arc<Daemon>, chat: ChatId) -> Handled {
    let daemon = daemon.clone();
    Handled::Later(async move { reply(daemon.delete_chat(chat).await.map(|()| json!({}))) }.boxed())
}

pub(super) fn stop(daemon: &Arc<Daemon>, chat: ChatId) -> Handled {
    let daemon = daemon.clone();
    Handled::Later(async move { reply(daemon.chat_stop(chat).await) }.boxed())
}

pub(super) fn clear(daemon: &Arc<Daemon>, chat: ChatId) -> Handled {
    let daemon = daemon.clone();
    Handled::Later(async move { reply(daemon.chat_clear(chat).await) }.boxed())
}

pub(super) fn set_gates(daemon: &Arc<Daemon>, chat: ChatId, gates: crate::session::gates::GateChanges) -> Handled {
    let daemon = daemon.clone();
    Handled::Later(
        async move {
            tokio::task::spawn_blocking(move || reply(daemon.chat_set_gates(chat, gates)))
                .await
                .map_err(|e| e.to_string())?
        }
        .boxed(),
    )
}

pub(super) fn choose(
    daemon: &Arc<Daemon>,
    chat: ChatId,
    models: crate::chat::models::ChatModels,
    over: Option<crate::pi::models::ModelChoice>,
) -> Handled {
    let daemon = daemon.clone();
    Handled::Later(async move { reply(daemon.chat_choose(chat, models, over).await) }.boxed())
}

pub(super) fn models(daemon: &Arc<Daemon>, chat: ChatId) -> Handled {
    let daemon = daemon.clone();
    Handled::Later(async move { reply(daemon.chat_model_list(chat).await) }.boxed())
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

pub(super) fn memory_source(daemon: &Arc<Daemon>, chat: ChatId, entry: u32) -> Handled {
    let daemon = daemon.clone();
    Handled::Later(
        async move {
            match daemon.chat_memory_exchange(chat, entry).await {
                Ok(Some(turn)) => reply(Ok::<_, String>(json!({"turn": turn}))),
                Ok(None) => Ok(json!({})),
                Err(e) => Err(e.to_string()),
            }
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
