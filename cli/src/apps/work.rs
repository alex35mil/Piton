//! The view protocol's requests about the user's work: the boards and items' pages a connection has open
//! (`daemon/work_feeds.rs`), the user's changes (`daemon/work_changes.rs`), search, and what a page only names: documents'
//! texts and files; also removing finished work's scratch files. Most of them read a project's settings or files: off the connection's loop.

use std::{collections::BTreeMap, sync::Arc};

use base64::Engine;
use futures_util::FutureExt;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use super::{Handled, blocking};
use crate::{
    daemon::{Daemon, Following, WatchedWork, WorkChange},
    project::identity::ProjectId,
    state::ChangeKey,
    work::AttemptId,
    work_files::{ContentId, DocumentId, RevisionNumber, Scratch},
};

/// The boards and pages a connection has open. Its end closes them.
pub(super) type Watching = BTreeMap<WatchedWork, Following>;

/// The most of a document or a file in one reply: the apps' WebSocket takes 16 MiB at once, and this grows by a third.
const PIECE: usize = 4 * 1024 * 1024;

/// Opens it, again when it was open: everything is sent before the reply.
pub(super) fn watch(
    daemon: &Arc<Daemon>,
    watching: &mut Watching,
    out: &UnboundedSender<Arc<str>>,
    what: WatchedWork,
) -> Handled {
    let following = Following::default();
    let weak = Arc::downgrade(&following);
    watching.insert(what, following);
    let (daemon, out) = (daemon.clone(), out.clone());
    blocking(move || daemon.open_work(what, &weak, &out).map(|()| json!({})))
}

pub(super) fn unwatch(watching: &mut Watching, what: WatchedWork) -> Handled {
    watching.remove(&what);
    Ok(json!({})).into()
}

/// The reply goes out once every board and page shows the change.
pub(super) fn change(daemon: &Arc<Daemon>, key: String, change: WorkChange) -> Handled {
    let Some(key) = ChangeKey::parse(&key) else {
        return Err("a change's key is 8 to 64 letters, digits, and dashes".to_string()).into();
    };
    let daemon = daemon.clone();
    Handled::Later(
        async move {
            let changing = daemon.clone();
            let changed = tokio::task::spawn_blocking(move || changing.change_work(&key, change));
            match changed.await.map_err(|e| e.to_string())? {
                Ok((item, count)) => {
                    daemon.work_sent(count).await;
                    Ok(json!({"item": item}))
                }
                Err(refused) => Ok(json!({"refused": refused.refusal(), "message": refused.to_string()})),
            }
        }
        .boxed(),
    )
}

pub(super) fn search(daemon: &Arc<Daemon>, query: String, project: Option<ProjectId>) -> Handled {
    let daemon = daemon.clone();
    blocking(move || daemon.find_items(&query, project).map(|items| json!({"items": items})))
}

pub(super) fn revisions(daemon: &Arc<Daemon>, document: DocumentId) -> Handled {
    let daemon = daemon.clone();
    blocking(move || {
        daemon
            .document_revisions(document)
            .map(|revisions| json!({"revisions": revisions}))
    })
}

pub(super) fn text(daemon: &Arc<Daemon>, document: DocumentId, revision: RevisionNumber, from: usize) -> Handled {
    let daemon = daemon.clone();
    blocking(move || {
        let text = daemon.document_text(document, revision).map_err(|e| e.to_string())?;
        let text = text.ok_or("there's no such revision")?;
        Ok::<_, String>(piece(text.as_bytes(), from))
    })
}

pub(super) fn file(daemon: &Arc<Daemon>, content: String, from: usize) -> Handled {
    let Some(content) = ContentId::kept(content) else {
        return Err("there's no such file".to_string()).into();
    };
    let daemon = daemon.clone();
    blocking(move || daemon.work_file_content(&content).map(|content| piece(&content, from)))
}

pub(super) fn scratch(daemon: &Arc<Daemon>, attempt: AttemptId) -> Handled {
    let daemon = daemon.clone();
    blocking(move || daemon.removable_scratch(attempt).map(scratch_reply))
}

pub(super) fn remove_scratch(daemon: &Arc<Daemon>, attempt: AttemptId, seen: Scratch) -> Handled {
    let daemon = daemon.clone();
    blocking(move || daemon.remove_scratch(attempt, &seen).map(|()| json!({})))
}

pub(crate) fn scratch_reply(scratch: Option<Scratch>) -> Value {
    match scratch {
        Some(scratch) => json!({"scratch": scratch}),
        None => json!({}),
    }
}

/// What's in `content` from `from` on, as much as fits, and how much there is in all.
fn piece(content: &[u8], from: usize) -> Value {
    let rest = content.get(from..).unwrap_or_default();
    let data = base64::engine::general_purpose::STANDARD.encode(&rest[..rest.len().min(PIECE)]);
    json!({"data": data, "size": content.len()})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_file_comes_in_pieces() {
        let content: Vec<u8> = (0..PIECE * 2 + 5).map(|n| (n % 251) as u8).collect();
        let mut read = Vec::new();
        let mut pieces = 0;
        while read.len() < content.len() {
            let piece = piece(&content, read.len());
            assert_eq!(piece["size"], json!(content.len()));
            let data = piece["data"].as_str().unwrap();
            read.extend(base64::engine::general_purpose::STANDARD.decode(data).unwrap());
            pieces += 1;
        }
        assert_eq!((read == content, pieces), (true, 3));
        assert_eq!(piece(&content, content.len() + 1)["data"], json!(""));
        assert_eq!(piece(&[], 0), json!({"data": "", "size": 0}));
    }
}
