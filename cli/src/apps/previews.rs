//! A session's previews for the apps: the list, one page's data (`daemon/previews.rs`), and the user's comments
//! (`daemon/preview_comments.rs`). They use the state database and files: off the connection's loop.

use std::sync::Arc;

use base64::Engine;
use futures_util::FutureExt;
use serde_json::{Value, json};

use super::Handled;
use crate::{
    daemon::Daemon,
    previews::{
        PreviewError, PreviewId, RevisionRef,
        comments::{CommentError, CommentRef, NewComment},
    },
    session::SessionKey,
};

pub(super) fn list(daemon: &Arc<Daemon>, session: SessionKey) -> Handled {
    let daemon = daemon.clone();
    blocking(move || daemon.previews(session).map(|previews| json!({"previews": previews})))
}

pub(super) fn page(daemon: &Arc<Daemon>, of: RevisionRef, variant: usize) -> Handled {
    let daemon = daemon.clone();
    blocking(move || {
        let page = daemon.open_preview_page(of, variant)?;
        Ok::<_, PreviewError>(json!({"data": base64::engine::general_purpose::STANDARD.encode(page)}))
    })
}

/// `picture` is `comment`'s, in base64.
pub(super) fn add_comment(daemon: &Arc<Daemon>, mut comment: NewComment, picture: String) -> Handled {
    let daemon = daemon.clone();
    blocking(move || {
        comment.picture = base64::engine::general_purpose::STANDARD
            .decode(picture)
            .map_err(|_| CommentError::Picture)?;
        Ok::<_, CommentError>(json!({"number": daemon.add_comment(comment)?}))
    })
}

pub(super) fn edit_comment(daemon: &Arc<Daemon>, of: CommentRef, text: String) -> Handled {
    let daemon = daemon.clone();
    blocking(move || daemon.edit_comment(of, &text).map(|()| json!({})))
}

pub(super) fn delete_comment(daemon: &Arc<Daemon>, of: CommentRef) -> Handled {
    let daemon = daemon.clone();
    blocking(move || daemon.delete_comment(of).map(|()| json!({})))
}

pub(super) fn send_comments(daemon: &Arc<Daemon>, preview: PreviewId) -> Handled {
    let daemon = daemon.clone();
    // Its own task: a connection that closes meanwhile doesn't stop between the send and what's kept of it.
    let sending = tokio::spawn(async move { daemon.send_comments(preview).await });
    Handled::Later(
        async move {
            sending
                .await
                .map_err(|e| e.to_string())?
                .map(|()| json!({}))
                .map_err(|e| e.to_string())
        }
        .boxed(),
    )
}

fn blocking<E: std::fmt::Display>(work: impl FnOnce() -> Result<Value, E> + Send + 'static) -> Handled {
    Handled::Later(
        async move {
            tokio::task::spawn_blocking(move || work().map_err(|e| e.to_string()))
                .await
                .map_err(|e| e.to_string())?
        }
        .boxed(),
    )
}
