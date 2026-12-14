//! Chat operations, one function each, for every caller: the apps' view protocol (`apps/chats.rs`) and a chat
//! session's channel (`agent/chats.rs`). A chat runs through the creation route like any session, owned by the chat
//! (`Caller::Chat`); the daemon follows its pi's files into the chain, rotates it between runs, and archives what it
//! leaves. See "Chats" in docs/design.md.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::Serialize;
use serde_json::{Value, json};

use super::{Caller, Created, Daemon, RouteError, route::CreateRequest};
use crate::{
    chat::{
        ChainChange, Chat, ChatError, ChatId, ChatScope, Settings,
        archive::{self, Turn},
        memory::{self, Memory, MemoryView},
        rotation::{self, Decision, Moment},
    },
    session::{
        self, Lifecycle, NewCheckout, Owner, SessionCmd, SessionEntry, SessionKey, SessionStatus, ViewCommand, lock,
    },
};

/// A chat as `chat.open` shows it: its scope, its session's entry once it has one, its settings, and its memory's size.
#[derive(Debug, Clone, Serialize)]
pub struct ChatView {
    pub chat: ChatId,
    pub scope: ChatScope,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionEntry>,
    pub settings: Settings,
    pub memory: MemorySize,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemorySize {
    pub size: u32,
    pub budget: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// What a chat session's extension asks first: its chat, scope, settings, and the session before its current one.
#[derive(Debug, Clone, Serialize)]
pub struct ChatState {
    pub chat: ChatId,
    pub scope: ChatScope,
    pub settings: Settings,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<Previous>,
}

/// The session before the current one: its pi file and when it ended.
#[derive(Debug, Clone, Serialize)]
pub struct Previous {
    pub file: PathBuf,
    pub ended_at: u64,
}

/// One page of a chat's earlier sessions, newest first: each with its dated boundary and its items.
#[derive(Debug, Clone, Serialize)]
pub struct HistoryPage {
    pub sessions: Vec<HistorySession>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct HistorySession {
    pub file: PathBuf,
    pub started_at: u64,
    pub ended_at: u64,
    /// The session view's items, as `conversation.history` carries them.
    pub items: Value,
}

/// Why a chat request is refused: the chat's own refusal, or the route's.
#[derive(Debug, Clone, Serialize, thiserror::Error)]
#[serde(untagged)]
pub enum ChatRequestError {
    #[error(transparent)]
    Chat(#[from] ChatError),
    #[error(transparent)]
    Route(#[from] RouteError),
}

type Result<T> = std::result::Result<T, ChatRequestError>;

impl From<crate::state::StateError> for ChatRequestError {
    fn from(e: crate::state::StateError) -> Self {
        ChatRequestError::Chat(ChatError::Failed { message: e.to_string() })
    }
}

/// The folder the app's chat runs in: Piton's own, outside the state folder the sandbox closes (`$XDG_DATA_HOME/piton/chat`,
/// else `~/.local/share/piton/chat`). A Git checkout of its own, as every session's workspace is.
pub fn app_chat_folder(home: &Path, env: &crate::launch::Env) -> PathBuf {
    let data = env
        .get("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"));
    data.join("piton/chat")
}

/// How long the rotation before a prompt waits for pi to name its new file.
const ROTATION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

impl Daemon {
    /// Opens the chat of `scope`: checks its project (the apps' roots; a parent's item against the project's
    /// relations), finds or saves the chat. No pi starts.
    pub fn open_chat(&self, scope: ChatScope, caller: Caller) -> Result<ChatView> {
        let scope = match scope {
            ChatScope::App => ChatScope::App,
            ChatScope::Project { source } => ChatScope::Project {
                source: self.chat_source(&source, caller)?,
            },
            ChatScope::Parent { source, item } => {
                let source = self.chat_source(&source, caller)?;
                if !self.parents(&source).iter().any(|parent| parent.item == item.id) {
                    return Err(ChatError::NotAParent {
                        reference: item.reference.clone().unwrap_or_else(|| item.title.clone()),
                    }
                    .into());
                }
                ChatScope::Parent { source, item }
            }
        };
        let chat = lock(&self.state).chat_for(&scope, session::now_ms())?;
        self.chat_view(&chat)
    }

    /// A project's source checkout, as a chat names it: the checkout the path is in, held to the roots for the apps.
    fn chat_source(&self, path: &Path, caller: Caller) -> Result<PathBuf> {
        let (source, _) = self.project_of(path, caller)?;
        Ok(source)
    }

    fn chat(&self, id: ChatId) -> Result<Chat> {
        lock(&self.state)
            .chat(id)?
            .ok_or(ChatRequestError::Chat(ChatError::Unknown { chat: id }))
    }

    fn chat_view(&self, chat: &Chat) -> Result<ChatView> {
        let settings = self.chat_settings(&chat.scope);
        let memory = self.load_memory(chat.id)?.view(settings.memory());
        Ok(ChatView {
            chat: chat.id,
            scope: chat.scope.clone(),
            session: chat.session.and_then(|key| self.session_entry(key)),
            settings,
            memory: MemorySize {
                size: memory.size,
                budget: memory.budget,
                warning: memory.warning,
            },
        })
    }

    /// The chat's settings from its scope's configuration: the global file for the app's chat, the project's chain
    /// for the others. A configuration that can't be read leaves the defaults.
    pub(super) fn chat_settings(&self, scope: &ChatScope) -> Settings {
        let paths = self.config().paths.clone();
        let resolved = match scope.source() {
            None => crate::config::resolve_global_project(&paths),
            Some(source) => crate::launch::resolve_workspace(source)
                .map_err(|e| e.to_string())
                .and_then(|workspace| {
                    let trust = self.trust_state(&workspace).map_err(|e| e.to_string())?;
                    crate::config::resolve(
                        &workspace,
                        &paths,
                        crate::launch::SessionRuntime::Sandbox,
                        &trust.filter(),
                    )
                    .map_err(|e| e.to_string())
                })
                .map_err(|message| crate::config::ConfigError::invalid(source, message)),
        };
        let table = resolved.ok().and_then(|r| r.chats.ok()).unwrap_or_default();
        scope.settings(&table)
    }

    /// Sends a message to the chat: its session is created on the first one (through the creation route, where the
    /// chat runs), resumed when it stopped, and rotated first when the gap since its last message passed the idle gap.
    pub async fn chat_send(
        self: &Arc<Self>,
        id: ChatId,
        message_id: String,
        text: String,
        draft: Option<session::DraftKey>,
    ) -> Result<Value> {
        let chat = self.chat(id)?;
        let record = chat.session.and_then(|key| self.records.get(key));
        let key = match record {
            // A session it can run: live, or stopped, which resumes.
            Some(record) if record.workspace().is_some() => {
                match record.placement.lifecycle() {
                    Some(Lifecycle::Stopped { .. }) => {
                        self.resume_session(record.key, Caller::Chat { chat: id }).await?
                    }
                    Some(Lifecycle::Live { .. } | Lifecycle::Creating { .. } | Lifecycle::Failed { .. }) | None => {}
                }
                record.key
            }
            // None yet, or its worker was deleted: a new one.
            Some(_) | None => {
                return self.start_chat_session(&chat, text).await;
            }
        };
        let handle = self.await_live(key).await.map_err(|e| RouteError::WrongState {
            state: "chat",
            message: e.to_string(),
        })?;
        if matches!(handle.snapshot().status, SessionStatus::Idle) {
            let settings = self.chat_settings(&chat.scope);
            let decision = rotation::decide(
                &settings,
                chat.current(),
                Moment::BeforePrompt { now: session::now_ms() },
            )?;
            match decision {
                Decision::Rotate => self.rotate(&chat, &handle).await?,
                Decision::Keep => {}
            }
        }
        let images = match draft.as_ref().map(|key| self.images_for_pi(key)).transpose() {
            Ok(images) => images.unwrap_or_default(),
            Err(e) => return Err(e.into()),
        };
        let (reply, rx) = tokio::sync::oneshot::channel();
        let command = SessionCmd::View {
            watcher: 0,
            command: ViewCommand::Send {
                message: message_id,
                text,
                images,
                mode: session::SendMode::Prompt,
            },
            reply,
        };
        handle
            .tx
            .send(command)
            .map_err(|_| self.chat_failed("the chat's session ended"))?;
        let sent = rx
            .await
            .map_err(|_| self.chat_failed("the chat's session ended"))?
            .map_err(|message| ChatError::Failed { message })?;
        self.message_sent(key);
        Ok(json!({"session": key, "sent": sent}))
    }

    fn chat_failed(&self, message: &str) -> ChatRequestError {
        ChatRequestError::Chat(ChatError::Failed {
            message: message.to_string(),
        })
    }

    /// A chat's first session (or a new one after its worker was deleted), created through the route with the first
    /// message as its prompt, where the chat runs.
    async fn start_chat_session(self: &Arc<Self>, chat: &Chat, text: String) -> Result<Value> {
        let (project, checkout, runtime, item) = self.chat_placement(&chat.scope).await?;
        let target = super::drafts::TargetRequest::NewSession {
            project,
            checkout: Some(checkout),
            runtime: Some(runtime),
            item,
            choice: None,
        };
        let title = Some(match &chat.scope {
            ChatScope::App => "Piton".to_string(),
            ChatScope::Project { source } => format!(
                "{} chat",
                source
                    .file_name()
                    .map_or_else(|| source.display().to_string(), |n| n.to_string_lossy().into_owned())
            ),
            ChatScope::Parent { item, .. } => item.title.clone(),
        });
        let created = self
            .create_session(
                CreateRequest::Direct {
                    target: Box::new(target),
                    text,
                    title,
                },
                Caller::Chat { chat: chat.id },
            )
            .await?;
        match created {
            Created::Session(entry) => {
                // Only the session: its pi's reports may have changed the chain already (`chat_identity`), and the old
                // chain stays, so a new session after a deleted worker continues the conversation.
                lock(&self.state).set_chat_session(chat.id, entry.key)?;
                crate::log!("chat {}: session {} created", chat.id, entry.key);
                Ok(json!({"session": entry.key}))
            }
            Created::TrustNeeded(needed) => Ok(json!({"trust_needed": needed})),
        }
    }

    /// Where a chat's session runs: the project, the checkout, the runtime, and the item a new worker is named from.
    async fn chat_placement(
        self: &Arc<Self>,
        scope: &ChatScope,
    ) -> Result<(
        PathBuf,
        NewCheckout,
        crate::launch::SessionRuntime,
        Option<crate::relations::TrackerItem>,
    )> {
        use crate::launch::SessionRuntime;
        match scope {
            ChatScope::App => {
                let folder = app_chat_folder(&self.config().paths.home, &self.base_env);
                let ready = {
                    let folder = folder.clone();
                    tokio::task::spawn_blocking(move || ensure_app_folder(&folder)).await
                };
                ready
                    .map_err(|e| self.chat_failed(&e.to_string()))?
                    .map_err(|message| ChatError::Failed { message })?;
                Ok((folder, NewCheckout::Source, SessionRuntime::Sandbox, None))
            }
            ChatScope::Project { source } => Ok((source.clone(), NewCheckout::Source, SessionRuntime::Sandbox, None)),
            ChatScope::Parent { source, item } => {
                let runtime = self.session_defaults(source).map(|d| d.runtime)?;
                let id = item.id.to_string();
                let existing = {
                    let source = source.clone();
                    let daemon = self.clone();
                    tokio::task::spawn_blocking(move || daemon.source_workers(&source)).await
                };
                let existing = existing
                    .map_err(|e| self.chat_failed(&e.to_string()))?
                    .map_err(|e| ChatError::Failed { message: e.to_string() })?
                    .into_iter()
                    .find(|worker| worker.item_id.as_deref() == Some(id.as_str()));
                let checkout = match existing.and_then(|w| w.path.file_name().map(|n| n.to_string_lossy().into_owned()))
                {
                    Some(name) => NewCheckout::Worker { name },
                    None => NewCheckout::NewWorker,
                };
                Ok((source.clone(), checkout, runtime, Some(item.clone())))
            }
        }
    }

    /// Stops the chat's session; it resumes on the next message.
    pub async fn chat_stop(&self, id: ChatId) -> Result<Value> {
        let chat = self.chat(id)?;
        let forced = match chat.session.and_then(|key| self.session(key)) {
            Some(handle) => handle
                .stop(session::StopReason::Requested)
                .await
                .is_some_and(|o| o.forced),
            None => false,
        };
        Ok(json!({"forced": forced}))
    }

    /// The user's Clear Context: the chat's session starts a new conversation now. Refused for a parent's chat and while
    /// a run is going.
    pub async fn chat_clear(self: &Arc<Self>, id: ChatId) -> Result<Value> {
        let chat = self.chat(id)?;
        let settings = self.chat_settings(&chat.scope);
        let decision = rotation::decide(&settings, chat.current(), Moment::Clear)?;
        let handle = match chat.session.and_then(|key| self.session(key)) {
            Some(handle) => handle,
            // Nothing runs: the next message starts a new session on its own only when there's none; a stopped one
            // resumes, so it's resumed here to clear it.
            None => match chat.session.and_then(|key| self.records.get(key)) {
                Some(record) if record.workspace().is_some() && decision == Decision::Rotate => {
                    self.resume_session(record.key, Caller::Chat { chat: id }).await?;
                    self.await_live(record.key).await.map_err(|e| RouteError::WrongState {
                        state: "chat",
                        message: e.to_string(),
                    })?
                }
                Some(_) | None => return Ok(json!({"cleared": false})),
            },
        };
        match decision {
            Decision::Rotate => {
                if !matches!(handle.snapshot().status, SessionStatus::Idle) {
                    return Err(ChatError::Busy.into());
                }
                self.rotate(&chat, &handle).await?;
                Ok(json!({"cleared": true}))
            }
            Decision::Keep => Ok(json!({"cleared": false})),
        }
    }

    /// Starts a new conversation in the chat's pi and waits until the record follows its file.
    async fn rotate(&self, chat: &Chat, handle: &session::SessionHandle) -> Result<()> {
        let (reply, rx) = tokio::sync::oneshot::channel();
        handle
            .tx
            .send(SessionCmd::View {
                watcher: 0,
                command: ViewCommand::NewConversation,
                reply,
            })
            .map_err(|_| self.chat_failed("the chat's session ended"))?;
        rx.await
            .map_err(|_| self.chat_failed("the chat's session ended"))?
            .map_err(|message| match message.as_str() {
                session::BUSY => ChatError::Busy,
                _ => ChatError::Failed { message },
            })?;
        let before = chat.current().map(|link| link.file.clone());
        let mut changed = self.list_changed.subscribe();
        let deadline = tokio::time::Instant::now() + ROTATION_TIMEOUT;
        loop {
            let now = self.chat(chat.id)?;
            if now.current().map(|link| &link.file) != before.as_ref() {
                crate::log!("chat {}: rotated", chat.id);
                return Ok(());
            }
            if tokio::time::timeout_at(deadline, changed.recv()).await.is_err() {
                return Err(self.chat_failed("pi didn't start the new conversation in time"));
            }
        }
    }

    /// A chat's session settled with nothing queued: it rotates when its context passed the budget.
    pub(super) fn chat_session_settled(self: &Arc<Self>, key: SessionKey, settled: session::Settled) {
        let Some(Owner::Chat { chat }) = self.records.get(key).map(|r| r.owner) else {
            return;
        };
        let daemon = self.clone();
        tokio::spawn(async move {
            let Ok(current) = daemon.chat(chat) else { return };
            let settings = daemon.chat_settings(&current.scope);
            let moment = Moment::Settled {
                context_tokens: settled.context_tokens,
            };
            match rotation::decide(&settings, current.current(), moment) {
                Ok(Decision::Rotate) => {
                    if let Some(handle) = daemon.session(key)
                        && let Err(e) = daemon.rotate(&current, &handle).await
                    {
                        crate::log!("chat {chat}: can't rotate past its budget: {e}");
                    }
                }
                Ok(Decision::Keep) | Err(_) => {}
            }
        });
    }

    /// A chat's session reported pi's identity: its file joins the chain, and its newest message dates the current
    /// link. A closed link is archived off the loop.
    pub(super) fn chat_identity(self: &Arc<Self>, key: SessionKey, identity: &session::Identity) {
        let Some(Owner::Chat { chat: id }) = self.records.get(key).map(|r| r.owner) else {
            return;
        };
        let state = lock(&self.state);
        let Ok(Some(mut chat)) = state.chat(id) else { return };
        let now = session::now_ms();
        // The chat's new session (its first, or one after its worker was deleted) reports before its creation returns:
        // the record's owner says whose it is.
        let mut changed = chat.session != Some(key);
        chat.session = Some(key);
        let mut closed = None;
        if let Some(file) = &identity.file {
            match chat.file_changed(file, now) {
                ChainChange::Same => {}
                ChainChange::Started => changed = true,
                ChainChange::Rotated { closed: link } => {
                    changed = true;
                    closed = Some(link.file);
                }
            }
        }
        if let Some(at) = identity.message_at {
            changed |= chat.message_at(at);
        }
        if changed && let Err(e) = state.put_chat(&chat) {
            crate::log!("chat {id}: can't save its chain: {e}");
        }
        drop(state);
        if let Some(file) = closed {
            self.spawn_archive(id, chat.scope.clone(), file);
        }
    }

    /// Indexes a finished file's turns, off the loop. A parent's chat keeps one session and no archive.
    fn spawn_archive(self: &Arc<Self>, chat: ChatId, scope: ChatScope, file: PathBuf) {
        match scope {
            ChatScope::Parent { .. } => return,
            ChatScope::App | ChatScope::Project { .. } => {}
        }
        let daemon = self.clone();
        tokio::task::spawn_blocking(move || daemon.archive(chat, &file));
    }

    fn archive(&self, chat: ChatId, file: &Path) {
        match archive::turns_of(file) {
            Ok(turns) => match lock(&self.state).archive_turns(chat, file, &turns) {
                Ok(()) => crate::log!("chat {chat}: archived {} turns of {}", turns.len(), file.display()),
                Err(e) => crate::log!("chat {chat}: can't archive {}: {e}", file.display()),
            },
            Err(e) => crate::log!("chat {chat}: can't read {} to archive it: {e}", file.display()),
        }
    }

    /// At start: every closed link a rotation left unindexed (the daemon stopped first, or the index failed).
    pub(super) fn archive_missed(self: &Arc<Self>) {
        let chats = match lock(&self.state).chats() {
            Ok(chats) => chats,
            Err(e) => {
                crate::log!("chats: can't read them to archive: {e}");
                return;
            }
        };
        for chat in chats {
            for link in chat.chain.iter().filter(|l| l.ended_at.is_some() && !l.indexed) {
                self.spawn_archive(chat.id, chat.scope.clone(), link.file.clone());
            }
        }
    }

    /// Every pi file of every chat: never in a project's History.
    pub(super) fn chat_files(&self) -> std::collections::HashSet<PathBuf> {
        lock(&self.state).chat_files().unwrap_or_else(|e| {
            crate::log!("chats: can't read their files: {e}");
            Default::default()
        })
    }

    /// Refuses a pi file of a chat's conversation: it's reached only through its chat.
    pub(super) fn refuse_chat_file(&self, file: &Path) -> std::result::Result<(), RouteError> {
        match lock(&self.state).chat_with_file(file) {
            Ok(Some(chat)) => Err(RouteError::ChatFile { chat }),
            Ok(None) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// A page of the chat's earlier sessions, newest first, older than `before` (a file's `ended_at`) when given. The
    /// current session's own conversation pages through `conversation.history`.
    pub async fn chat_history(&self, id: ChatId, before: Option<u64>, limit: usize) -> Result<HistoryPage> {
        let chat = self.chat(id)?;
        let mut earlier: Vec<_> = chat
            .chain
            .iter()
            .filter_map(|link| link.ended_at.map(|ended| (link.clone(), ended)))
            .filter(|(link, ended)| link.last_message_at.is_some() && before.is_none_or(|b| *ended < b))
            .collect();
        earlier.reverse();
        let has_more = earlier.len() > limit;
        let page: Vec<_> = earlier.into_iter().take(limit).collect();
        let key = chat.session.unwrap_or_default();
        let sessions = tokio::task::spawn_blocking(move || {
            page.into_iter()
                .map(|(link, ended_at)| HistorySession {
                    items: session::file_items(key, &link.file),
                    file: link.file,
                    started_at: link.started_at,
                    ended_at,
                })
                .collect()
        })
        .await
        .map_err(|e| self.chat_failed(&e.to_string()))?;
        Ok(HistoryPage { sessions, has_more })
    }

    fn memory_path(&self, chat: ChatId) -> PathBuf {
        self.config()
            .state_dir()
            .join("chats")
            .join(chat.to_string())
            .join("memory.md")
    }

    fn load_memory(&self, chat: ChatId) -> Result<Memory> {
        let path = self.memory_path(chat);
        Memory::load(&path).map_err(|e| self.chat_failed(&format!("can't read {}: {e}", path.display())))
    }

    /// The chat's memory, with its size against the budget.
    pub fn chat_memory(&self, id: ChatId) -> Result<MemoryView> {
        let chat = self.chat(id)?;
        let settings = self.chat_settings(&chat.scope);
        Ok(self.load_memory(id)?.view(settings.memory()))
    }

    /// Changes one entry of the chat's memory, as `writer`.
    pub fn chat_memory_change(&self, id: ChatId, change: memory::Change, writer: memory::Writer) -> Result<MemoryView> {
        let chat = self.chat(id)?;
        let settings = self.chat_settings(&chat.scope);
        // One change at a time per daemon: the file is read, changed, and written under the state's lock.
        let _held = lock(&self.state);
        let memory = self.load_memory(id)?;
        let next = memory
            .apply(change, &writer, settings.memory(), session::now_ms())
            .map_err(ChatError::from)?;
        let path = self.memory_path(id);
        next.save(&path)
            .map_err(|e| self.chat_failed(&format!("can't write {}: {e}", path.display())))?;
        Ok(next.view(settings.memory()))
    }

    /// The chat a session belongs to, for its channel's requests.
    pub fn chat_of_session(&self, key: SessionKey) -> std::result::Result<Chat, ChatError> {
        let Some(Owner::Chat { chat }) = self.records.get(key).map(|r| r.owner) else {
            return Err(ChatError::NotAChat);
        };
        lock(&self.state)
            .chat(chat)
            .map_err(|e| ChatError::Failed { message: e.to_string() })?
            .ok_or(ChatError::Unknown { chat })
    }

    /// Whose session `key` is, for its launch's facts: a chat's carries the chat and its scope. A chat the state can't
    /// read leaves the session without the chat's extension, as a failed `chat_state` would.
    pub(super) fn fact_owner(&self, key: SessionKey) -> crate::agent::facts::FactOwner {
        use crate::agent::facts::FactOwner;
        match self.records.get(key).map(|r| r.owner) {
            Some(Owner::Chat { .. }) => match self.chat_of_session(key) {
                Ok(chat) => FactOwner::Chat {
                    chat: chat.id,
                    scope: chat.scope,
                },
                Err(e) => {
                    crate::log!("session {key}: can't read its chat for the facts: {e}");
                    FactOwner::Standalone
                }
            },
            Some(Owner::Standalone) | None => FactOwner::Standalone,
        }
    }

    /// What a chat session's extension asks first.
    pub fn chat_state(&self, key: SessionKey) -> std::result::Result<ChatState, ChatError> {
        let chat = self.chat_of_session(key)?;
        let settings = self.chat_settings(&chat.scope);
        let previous = chat.previous().map(|link| Previous {
            file: link.file.clone(),
            ended_at: link.ended_at.unwrap_or_default(),
        });
        Ok(ChatState {
            chat: chat.id,
            scope: chat.scope,
            settings,
            previous,
        })
    }

    /// The chat's archive searched for `query` (rotating chats with history search on).
    pub fn chat_history_search(
        &self,
        key: SessionKey,
        query: &str,
        after: Option<u64>,
        before: Option<u64>,
    ) -> std::result::Result<Vec<crate::state::Hit>, ChatError> {
        let chat = self.chat_of_session(key)?;
        let (hits, max_chars) = match self.chat_settings(&chat.scope) {
            Settings::Rotating(settings) => match settings.history_search {
                crate::chat::HistorySearch::On { hits, max_chars } => (hits, max_chars),
                crate::chat::HistorySearch::Off => return Err(ChatError::SearchOff),
            },
            Settings::Parent(_) => return Err(ChatError::SearchOff),
        };
        lock(&self.state)
            .search_archive(chat.id, query, after, before, hits, max_chars)
            .map_err(|e| ChatError::Failed { message: e.to_string() })
    }

    /// The turns around `turn` of one of the chat's earlier files, each side capped.
    pub fn chat_history_read(
        &self,
        key: SessionKey,
        file: &Path,
        turn: u32,
        around: u32,
    ) -> std::result::Result<Vec<Turn>, ChatError> {
        let chat = self.chat_of_session(key)?;
        let max_chars = match self.chat_settings(&chat.scope) {
            Settings::Rotating(settings) => match settings.history_search {
                crate::chat::HistorySearch::On { max_chars, .. } => max_chars,
                crate::chat::HistorySearch::Off => return Err(ChatError::SearchOff),
            },
            Settings::Parent(_) => return Err(ChatError::SearchOff),
        };
        let earlier = chat
            .chain
            .iter()
            .any(|link| link.file == file && link.ended_at.is_some());
        if !earlier {
            return Err(ChatError::NotInChain {
                file: file.to_path_buf(),
            });
        }
        let turns = archive::turns_of(file).map_err(|e| ChatError::Failed {
            message: format!("can't read {}: {e}", file.display()),
        })?;
        // A read shows more of each turn than a search hit: five hits' worth.
        let cap = (max_chars as usize).saturating_mul(5);
        Ok(archive::window(&turns, turn, around)
            .iter()
            .map(|t| t.capped(cap))
            .collect())
    }

    /// Where an agent's memory write cites: the session's current file and the turn it's in.
    pub fn chat_memory_source(&self, key: SessionKey) -> memory::Source {
        let file = self
            .session(key)
            .and_then(|h| h.snapshot().file)
            .map(PathBuf::from)
            .or_else(|| self.records.get(key).and_then(|r| r.placement.file().cloned()));
        let name = file
            .as_ref()
            .and_then(|f| f.file_name())
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let turn = file
            .as_deref()
            .and_then(|f| archive::turns_of(f).ok())
            .map_or(0, |turns| turns.len().saturating_sub(1) as u32);
        memory::Source::Session { file: name, turn }
    }
}

/// Makes the app chat's folder a checkout of its own, once: sessions run in checkouts. The folder is Piton's, not an
/// agent's checkout, so the daemon runs Git there itself.
fn ensure_app_folder(folder: &Path) -> std::result::Result<(), String> {
    std::fs::create_dir_all(folder).map_err(|e| format!("can't create {}: {e}", folder.display()))?;
    if folder.join(".git").exists() {
        return Ok(());
    }
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(["-c", "core.hooksPath=/dev/null", "init", "-q"])
        .output()
        .map_err(|e| format!("can't run git: {e}"))?;
    match out.status.success() {
        true => Ok(()),
        false => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_chat_runs_in_piton_s_data_folder() {
        let home = Path::new("/h");
        let env = |vars: &[(&str, &str)]| -> crate::launch::Env {
            vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
        };
        assert_eq!(
            app_chat_folder(home, &env(&[])),
            PathBuf::from("/h/.local/share/piton/chat")
        );
        assert_eq!(
            app_chat_folder(home, &env(&[("XDG_DATA_HOME", "/d")])),
            PathBuf::from("/d/piton/chat")
        );
        assert_eq!(
            app_chat_folder(home, &env(&[("XDG_DATA_HOME", "relative")])),
            PathBuf::from("/h/.local/share/piton/chat")
        );
    }

    #[test]
    fn the_app_folder_becomes_a_checkout_once() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("piton/chat");
        ensure_app_folder(&folder).unwrap();
        assert!(folder.join(".git").exists());
        ensure_app_folder(&folder).unwrap();
    }
}
