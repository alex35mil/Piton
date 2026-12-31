//! Where a session's conversation is read from ([`Conversation`]): its running pi's view, or, while no pi runs it, its
//! file ([`Stopped`]), read-only. Reading a stopped one starts no pi. What an app asks of a conversation is the same for
//! either: its pages, an image, a tool's output, an edit's diff, and what Find looks for in it. A chat's goes on into its
//! chain's earlier files (`chats/history.rs`).

use std::{path::PathBuf, sync::Arc};

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{OnceCell, oneshot};

use super::{Daemon, places::record_place};
use crate::{
    project::place::{CheckoutPlace, PlaceRefusal},
    search::{MessageRef, References, Said, Sought},
    session::{
        self, CatchUp, ImageId, ItemId, Lifecycle, Message, Placement, SessionCmd, SessionHandle, SessionKey, View,
        ViewId, WorkerPlacement,
        file_change::{Before, FileChange},
    },
};

/// A session's conversation, wherever it's read from now.
#[derive(Clone)]
pub enum Conversation {
    Live(SessionHandle),
    Stopped(Arc<Stopped>),
}

/// A session no pi runs, read from its file once something asks: kept by the connection that watches it, and gone with
/// the watch.
pub struct Stopped {
    key: SessionKey,
    /// Its file; `None` for a chat whose next session has none yet: everything it has is earlier history.
    file: Option<PathBuf>,
    numbering: session::Numbering,
    /// Where its tools ran, while that's still its project's checkout: nothing is read from another's.
    workspace: Option<CheckoutPlace>,
    view: OnceCell<Arc<View>>,
}

/// One item that has what's looked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Match {
    pub item: ItemId,
    /// How many times the item has it.
    pub count: usize,
}

const ENDED: &str = "session ended";

impl Stopped {
    /// Its view, read from the file the first time.
    async fn view(&self) -> Result<&Arc<View>, String> {
        self.view
            .get_or_try_init(|| async {
                let (key, file, numbering) = (self.key, self.file.clone(), self.numbering);
                tokio::task::spawn_blocking(move || match file {
                    Some(file) => View::stopped(key, &file, numbering)
                        .map(Arc::new)
                        .ok_or_else(|| "this session's file can't be read any more".to_string()),
                    None => Ok(Arc::new(View::unwritten(key, numbering))),
                })
                .await
                .map_err(|e| e.to_string())?
            })
            .await
    }

    /// What a client that starts watching it gets: a snapshot of the newest `limit` entries, or, coming back with a copy
    /// (`from`) of the file as it still is, that nothing changed.
    pub async fn watched(&self, from: Option<(ViewId, u64)>, limit: usize) -> Result<Arc<str>, String> {
        let view = self.view().await?;
        Ok(match from.map(|(id, seq)| view.catch_up(id, seq)) {
            Some(CatchUp::Items(line)) => line,
            Some(CatchUp::Snapshot(_)) | None => view.snapshot(limit).to_string().into(),
        })
    }
}

impl Conversation {
    /// Asks a running session's task.
    async fn ask<T>(handle: &SessionHandle, make: impl FnOnce(oneshot::Sender<T>) -> SessionCmd) -> Result<T, String> {
        let (reply, answer) = oneshot::channel();
        handle.tx.send(make(reply)).map_err(|_| ENDED.to_string())?;
        answer.await.map_err(|_| ENDED.to_string())
    }

    /// The page of at most `limit` entries before item `before`.
    pub async fn history(&self, before: ItemId, limit: usize) -> Result<Value, String> {
        match self {
            Conversation::Live(handle) => {
                Self::ask(handle, |reply| SessionCmd::ConversationHistory { before, limit, reply }).await?
            }
            Conversation::Stopped(stopped) => Ok(stopped.view().await?.conversation_history(before, limit)),
        }
    }

    /// One of its images, by the id its reference has.
    pub async fn image(&self, image: ImageId) -> Result<Value, String> {
        match self {
            Conversation::Live(handle) => Self::ask(handle, |reply| SessionCmd::Image { image, reply }).await?,
            Conversation::Stopped(stopped) => stopped
                .view()
                .await?
                .image(image)
                .map(|found| json!(found))
                .ok_or_else(|| format!("no image {image}")),
        }
    }

    /// A tool call's full output.
    pub async fn tool_output(&self, call_id: String) -> Result<Value, String> {
        match self {
            Conversation::Live(handle) => Self::ask(handle, |reply| SessionCmd::ToolOutput { call_id, reply }).await?,
            Conversation::Stopped(stopped) => stopped
                .view()
                .await?
                .tool_output(&call_id)
                .cloned()
                .ok_or_else(|| format!("no output for tool call {call_id}")),
        }
    }

    /// An `edit` or `write` call's change, where its file's earlier version is, and where its tools run.
    pub async fn tool_change(&self, call_id: String) -> Result<(FileChange, Before, Option<PathBuf>), String> {
        match self {
            Conversation::Live(handle) => Self::ask(handle, |reply| SessionCmd::ToolDiff { call_id, reply })
                .await?
                .map(|(change, before, workspace)| (change, before, Some(workspace))),
            Conversation::Stopped(stopped) => stopped
                .view()
                .await?
                .file_change(&call_id)
                .map(|(change, before)| {
                    let there = stopped.workspace.as_ref().filter(|place| place.confirm().is_ok());
                    (change, before, there.map(|place| place.checkout().to_path_buf()))
                })
                .ok_or_else(|| format!("tool call {call_id} isn't an edit or a write")),
        }
    }

    /// Its messages that are searched, oldest first.
    async fn messages(&self) -> Result<Vec<Message>, String> {
        match self {
            Conversation::Live(handle) => Self::ask(handle, |reply| SessionCmd::Said { reply }).await,
            Conversation::Stopped(stopped) => Ok(stopped.view().await?.messages()),
        }
    }
}

impl Daemon {
    /// `key`'s conversation, to start watching it: its running pi's, or its file's while it's stopped or archived. `None`
    /// for any other: one that's starting is watched once its pi runs, never from the file it's about to go on in.
    pub fn conversation(&self, key: SessionKey) -> Option<Conversation> {
        if let Some(handle) = self.session(key) {
            return Some(Conversation::Live(handle));
        }
        let stopped = |file: Option<PathBuf>, numbering, workspace: Result<CheckoutPlace, PlaceRefusal>| {
            let workspace = workspace.ok();
            Conversation::Stopped(Arc::new(Stopped {
                key,
                file,
                numbering,
                workspace,
                view: OnceCell::new(),
            }))
        };
        if let Some(record) = self.records.get(key) {
            if !readable(&record.placement) {
                return None;
            }
            // An archived one's worker is gone: what its files became is in the source, if anywhere.
            let workspace = match record.workspace() {
                Some(_) => record_place(&record),
                None => CheckoutPlace::kept_source(&record.project),
            };
            return match record.owner {
                session::Owner::Chat { .. } => Some(stopped(
                    self.chat_current_file(key),
                    self.chat_numbering(key),
                    workspace,
                )),
                session::Owner::Standalone => record
                    .placement
                    .file()
                    .map(|file| stopped(Some(file.clone()), session::Numbering::Session, workspace)),
            };
        }
        let (file, project) = self.unrecorded_file(key)?;
        let source = CheckoutPlace::kept_source(&project);
        Some(stopped(Some(file), session::Numbering::Session, source))
    }

    /// Where `sought` is in `key`'s whole conversation, a chat's earlier sessions included, oldest first.
    pub async fn find_in(
        &self,
        key: SessionKey,
        conversation: &Conversation,
        sought: Sought,
    ) -> Result<Vec<Match>, String> {
        let earlier = self.chat_earlier_messages(key).await?;
        let messages = conversation.messages().await?;
        tokio::task::spawn_blocking(move || {
            let current: Vec<(ItemId, Said)> = said(&messages).collect();
            let all = || earlier.iter().chain(&current);
            let counts = sought.count(all().map(|(_, said)| said.text.as_str()))?;
            Ok(all()
                .zip(counts)
                .filter(|(_, count)| *count > 0)
                .map(|((item, _), count)| Match { item: *item, count })
                .collect())
        })
        .await
        .map_err(|e| e.to_string())?
    }

    /// The item that shows `message` in `key`'s conversation; `None` when the conversation doesn't have it (any more).
    pub async fn locate(
        &self,
        key: SessionKey,
        conversation: &Conversation,
        message: MessageRef,
    ) -> Result<Option<ItemId>, String> {
        let messages = conversation.messages().await?;
        if let Some(found) = messages.iter().rev().find(|m| m.message == message) {
            return Ok(Some(found.item));
        }
        let earlier = self.chat_earlier_messages(key).await?;
        Ok(earlier
            .iter()
            .rev()
            .find(|(_, said)| said.message == message)
            .map(|(item, _)| *item))
    }
}

/// Whether a session's file is its conversation as it stands: it's stopped, or its worker was deleted.
fn readable(placement: &Placement) -> bool {
    match placement {
        Placement::Source { lifecycle }
        | Placement::Worker {
            worker: WorkerPlacement::Active { lifecycle, .. },
        } => match lifecycle {
            Lifecycle::Stopped { .. } => true,
            Lifecycle::Creating { .. } | Lifecycle::Live { .. } | Lifecycle::Failed { .. } => false,
        },
        Placement::Worker {
            worker: WorkerPlacement::Archived { .. },
        } => true,
        Placement::Worker {
            worker: WorkerPlacement::Pending { .. },
        } => false,
    }
}

/// `messages` as they read on screen, by item.
pub(super) fn said(messages: &[Message]) -> impl Iterator<Item = (ItemId, Said)> {
    messages.iter().filter_map(|message| {
        let content: Vec<&str> = message.content.iter().map(String::as_str).collect();
        Some((message.item, Said::new(message.message, &content, References::Shown)?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Run, Step};

    #[test]
    fn only_a_stopped_or_archived_session_is_read_from_its_file() {
        let file = PathBuf::from("/s/a.jsonl");
        let source = |lifecycle| Placement::Source { lifecycle };
        assert!(readable(&source(Lifecycle::Stopped { file: file.clone() })));
        assert!(readable(&Placement::Worker {
            worker: WorkerPlacement::Archived {
                name: "fix".into(),
                file: file.clone(),
            },
        }));
        // Resuming, its file is about to go on: a client that got it here would wait for changes that never come.
        assert!(!readable(&source(Lifecycle::Creating {
            run: Run::Resume { file: file.clone() },
            step: Step::Launch,
        })));
        assert!(!readable(&source(Lifecycle::Live { file })));
    }
}
