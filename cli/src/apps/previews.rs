//! A session's previews for the apps: the list, and one page's data (`daemon/previews.rs`). Both read the state database
//! or a file: off the connection's loop.

use std::sync::Arc;

use base64::Engine;
use futures_util::FutureExt;
use serde_json::{Value, json};

use super::Handled;
use crate::{
    daemon::Daemon,
    previews::{PreviewError, RevisionRef},
    session::SessionKey,
};

pub(super) fn list(daemon: &Arc<Daemon>, session: SessionKey) -> Handled {
    let daemon = daemon.clone();
    blocking(move || Ok(json!({"previews": daemon.previews(session)?})))
}

pub(super) fn page(daemon: &Arc<Daemon>, of: RevisionRef, variant: usize) -> Handled {
    let daemon = daemon.clone();
    blocking(move || {
        let page = daemon.open_preview_page(of, variant)?;
        Ok(json!({"data": base64::engine::general_purpose::STANDARD.encode(page)}))
    })
}

fn blocking(work: impl FnOnce() -> Result<Value, PreviewError> + Send + 'static) -> Handled {
    Handled::Later(
        async move {
            tokio::task::spawn_blocking(move || work().map_err(|e| e.to_string()))
                .await
                .map_err(|e| e.to_string())?
        }
        .boxed(),
    )
}
