//! The view protocol's search requests: every session's messages (`sessions.search`), and one conversation's
//! (`conversation.find`, `conversation.locate`), read from wherever the connection reads it.

use std::sync::Arc;

use futures_util::FutureExt;
use serde_json::json;

use super::Handled;
use crate::{
    daemon::{Conversation, Daemon},
    search::{MessageRef, Sought},
    session::SessionKey,
};

pub(super) fn sessions(daemon: &Arc<Daemon>, query: String) -> Handled {
    let daemon = daemon.clone();
    Handled::Later(
        async move {
            let found = daemon.search_sessions(&query).await?;
            serde_json::to_value(found).map_err(|e| e.to_string())
        }
        .boxed(),
    )
}

pub(super) fn find(
    daemon: &Arc<Daemon>,
    session: SessionKey,
    conversation: Result<Conversation, String>,
    sought: Sought,
) -> Handled {
    let daemon = daemon.clone();
    Handled::Later(
        async move {
            let matches = daemon.find_in(session, &conversation?, sought).await?;
            Ok(json!({"matches": matches}))
        }
        .boxed(),
    )
}

pub(super) fn locate(
    daemon: &Arc<Daemon>,
    session: SessionKey,
    conversation: Result<Conversation, String>,
    message: MessageRef,
) -> Handled {
    let daemon = daemon.clone();
    Handled::Later(async move { Ok(json!({"item": daemon.locate(session, &conversation?, message).await?})) }.boxed())
}
