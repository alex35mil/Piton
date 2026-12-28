//! The user's comments on previews, across the daemon (`crate::previews::comments` has the model): keeping them as
//! they're typed, sending a preview's drafts to its session's agent as one message, giving them with a picked variant,
//! and taking them back when their message never reached the agent. The apps hear of each change with the session list.

use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::Daemon;
use crate::{
    previews::{
        Folder, Preview, PreviewId, RevisionRef,
        comments::{self, Comment, CommentError, CommentNumber, CommentRef, NewComment},
    },
    session::{self, Owner, SendMode, SentBy, SessionCmd, SessionHandle, SessionKey, ViewCommand, lock},
    state::Added,
};

/// A preview's drafts, written for its agent.
pub struct Written {
    session: SessionKey,
    preview: PreviewId,
    /// The message's id for the session.
    send: String,
    comments: Vec<Comment>,
    pub text: String,
    /// pi's image blocks, one for each comment, in order.
    pub images: Vec<Value>,
}

impl Daemon {
    /// Keeps a comment the user began, as a draft: its number.
    pub fn add_comment(&self, comment: NewComment) -> Result<CommentNumber, CommentError> {
        let comment = comment.checked()?;
        let folder = self.commented_folder(comment.on, comment.variant)?;
        // Before its row, as a revision's pages: a picture no row names goes with its revision.
        self.preview_files
            .write_picture(&folder, &comment.key, &comment.picture)?;
        let added = lock(&self.state).add_comment(&comment, session::now_ms())?;
        match added {
            Added::Kept(number) => {
                let _ = self.list_changed.send(());
                Ok(number)
            }
            Added::Full => {
                self.preview_files.remove_picture(&folder, &comment.key);
                Err(CommentError::TooMany)
            }
        }
    }

    pub fn edit_comment(&self, of: CommentRef, text: &str) -> Result<(), CommentError> {
        let text = comments::checked_text(text)?;
        match lock(&self.state).edit_comment(of, &text)? {
            true => {
                let _ = self.list_changed.send(());
                Ok(())
            }
            false => Err(CommentError::NotDraft { number: of.number }),
        }
    }

    pub fn delete_comment(&self, of: CommentRef) -> Result<(), CommentError> {
        let (on, key) = lock(&self.state)
            .delete_comment(of)?
            .ok_or(CommentError::NotDraft { number: of.number })?;
        if let Some(folder) = lock(&self.state).preview_folder(on)? {
            self.preview_files.remove_picture(&folder, &key);
        }
        let _ = self.list_changed.send(());
        Ok(())
    }

    /// Sends `preview`'s drafts to its session's agent as a message from the user. They're sent once the session took
    /// it; until then they stay drafts.
    pub async fn send_comments(self: &Arc<Self>, preview: PreviewId) -> Result<(), CommentError> {
        // One at a time: two devices, or a send and a pick, never take the same drafts.
        let _sending = self.comment_sends.lock().await;
        let written = self
            .off_runtime(move |daemon| daemon.write_comments(preview))
            .await?
            .ok_or(CommentError::NothingToSend)?;
        self.deliver_comments(&written)
            .await
            .map_err(|why| CommentError::NotSent { why })?;
        crate::log!(
            "session {}: {} comment(s) on preview {preview} sent",
            written.session,
            written.comments.len()
        );
        self.off_runtime(move |daemon| daemon.comments_sent(&written)).await
    }

    /// The drafts of `preview`, given to its agent with the variant the user picked; none when there are none.
    pub async fn take_comments(self: &Arc<Self>, preview: PreviewId) -> Result<Option<Written>, CommentError> {
        let _sending = self.comment_sends.lock().await;
        self.off_runtime(move |daemon| {
            let written = daemon.write_comments(preview)?;
            if let Some(written) = &written {
                daemon.comments_sent(written)?;
            }
            Ok(written)
        })
        .await
    }

    /// Messages of these ids left a session's queue without reaching its agent: the comments among them are drafts again.
    pub(super) fn messages_dropped(&self, session: SessionKey, ids: Vec<String>) {
        let sends: Vec<String> = ids.into_iter().filter(|id| comments::is_send(id)).collect();
        if sends.is_empty() {
            return;
        }
        match lock(&self.state).give_comments_back(&sends) {
            Ok(true) => {
                crate::log!("session {session}: comments its agent never got are drafts again");
                let _ = self.list_changed.send(());
            }
            Ok(false) => {}
            Err(e) => crate::log!("session {session}: can't take its unsent comments back: {e}"),
        }
    }

    /// Where the revision a comment is on has its files, when it has that variant.
    fn commented_folder(&self, on: RevisionRef, variant: usize) -> Result<Folder, CommentError> {
        let folder = lock(&self.state).preview_folder(on)?.ok_or(CommentError::Gone)?;
        match self.preview_files.has_page(&folder, variant) {
            true => Ok(folder),
            false => Err(CommentError::Gone),
        }
    }

    fn write_comments(&self, preview: PreviewId) -> Result<Option<Written>, CommentError> {
        let state = lock(&self.state);
        let of = state.commented_preview(preview)?.ok_or(CommentError::Gone)?;
        let drafts = state.comment_drafts(preview)?;
        if drafts.is_empty() {
            return Ok(None);
        }
        let revisions = state
            .previews(of.session)?
            .into_iter()
            .find(|kept| kept.id == preview)
            .map(|Preview { revisions, .. }| revisions)
            .unwrap_or_default();
        let folders: Vec<Option<Folder>> = drafts
            .iter()
            .map(|(comment, _)| {
                state.preview_folder(RevisionRef {
                    preview,
                    revision: comment.revision,
                })
            })
            .collect::<Result<_, _>>()?;
        drop(state);
        let mut images = Vec::new();
        for ((_, key), folder) in drafts.iter().zip(folders) {
            let folder = folder.ok_or(CommentError::Gone)?;
            let data = self.preview_files.read_picture(&folder, key)?;
            images.push(json!({"type": "image", "data": data, "mimeType": "image/png"}));
        }
        let comments: Vec<Comment> = drafts.into_iter().map(|(comment, _)| comment).collect();
        Ok(Some(Written {
            session: of.session,
            preview,
            send: comments::send_id(preview, of.changes),
            text: comments::message(&of.title, &revisions, &comments),
            comments,
            images,
        }))
    }

    fn comments_sent(&self, written: &Written) -> Result<(), CommentError> {
        lock(&self.state).mark_comments_sent(written.preview, &written.send, &written.comments, session::now_ms())?;
        let _ = self.list_changed.send(());
        Ok(())
    }

    /// Gives the session the message, as the user's from anywhere but its prompt box. A chat's stopped session resumes.
    async fn deliver_comments(self: &Arc<Self>, written: &Written) -> Result<(), String> {
        let handle: SessionHandle = match self.records.get(written.session).map(|record| record.owner) {
            Some(Owner::Chat { chat }) => self
                .chat_session_ready(chat, session::StartedBy::User, SendMode::Prompt)
                .await
                .map_err(|e| e.to_string())?
                .map(|(_, handle)| handle)
                .ok_or("this chat has no session yet: send it a message first")?,
            Some(Owner::Standalone) => self
                .session(written.session)
                .ok_or("the session isn't running: resume it first")?,
            None => return Err("the session is gone".into()),
        };
        let (reply, sent) = oneshot::channel();
        let command = ViewCommand::Send {
            message: written.send.clone(),
            text: written.text.clone(),
            images: written.images.clone(),
            mode: SendMode::Prompt,
            from: SentBy::Comments,
        };
        let ended = || "the session ended".to_string();
        handle
            .tx
            .send(SessionCmd::View {
                watcher: 0,
                command,
                reply,
            })
            .map_err(|_| ended())?;
        sent.await.map_err(|_| ended())?.map(drop)
    }

    /// Runs `work`, which reads and writes files and the state database, off the runtime.
    async fn off_runtime<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&Daemon) -> Result<T, CommentError> + Send + 'static,
    ) -> Result<T, CommentError> {
        let daemon = self.clone();
        tokio::task::spawn_blocking(move || work(&daemon))
            .await
            .map_err(std::io::Error::other)?
    }
}
