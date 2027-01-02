//! Chat operations, one function each, for every caller: the apps' view protocol (`apps/chats.rs`) and a chat
//! session's channel (`agent/chats.rs`). A chat runs through the creation route like any session, owned by the chat
//! (`Caller::Chat`); the daemon follows its pi's files into the chain, rotates it between runs, and archives what it
//! leaves. See "Chats" in docs/design.md. The apps' list of chats is [`list`]; an Epic's or parent Task's work starting in
//! its chat is [`parents`].

mod history;
mod list;
mod parents;
mod shown_defaults;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub(in crate::daemon) use history::EarlierMessages;
pub use list::ChatEntry;
pub(in crate::daemon) use list::{Favorites, chat_name};
pub(in crate::daemon) use parents::{ItemStart, ParentItem, ParentRecorded};
use serde::Serialize;
use serde_json::{Value, json};
pub(in crate::daemon) use shown_defaults::ShownDefaults;

use super::{
    Caller, Daemon, RouteError, SentDraft,
    route::{CreateRequest, OwnSession},
};
use crate::{
    chat::{
        ChainChange, Chat, ChatError, ChatId, ChatSubject, Place, Rotation, Settings,
        archive::{self, Turn},
        memory::{self, Memory, MemoryView},
        models::{ChatModels, ChatModelsView},
        rotation::{self, Decision, Moment},
    },
    pi::models::{MainModel, ModelChoice},
    project::{
        identity::ProjectId,
        place::{CheckoutPlace, PlaceRefusal},
    },
    relations::ParentKind,
    session::{
        self, Lifecycle, NewCheckout, Owner, SessionCmd, SessionEntry, SessionKey, SessionStatus, ViewCommand,
        gates::{GateChanges, Gates},
        lock,
        message_text::MessageText,
    },
};

/// A chat as `chat.open` shows it: its subject, its session's entry once it has one, its settings, and its memory's size.
#[derive(Debug, Clone, Serialize)]
pub struct ChatView {
    pub chat: ChatId,
    pub subject: ChatSubject,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionEntry>,
    pub settings: Settings,
    pub memory: MemorySize,
    /// A parent's chat's gates: which wait for the user in the parent's own work (the ones the user chose, else what a
    /// parent takes from the configured defaults). None for the Assistant's and a project's chat.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gates: Option<Gates>,
    /// The models its sessions run with: its own or the configured default, and what that default is now.
    pub models: ChatModelsView,
}

/// What became of a message to a chat.
pub(in crate::daemon) enum ChatSent {
    /// It's the first prompt of a session created for it: what the route answered.
    Started(Value),
    /// The chat's session has it, and answered `sent`.
    Running { session: SessionKey, sent: Value },
}

/// What a chat's session takes when it starts a new conversation or resumes. A conversation going on never changes.
pub(in crate::daemon) enum NextModels {
    /// The configured default, as it is now: what it leaves unset is as a new session starts.
    Default(ModelChoice),
    /// The chat's own: what it leaves unset stays as the session ran.
    Own(ModelChoice),
    /// The chat follows a default its configuration can't say now: the session keeps what it ran with.
    Kept,
}

/// A parent's chat's gates: its own, else what a parent takes from the configured `default`. The other chats have none.
pub(in crate::daemon) fn gates_over(chat: &Chat, default: impl FnOnce() -> Gates) -> Option<Gates> {
    match chat.subject {
        ChatSubject::Parent { .. } => Some(chat.gates.unwrap_or_else(|| default().for_parent())),
        ChatSubject::App | ChatSubject::Project { .. } | ChatSubject::Scope { .. } => None,
    }
}

/// Why a chat's configuration can't be had.
#[derive(Debug, thiserror::Error)]
enum NoConfig {
    /// Its project's repository isn't where it was: what's there now has no say about the chat.
    #[error(transparent)]
    NotThere(PlaceRefusal),
    #[error(transparent)]
    Unreadable(#[from] crate::config::ConfigError),
    /// The rest of it can be read.
    #[error("{message}")]
    Sessions { message: String },
}

/// `[sessions.defaults] gates`, which a part that can't be used doesn't say.
fn configured_gates(config: &crate::config::Resolved) -> std::result::Result<Gates, NoConfig> {
    match &config.sessions {
        Ok(sessions) => Ok(sessions.defaults.gates.resolve()),
        Err(e) => Err(NoConfig::Sessions { message: e.to_string() }),
    }
}

fn configured_models(config: &crate::config::Resolved) -> std::result::Result<ModelChoice, String> {
    super::defaults::SessionDefaults::resolve(config)
        .map(|defaults| defaults.choice)
        .map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Serialize)]
pub struct MemorySize {
    pub size: u32,
    pub budget: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// What a chat session's extension asks: its chat, subject, settings, the session before its current one, and the child
/// events it subscribed to beyond the ones always sent.
#[derive(Debug, Clone, Serialize)]
pub struct ChatState {
    pub chat: ChatId,
    pub subject: ChatSubject<PathBuf>,
    pub settings: Settings,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<Previous>,
    pub child_events: Vec<crate::messages::events::Subscribable>,
}

/// The session before the current one: its pi file and when it ended.
#[derive(Debug, Clone, Serialize)]
pub struct Previous {
    pub file: PathBuf,
    pub ended_at: u64,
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

/// How much of each side of a memory entry's source exchange the apps get.
const SOURCE_CHARS: usize = 2_000;

/// How long the rotation before a prompt waits for pi to name its new file.
const ROTATION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

impl Daemon {
    /// Opens the chat about `subject` for the apps: checks that its project's own repository is in its folder (under the apps'
    /// roots) and a parent's item (what starting it would start, `item_start`: the relations' kind, else the tracker's, so an
    /// Epic not recorded yet opens too), finds or saves the chat, with a parent's kind. No pi starts.
    pub async fn open_chat(self: &Arc<Self>, subject: ChatSubject<ProjectId>) -> Result<ChatView> {
        let parent_kind = match &subject {
            ChatSubject::App => None,
            ChatSubject::Scope { .. } => return Err(ChatError::NoScopeChat.into()),
            ChatSubject::Project { project } => {
                self.project_place(*project)?;
                None
            }
            ChatSubject::Parent { project, item } => {
                let place = self.project_place(*project)?;
                let start = self.item_start(&place, item).await;
                // The repository the item was looked up for is still there, so it's still the project's.
                place.confirm().map_err(RouteError::from)?;
                match start? {
                    ItemStart::ParentChat { kind } => Some(kind),
                    ItemStart::Session => {
                        return Err(ChatError::NotAParent {
                            reference: item.reference.clone().unwrap_or_else(|| item.title.clone()),
                        }
                        .into());
                    }
                }
            }
        };
        let daemon = self.clone();
        tokio::task::spawn_blocking(move || {
            let chat = daemon.save_chat(&subject, parent_kind)?;
            daemon.chat_view(&chat)
        })
        .await
        .map_err(|e| self.chat_failed(&e.to_string()))?
    }

    /// The chat about `subject` to use now: saved when it's new, and listed again when it was in History (opening or starting
    /// a parent whose worker was deleted is working on it again, as Restore would). A parent's chat keeps `parent_kind`,
    /// what its item was just found to be, before any list has the chat: it's how the list shows a parent the relations
    /// don't record yet. The list is sent again for each.
    fn save_chat(&self, subject: &ChatSubject<ProjectId>, parent_kind: Option<ParentKind>) -> Result<Chat> {
        let (chat, changed) = {
            let state = lock(&self.state);
            let known = state.chat_about(subject)?.is_some();
            let mut chat = state.chat_for(subject, session::now_ms())?;
            let learned = parent_kind.filter(|kind| chat.parent_kind != Some(*kind));
            if let Some(kind) = learned {
                state.set_chat_parent_kind(chat.id, kind)?;
                chat.parent_kind = Some(kind);
            }
            (chat, !known || learned.is_some())
        };
        let chat = self.in_use(chat)?;
        if changed {
            // A chat the list didn't have, or a parent it couldn't show.
            let _ = self.list_changed.send(());
        }
        Ok(chat)
    }

    /// `chat`, used now: one in History is listed again (and the list sent), so a chat never runs unlisted, whoever
    /// sends to it (an open, a parent's Start, a message an outbox kept).
    pub(super) fn in_use(&self, mut chat: Chat) -> Result<Chat> {
        match chat.place {
            Place::Listed => {}
            Place::InHistory { .. } => {
                chat.place = Place::Listed;
                lock(&self.state).put_chat(&chat)?;
                crate::log!("chat {}: back from History: it's in use again", chat.id);
                let _ = self.list_changed.send(());
            }
        }
        Ok(chat)
    }

    pub(super) fn chat(&self, id: ChatId) -> Result<Chat> {
        lock(&self.state)
            .chat(id)?
            .ok_or(ChatRequestError::Chat(ChatError::Unknown { chat: id }))
    }

    fn chat_view(&self, chat: &Chat) -> Result<ChatView> {
        let gates = self.chat_gates(chat);
        let models = self.chat_models_view(chat);
        let settings = self.chat_settings(&chat.subject);
        let memory = self.load_memory(chat.id)?.view(settings.memory());
        Ok(ChatView {
            chat: chat.id,
            subject: chat.subject.clone(),
            session: chat.session.and_then(|key| self.session_entry(key)),
            settings,
            memory: MemorySize {
                size: memory.size,
                budget: memory.budget,
                warning: memory.warning,
            },
            gates,
            models,
        })
    }

    /// The chat's settings from its subject's configuration. Without one, the defaults.
    pub(super) fn chat_settings(&self, subject: &ChatSubject) -> Settings {
        subject.settings(&self.chats_table(subject).unwrap_or_default())
    }

    /// `[chats]` of the subject's configuration; the defaults when it can't be read. Refused while the project's repository
    /// isn't there: what its settings forbid an agent can't be told then.
    fn chats_table(
        &self,
        subject: &ChatSubject,
    ) -> std::result::Result<crate::config::tables::chats::ChatsTable, ChatError> {
        match self.chat_config(subject) {
            Ok(config) => Ok(config.chats.unwrap_or_default()),
            Err(NoConfig::Unreadable(_) | NoConfig::Sessions { .. }) => Ok(Default::default()),
            Err(NoConfig::NotThere(refusal)) => Err(ChatError::Failed {
                message: refusal.to_string(),
            }),
        }
    }

    /// The gates of a parent's own work: the ones the user chose in its chat, else what a parent takes from the defaults
    /// its project's configuration gives (`Gates::for_parent`). None for the Assistant's and a project's chat: they drive no work of their own, so they have no
    /// gates to choose (their session follows the configured defaults, `chat_session_gates`).
    fn chat_gates(&self, chat: &Chat) -> Option<Gates> {
        gates_over(chat, || self.default_gates(&chat.subject))
    }

    /// The gates a chat's session follows: its chat's, else the configured defaults.
    pub(in crate::daemon) fn chat_session_gates(&self, chat: &Chat) -> Gates {
        self.chat_gates(chat)
            .unwrap_or_else(|| self.default_gates(&chat.subject))
    }

    /// `[sessions.defaults] gates` for the chat's subject. Without its configuration nobody can say which of them wait, so all do.
    fn default_gates(&self, subject: &ChatSubject) -> Gates {
        self.chat_config(subject)
            .and_then(|config| configured_gates(&config))
            .unwrap_or(Gates::ALL_WAIT)
    }

    /// The user's `changes` to a parent's chat's gates, over the ones it has now, whatever the app showed: kept until they
    /// change it again. Its session reads them at its next gate decision. The Assistant's and a project's chat have none:
    /// refused. So is a change over defaults that can't be read: the other gates would be kept as somebody's guess.
    pub fn chat_set_gates(&self, id: ChatId, changes: GateChanges) -> Result<ChatView> {
        let chat = self.chat(id)?;
        let default = match (&chat.subject, chat.gates) {
            (ChatSubject::App | ChatSubject::Project { .. } | ChatSubject::Scope { .. }, _) => {
                return Err(ChatError::NoGates.into());
            }
            (ChatSubject::Parent { .. }, Some(own)) => own,
            // Read before the state is locked: it takes Git.
            (ChatSubject::Parent { .. }, None) => match self
                .chat_config(&chat.subject)
                .and_then(|config| configured_gates(&config))
            {
                Ok(gates) => gates.for_parent(),
                Err(e) => return Err(self.chat_failed(&format!("can't read the gates it follows: {e}"))),
            },
        };
        let gates = lock(&self.state)
            .change_chat_gates(id, changes, default)?
            .ok_or(ChatError::Unknown { chat: id })?;
        crate::log!("chat {id}: gates changed");
        // The list carries each chat's gates.
        let _ = self.list_changed.send(());
        self.chat_view(&Chat {
            gates: Some(gates),
            ..chat
        })
    }

    /// The default a chat about `subject` follows: `[sessions.defaults] models` of its configuration, now.
    fn default_models(&self, subject: &ChatSubject) -> std::result::Result<ModelChoice, String> {
        let config = self.chat_config(subject).map_err(|e| e.to_string())?;
        configured_models(&config)
    }

    /// What the default the live chat session `record` can follow is now, complete, for its model list; `None` for a
    /// session that isn't a chat's, or when nothing can say it.
    pub(in crate::daemon) async fn session_chat_default(
        &self,
        record: &session::Record,
    ) -> Option<crate::pi::models::SessionModel> {
        let Owner::Chat { chat } = record.owner else {
            return None;
        };
        let default = match self.chat(chat) {
            Ok(chat) => self.default_models(&chat.subject),
            Err(e) => Err(e.to_string()),
        };
        let complete = match default {
            Ok(default) => self.complete_default(record, &default).await,
            Err(e) => Err(e),
        };
        match complete {
            Ok(main) => main.session(),
            Err(e) => {
                crate::log!("chat {chat}: can't say what its default model is: {e}");
                None
            }
        }
    }

    /// A chat's models for the apps. A configuration that can't be read shows pi's defaults as the default.
    fn chat_models_view(&self, chat: &Chat) -> ChatModelsView {
        ChatModelsView {
            chosen: chat.models.clone(),
            default: self.default_models(&chat.subject).unwrap_or_default(),
        }
    }

    /// The models a chat's first session runs with: its own, else the configured default. A configuration that can't be
    /// read leaves pi's defaults.
    pub(super) fn chat_models(&self, chat: &Chat) -> ModelChoice {
        let ChatModelsView { chosen, default } = self.chat_models_view(chat);
        chosen.resolve(&default)
    }

    /// The models a chat's session takes at its next conversation or resume.
    fn next_models(&self, chat: &Chat) -> NextModels {
        match &chat.models {
            ChatModels::Own { choice } => NextModels::Own(choice.clone()),
            ChatModels::Default => match self.default_models(&chat.subject) {
                Ok(choice) => NextModels::Default(choice),
                Err(e) => {
                    crate::log!(
                        "chat {}: can't read its default models, keeping its session's: {e}",
                        chat.id
                    );
                    NextModels::Kept
                }
            },
        }
    }

    /// The user's choice of the chat's models: its own, kept until they change it again, or the configured default,
    /// followed as it changes. A live session's pi takes it now (from its next turn); a session that doesn't run takes it
    /// when it resumes. Nothing is kept when pi refuses it.
    ///
    /// `over` is the default the app showed when the user changed a part of it: refused when the chat follows another
    /// default now, or none, since the choice's other parts would be kept as the user's own.
    pub async fn chat_choose(&self, id: ChatId, models: ChatModels, over: Option<ModelChoice>) -> Result<ChatView> {
        let chat = self.chat(id)?;
        if let Some(over) = over {
            let follows = match &chat.models {
                ChatModels::Default => over == self.chat_models_view(&chat).default,
                ChatModels::Own { .. } => false,
            };
            if !follows {
                let _ = self.list_changed.send(());
                return Err(ChatError::DefaultChanged.into());
            }
        }
        match &models {
            ChatModels::Own { choice } => {
                match chat.session.filter(|key| self.takes_choice(*key)) {
                    // Its session's choice is the chat's: `choose_model` applies it and keeps it for the chat.
                    Some(key) => self.choose_model(key, choice.clone()).await?,
                    None => self.keep_chat_models(id, &models)?,
                }
            }
            ChatModels::Default => {
                let default = self
                    .default_models(&chat.subject)
                    .map_err(|message| ChatError::Failed { message })?;
                if let Some(key) = chat.session.filter(|key| self.records.get(*key).is_some()) {
                    self.take_default(key, &default).await?;
                }
                self.keep_chat_models(id, &models)?;
            }
        }
        self.chat_view(&Chat { models, ..chat })
    }

    /// Keeps `models` as chat `id`'s; the list carries them.
    pub(in crate::daemon) fn keep_chat_models(
        &self,
        id: ChatId,
        models: &ChatModels,
    ) -> std::result::Result<(), crate::state::StateError> {
        lock(&self.state).set_chat_models(id, models)?;
        crate::log!("chat {id}: models changed");
        let _ = self.list_changed.send(());
        Ok(())
    }

    /// The models a chat can run with, with its project's profiles: its live session's pi's, else those where it runs
    /// (the app's folder, the project, a parent's worker or, before it has one, the project).
    pub async fn chat_model_list(
        self: &Arc<Self>,
        id: ChatId,
    ) -> std::result::Result<crate::pi::models::ModelList, super::models::ModelsError> {
        let chat = self.lookup_chat(id)?;
        if let Some(key) = chat.session.filter(|key| self.live_handle(*key).is_some()) {
            return self.session_models(key).await;
        }
        self.subject_model_list(&chat.subject).await
    }

    /// Chat `id`, for what its box lists.
    pub(super) fn lookup_chat(&self, id: ChatId) -> std::result::Result<Chat, RouteError> {
        self.chat(id).map_err(|e| RouteError::WrongState {
            state: "chat",
            message: e.to_string(),
        })
    }

    /// Where what a chat about `subject` can use (its models, its commands) is looked up before it runs, and in which runtime.
    pub(super) async fn chat_lookup_workspace(
        self: &Arc<Self>,
        subject: &ChatSubject,
    ) -> std::result::Result<(CheckoutPlace, crate::launch::SessionRuntime), RouteError> {
        let (source, checkout, runtime, _) =
            self.chat_placement(subject).await.map_err(|e| RouteError::WrongState {
                state: "chat",
                message: e.to_string(),
            })?;
        // Without the chat's number: a project that was moved with a link left behind has another one at its new place.
        let place = self.checkout_place(source.source(), None, &checkout)?;
        // The one it was placed in, which is the chat's project's.
        Ok((place.still(source.source_repository()?)?, runtime))
    }

    /// The models for the defaults and the profiles Settings edits, which belong to no project: what the Assistant can
    /// use where it runs, with the global profiles.
    pub async fn default_model_list(
        self: &Arc<Self>,
    ) -> std::result::Result<crate::pi::models::ModelList, super::models::ModelsError> {
        self.subject_model_list(&ChatSubject::App).await
    }

    /// The models a chat about `subject` can use where it runs, with the profiles of the configuration it reads.
    async fn subject_model_list(
        self: &Arc<Self>,
        subject: &ChatSubject,
    ) -> std::result::Result<crate::pi::models::ModelList, super::models::ModelsError> {
        let (workspace, runtime) = self.chat_lookup_workspace(subject).await?;
        let mut list = self.list_models(&workspace, runtime).await?;
        list.profiles = self
            .chat_config(subject)
            .ok()
            .and_then(|config| super::defaults::SessionDefaults::resolve(&config).ok())
            .map(|defaults| defaults.profiles)
            .unwrap_or_default();
        Ok(list)
    }

    /// The configuration a chat reads: the global file for the Assistant, its own project's chain for the others.
    fn chat_config(&self, subject: &ChatSubject) -> std::result::Result<crate::config::Resolved, NoConfig> {
        let paths = self.config().paths.clone();
        let Some(project) = subject.project() else {
            return Ok(crate::config::resolve_global_project(&paths)?);
        };
        let place = self.chat_source(project).map_err(NoConfig::NotThere)?;
        let unreadable = |message: String| crate::config::ConfigError::invalid(&project.path, message);
        let trust = self.place_trust(&place).map_err(|e| unreadable(e.to_string()))?;
        let config = crate::config::resolve(
            &place.workspace(),
            &paths,
            crate::launch::SessionRuntime::Sandbox,
            &trust.filter(),
        )
        .map_err(|e| unreadable(e.to_string()))?;
        Ok(config)
    }

    /// Sends a message to the chat: its session is created on the first one (through the creation route, where the
    /// chat runs), resumed when it stopped, and rotated first when the gap since its last message passed the idle gap
    /// (only before a prompt to an idle session: a steer or follow-up joins the run going on). `mode` is as in
    /// `session.send`.
    pub async fn chat_send(
        self: &Arc<Self>,
        id: ChatId,
        message_id: String,
        text: MessageText,
        mode: session::SendMode,
        draft: Option<session::DraftKey>,
    ) -> Result<Value> {
        let sent = self
            .chat_send_first(
                id,
                message_id,
                text,
                mode,
                draft.map(SentDraft::Box),
                None,
                session::StartedBy::User,
                None,
            )
            .await?;
        Ok(match sent {
            ChatSent::Started(reply) => reply,
            ChatSent::Running { session, sent } => {
                let reply = json!({"session": session, "sent": sent});
                match self.message_sent(session) {
                    Some(answer) => answer.in_reply(reply),
                    None => reply,
                }
            }
        })
    }

    /// [`Daemon::chat_send`], with the models a session this message creates launches with (an agent's start of a
    /// parent; `None` is the project's defaults), who sends it (`by`), and the source it was asked for earlier, if it was. A
    /// chat that has a session keeps its own. The draft in the chat's box stays: a parent's first prompt isn't from there.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn chat_send_first(
        self: &Arc<Self>,
        id: ChatId,
        message_id: String,
        text: MessageText,
        mode: session::SendMode,
        draft: Option<SentDraft>,
        first: Option<crate::pi::models::ModelChoice>,
        by: session::StartedBy,
        asked: Option<&CheckoutPlace>,
    ) -> Result<ChatSent> {
        let Some((key, handle)) = self.chat_session_ready(id, by, mode).await? else {
            let chat = self.in_use(self.chat(id)?)?;
            let started = self.start_chat_session(&chat, text, draft, first, by, asked).await?;
            return Ok(ChatSent::Started(started));
        };
        let images = match draft.as_ref().map(|draft| self.images_for_pi(draft, key)).transpose() {
            Ok(images) => images.unwrap_or_default(),
            Err(e) => return Err(e.into()),
        };
        let (reply, rx) = tokio::sync::oneshot::channel();
        let command = SessionCmd::View {
            watcher: 0,
            command: ViewCommand::Send {
                message: message_id,
                text: text.written(),
                images,
                mode,
                from: by.into(),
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
        Ok(ChatSent::Running { session: key, sent })
    }

    /// The chat's session, ready for a message of `by`'s sent as `mode`: live, resumed when it was stopped (with the
    /// chat's models, `resumed_models`), and rotated when it's time. None when it has none it can run: none yet, or its
    /// worker was deleted.
    pub(in crate::daemon) async fn chat_session_ready(
        self: &Arc<Self>,
        id: ChatId,
        by: session::StartedBy,
        mode: session::SendMode,
    ) -> Result<Option<(SessionKey, session::SessionHandle)>> {
        let chat = self.in_use(self.chat(id)?)?;
        let record = chat.session.and_then(|key| self.records.get(key));
        let Some(record) = record.filter(|record| record.workspace().is_some()) else {
            return Ok(None);
        };
        let key = record.key;
        self.enter_session_worker(key)?;
        match record.placement.lifecycle() {
            Some(Lifecycle::Stopped { .. }) => {
                self.resume_session(
                    key,
                    Caller::Chat {
                        chat: id,
                        started_by: by,
                    },
                )
                .await?
            }
            Some(Lifecycle::Live { .. } | Lifecycle::Creating { .. } | Lifecycle::Failed { .. }) | None => {}
        }
        let handle = self.await_live(key).await.map_err(|e| RouteError::WrongState {
            state: "chat",
            message: e.to_string(),
        })?;
        if matches!(handle.snapshot().status, SessionStatus::Idle) && matches!(mode, session::SendMode::Prompt) {
            self.rotate_before_prompt(&chat, &handle).await?;
        }
        Ok(Some((key, handle)))
    }

    /// Before a prompt starts a run in the chat's idle session (the user's message, or other agents' messages that wake
    /// it): a new session when the gap since the last message passed the idle gap.
    pub(super) async fn rotate_before_prompt(&self, chat: &Chat, handle: &session::SessionHandle) -> Result<()> {
        // Without its project's settings nobody can say when it's time.
        let Ok(table) = self.chats_table(&chat.subject) else {
            return Ok(());
        };
        let decision = rotation::decide(
            &chat.subject.settings(&table),
            chat.current(),
            Moment::BeforePrompt { now: session::now_ms() },
        )?;
        match decision {
            Decision::Rotate(reason) => self.rotate(chat, handle, reason).await,
            Decision::Keep => Ok(()),
        }
    }

    fn chat_failed(&self, message: &str) -> ChatRequestError {
        ChatRequestError::Chat(ChatError::Failed {
            message: message.to_string(),
        })
    }

    /// A chat's first session (or a new one after its worker was deleted), created through the route with the first
    /// message as its prompt, where the chat runs. A new session's draft (an Epic's first prompt, `parents`) is moved
    /// to where the chat runs and created from, so its images go with the prompt; any other message is sent as text.
    /// It runs with `choice` when given (an agent's start of a parent), else the chat's models.
    async fn start_chat_session(
        self: &Arc<Self>,
        chat: &Chat,
        text: MessageText,
        draft: Option<SentDraft>,
        choice: Option<crate::pi::models::ModelChoice>,
        started_by: session::StartedBy,
        asked: Option<&CheckoutPlace>,
    ) -> Result<Value> {
        let (source, checkout, runtime, item) = self.chat_placement(&chat.subject).await?;
        let choice = choice.unwrap_or_else(|| self.chat_models(chat));
        let target = super::drafts::TargetRequest::NewSession {
            project: match chat.subject.project_id() {
                Some(project) => session::DraftProject::Known(self.on_this_host(project)),
                // The Assistant's folder is no project's.
                None => session::DraftProject::at(source.source()),
            },
            checkout: Some(checkout),
            runtime: Some(runtime),
            item,
            choice: Some(Box::new(choice)),
            // A chat's session follows its chat's gates, read live (`facts`): its own are never used.
            gates: None,
        };
        let caller = Caller::Chat {
            chat: chat.id,
            started_by,
        };
        let kept = draft.and_then(|draft| self.drafts.get(draft.key()).map(|kept| (draft, kept)));
        let new_session_draft = match kept {
            Some((draft, kept)) => match (draft, &kept.target) {
                (SentDraft::ParentsFirst(_), session::DraftTarget::NewSession { .. }) => Some(kept),
                (SentDraft::Box(_), session::DraftTarget::NewSession { .. }) => {
                    return Err(RouteError::WrongState {
                        state: "draft",
                        message: "this draft is another prompt box's".into(),
                    }
                    .into());
                }
                (SentDraft::ParentsFirst(_) | SentDraft::Box(_), session::DraftTarget::Session { .. }) => None,
            },
            None => None,
        };
        let request = match new_session_draft {
            // Titled from its item by the route: a parent's chat is named by its item's title too.
            Some(kept) => match self.retarget_draft(&kept.key, target, caller)?.now {
                super::drafts::Now::Draft(moved) => {
                    let moved = moved.into_draft();
                    CreateRequest::Draft {
                        draft: moved.key,
                        expected: Box::new(moved.target),
                    }
                }
                super::drafts::Now::Gone { .. } => return Err(RouteError::NoDraft { key: kept.key }.into()),
            },
            None => CreateRequest::Direct {
                target: Box::new(target),
                text,
                title: Some(list::chat_name(&chat.subject)),
            },
        };
        // The chat's own session is the parent's chat: the route doesn't ask what its item starts. It's created only where the
        // chat's project was just found.
        match self
            .create_own_session(request, caller, Some(asked.unwrap_or(&source)))
            .await?
        {
            OwnSession::Created(entry) => {
                // Only the session: its pi's reports may have changed the chain already (`chat_identity`), and the old
                // chain stays, so a new session after a deleted worker continues the conversation.
                let state = lock(&self.state);
                state.set_chat_session(chat.id, entry.key)?;
                // The user flagged the chat, not the session that ran it, and its conversation goes on with its mockups.
                if let Some(earlier) = chat.session {
                    state.move_flag(earlier, entry.key)?;
                    state.move_previews(earlier, entry.key)?;
                }
                drop(state);
                crate::log!("chat {}: session {} created", chat.id, entry.key);
                // The list carries the chat's session.
                let _ = self.list_changed.send(());
                Ok(json!({"session": entry.key}))
            }
            OwnSession::TrustNeeded(needed) => Ok(json!({"trust_needed": needed})),
        }
    }

    /// Where a chat's session runs: its project's source, the checkout, the runtime, and the item a new worker is named from.
    pub(in crate::daemon) async fn chat_placement(
        self: &Arc<Self>,
        subject: &ChatSubject,
    ) -> Result<(
        CheckoutPlace,
        NewCheckout,
        crate::launch::SessionRuntime,
        Option<crate::relations::TrackerItem>,
    )> {
        use crate::launch::SessionRuntime;
        match subject {
            ChatSubject::Scope { .. } => Err(ChatError::NoScopeChat.into()),
            ChatSubject::App => {
                let folder = self.config().app_chat_folder(&self.base_env);
                let ready = {
                    let folder = folder.clone();
                    tokio::task::spawn_blocking(move || {
                        ensure_app_folder(&folder)?;
                        std::fs::canonicalize(&folder).map_err(|e| format!("{}: {e}", folder.display()))
                    })
                    .await
                };
                let canonical = ready
                    .map_err(|e| self.chat_failed(&e.to_string()))?
                    .map_err(|message| ChatError::Failed { message })?;
                // Before its session is saved there, which would make it a project's.
                lock(&self.state)
                    .use_assistant_folder(&canonical)
                    .map_err(|e| self.chat_failed(&e.to_string()))?;
                let place = self.project_source(&canonical).map_err(RouteError::from)?;
                Ok((place, NewCheckout::Source, SessionRuntime::Sandbox, None))
            }
            ChatSubject::Project { project } => {
                let place = self.chat_source(project).map_err(RouteError::from)?;
                Ok((place, NewCheckout::Source, SessionRuntime::Sandbox, None))
            }
            ChatSubject::Parent { project, item } => {
                let place = self.chat_source(project).map_err(RouteError::from)?;
                let runtime = self.session_defaults(place.source()).map(|d| d.runtime)?;
                let existing = {
                    let (source, id) = (place.source().to_path_buf(), item.id.clone());
                    let daemon = self.clone();
                    tokio::task::spawn_blocking(move || daemon.item_worker(&source, &id)).await
                };
                let existing = existing
                    .map_err(|e| self.chat_failed(&e.to_string()))?
                    .map_err(|e| ChatError::Failed { message: e.to_string() })?;
                let checkout = match existing {
                    Some(name) => NewCheckout::Worker { name },
                    None => NewCheckout::NewWorker,
                };
                Ok((place, checkout, runtime, Some(item.clone())))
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
        let settings = self.chat_settings(&chat.subject);
        let decision = rotation::decide(&settings, chat.current(), Moment::Clear)?;
        let handle = match chat.session.and_then(|key| self.session(key)) {
            Some(handle) => handle,
            // Nothing runs: the next message starts a new session on its own only when there's none; a stopped one
            // resumes, so it's resumed here to clear it.
            None => match chat.session.and_then(|key| self.records.get(key)) {
                Some(record) if record.workspace().is_some() && matches!(decision, Decision::Rotate(_)) => {
                    self.resume_session(
                        record.key,
                        Caller::Chat {
                            chat: id,
                            started_by: session::StartedBy::User,
                        },
                    )
                    .await?;
                    self.await_live(record.key).await.map_err(|e| RouteError::WrongState {
                        state: "chat",
                        message: e.to_string(),
                    })?
                }
                Some(_) | None => return Ok(json!({"cleared": false})),
            },
        };
        match decision {
            Decision::Rotate(reason) => {
                if !matches!(handle.snapshot().status, SessionStatus::Idle) {
                    return Err(ChatError::Busy.into());
                }
                self.rotate(&chat, &handle, reason).await?;
                Ok(json!({"cleared": true}))
            }
            Decision::Keep => Ok(json!({"cleared": false})),
        }
    }

    /// Starts a new conversation in the chat's pi for `reason`, waits until pi has its models and the chain follows its
    /// file, and records why the new link started. A chat that follows the configured default takes it here, as it is
    /// now; one with its own choice stays on its session's model.
    async fn rotate(&self, chat: &Chat, handle: &session::SessionHandle, reason: Rotation) -> Result<()> {
        let (main, reviewers) = match self.next_models(chat) {
            NextModels::Default(default) => (self.default_main(handle.key, &default).await, Some(default.reviewers)),
            NextModels::Own(_) | NextModels::Kept => (MainModel::default(), None),
        };
        // The new conversation's items take the next place's range, before pi switches and the view rebuilds.
        self.number_next_conversation(chat, handle);
        let (reply, rx) = tokio::sync::oneshot::channel();
        handle
            .tx
            .send(SessionCmd::View {
                watcher: 0,
                command: ViewCommand::NewConversation(main),
                reply,
            })
            .map_err(|_| self.chat_failed("the chat's session ended"))?;
        rx.await
            .map_err(|_| self.chat_failed("the chat's session ended"))?
            .map_err(|message| match message.as_str() {
                session::BUSY => ChatError::Busy,
                _ => ChatError::Failed { message },
            })?;
        if let Some(reviewers) = reviewers {
            self.keep_reviewers(handle.key, reviewers)?;
        }
        let before = chat.current().map(|link| link.file.clone());
        let mut changed = self.list_changed.subscribe();
        let deadline = tokio::time::Instant::now() + ROTATION_TIMEOUT;
        loop {
            let mut now = self.chat(chat.id)?;
            if let Some(file) = now.current().map(|link| link.file.clone())
                && Some(&file) != before.as_ref()
            {
                if now.rotated(&file, reason) {
                    lock(&self.state).put_chat(&now)?;
                    let _ = self.list_changed.send(());
                }
                crate::log!("chat {}: rotated ({})", chat.id, reason.as_str());
                return Ok(());
            }
            if tokio::time::timeout_at(deadline, changed.recv()).await.is_err() {
                return Err(self.chat_failed("pi didn't start the new conversation in time"));
            }
        }
    }

    /// The configured default's Main model and level for the chat session `key`'s next conversation, complete. What can't
    /// be found out is left unset, so the session keeps it: a message still goes when a lookup fails.
    async fn default_main(&self, key: SessionKey, default: &ModelChoice) -> MainModel {
        let Some(record) = self.records.get(key) else {
            return MainModel::default();
        };
        match self.resolve_main(&record, default).await {
            Ok(main) => self.complete_or_kept(&record, main).await,
            Err(e) => {
                crate::log!("session {key}: can't find its chat's default model, keeping its own: {e}");
                MainModel::default()
            }
        }
    }

    /// The models the session `key` resumes with: a chat's session takes its chat's, whoever resumes it (a message,
    /// another agent's message, a daemon restart); any other keeps its own (`Record::model`).
    pub(in crate::daemon) fn resumed_models(&self, key: SessionKey) -> NextModels {
        match self.records.get(key).map(|record| record.owner) {
            Some(Owner::Chat { chat }) => match self.chat(chat) {
                Ok(chat) => self.next_models(&chat),
                Err(e) => {
                    crate::log!("session {key}: can't read its chat's models, keeping its own: {e}");
                    NextModels::Kept
                }
            },
            Some(Owner::Standalone) | None => NextModels::Kept,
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
            let Ok(table) = daemon.chats_table(&current.subject) else {
                return;
            };
            let settings = current.subject.settings(&table);
            let moment = Moment::Settled {
                context_tokens: settled.context_tokens,
            };
            match rotation::decide(&settings, current.current(), moment) {
                Ok(Decision::Rotate(reason)) => {
                    if let Some(handle) = daemon.session(key)
                        && let Err(e) = daemon.rotate(&current, &handle, reason).await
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
        if let Some(file) = self.chain_file(&state, &chat, identity.file.as_deref()) {
            match chat.file_changed(&file, now) {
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
        if changed {
            // The list carries the chat's session and its last message.
            let _ = self.list_changed.send(());
            self.tell_earlier(&chat);
        }
        // A new file the daemon didn't ask for (pi's own new conversation, from an extension): the view numbers its
        // next rebuild from the file's place. A daemon rotation set it before asking (`rotate`), so this repeats it.
        if closed.is_some()
            && let Some(handle) = self.session(key)
        {
            let _ = handle.tx.send(SessionCmd::NumberNextFrom {
                base: session::chat_base(chat.current_place()),
            });
        }
        if let Some(file) = closed {
            self.spawn_archive(id, &chat.subject, file);
        }
    }

    /// pi's `file` as `chat`'s chain has it, or is to have it: one it has already may be named another way now, through a link.
    /// None for another chat's, which an extension switched its pi to: a file is in one chain.
    fn chain_file(&self, state: &crate::state::State, chat: &Chat, file: Option<&Path>) -> Option<PathBuf> {
        let file = file?;
        if let Some(link) = chat.chain.iter().find(|link| link.file == file) {
            return Some(link.file.clone());
        }
        if let Some(link) = chat
            .chain
            .iter()
            .find(|link| crate::pi::sessions::same_file(&link.file, file))
        {
            return Some(link.file.clone());
        }
        match state.chats_of_file(file) {
            Ok(chats) => match chats.iter().find(|other| **other != chat.id) {
                Some(other) => {
                    crate::log!(
                        "chat {}: its pi is on {}, which is chat {other}'s",
                        chat.id,
                        file.display()
                    );
                    None
                }
                None => Some(file.to_path_buf()),
            },
            Err(e) => {
                crate::log!("chat {}: can't tell whose {} is: {e}", chat.id, file.display());
                None
            }
        }
    }

    /// Indexes a finished file's turns, off the loop. A parent's chat keeps one session and no archive.
    fn spawn_archive(self: &Arc<Self>, chat: ChatId, subject: &ChatSubject, file: PathBuf) {
        match subject {
            ChatSubject::Parent { .. } => return,
            ChatSubject::App | ChatSubject::Project { .. } | ChatSubject::Scope { .. } => {}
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
                self.spawn_archive(chat.id, &chat.subject, link.file.clone());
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

    /// Refuses a pi file of a chat's conversation, by whatever name: it's reached only through its chat.
    pub(super) fn refuse_chat_file(&self, file: &Path) -> std::result::Result<(), RouteError> {
        match lock(&self.state).chats_of_file(file)?.first() {
            Some(chat) => Err(RouteError::ChatFile { chat: *chat }),
            None => Ok(()),
        }
    }

    pub(super) fn memory_path(&self, chat: ChatId) -> PathBuf {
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
        let settings = self.chat_settings(&chat.subject);
        Ok(self.load_memory(id)?.view(settings.memory()))
    }

    /// The exchange memory entry `entry` cites, for the apps' memory editor: the turn of the chat's pi file the agent
    /// saved it from, capped like a history read. `None` for an entry the user wrote; refused for one whose file isn't
    /// in the chat's chain any more (`not_in_chain`) or can't be read.
    pub async fn chat_memory_exchange(&self, id: ChatId, entry: u32) -> Result<Option<Turn>> {
        let chat = self.chat(id)?;
        let memory = self.load_memory(id)?;
        let found = memory
            .entries
            .iter()
            .find(|e| e.id == entry)
            .ok_or(ChatError::from(memory::MemoryError::NoEntry { id: entry }))?;
        let (name, turn) = match &found.source {
            memory::Source::User => return Ok(None),
            memory::Source::Session { file, turn } => (file.clone(), *turn),
        };
        // The entry names its file by name: the chain has its path, or, for an entry a thread wrote, one of the project's
        // threads.
        let named = |path: &Path| path.file_name().is_some_and(|n| n.to_string_lossy() == name);
        let threads = || -> Vec<PathBuf> {
            match &chat.subject {
                ChatSubject::Project { project } => {
                    let projects = self.session_projects();
                    let its = |r: &session::Record| projects.get(&r.key).is_some_and(|its| its.id == project.id);
                    self.records
                        .standalone()
                        .into_iter()
                        .filter(|r| r.kind() == session::SessionKind::Thread && its(r))
                        .filter_map(|r| r.placement.file().cloned())
                        .collect()
                }
                ChatSubject::App | ChatSubject::Parent { .. } | ChatSubject::Scope { .. } => Vec::new(),
            }
        };
        let file = chat
            .chain
            .iter()
            .map(|link| link.file.clone())
            .find(|path| named(path))
            .or_else(|| threads().into_iter().find(|path| named(path)))
            .ok_or(ChatError::NotInChain { file: name.into() })?;
        let read = tokio::task::spawn_blocking(move || archive::turns_of(&file))
            .await
            .map_err(|e| self.chat_failed(&e.to_string()))?
            .map_err(|e| self.chat_failed(&format!("can't read the entry's session: {e}")))?;
        Ok(read
            .into_iter()
            .find(|t| t.turn == turn)
            .map(|t| t.capped(SOURCE_CHARS)))
    }

    /// Changes one entry of the chat's memory, as `writer`. An agent's is refused while its project's settings, which may
    /// forbid it, can't be had; the user may always.
    pub fn chat_memory_change(&self, id: ChatId, change: memory::Change, writer: memory::Writer) -> Result<MemoryView> {
        let chat = self.chat(id)?;
        let settings = match &writer {
            memory::Writer::User => self.chat_settings(&chat.subject),
            memory::Writer::Agent { .. } => chat.subject.settings(&self.chats_table(&chat.subject)?),
        };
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

    /// Whose memory session `key` reads and writes: its chat's, or a thread's project chat's (saved when it has none).
    pub fn memory_chat_of(&self, key: SessionKey) -> std::result::Result<Chat, ChatError> {
        let record = self.records.get(key).ok_or(ChatError::NotAChat)?;
        match record.kind() {
            session::SessionKind::Chat => self.chat_of_session(key),
            session::SessionKind::Thread => {
                let failed = |e: crate::state::StateError| ChatError::Failed { message: e.to_string() };
                let state = lock(&self.state);
                // Its own project's, whatever is in its folder by now. In the Assistant's folder there's none.
                let project = state.session_project(key).map_err(failed)?.ok_or(ChatError::NotAChat)?;
                state
                    .chat_for(&ChatSubject::Project { project }, session::now_ms())
                    .map_err(failed)
            }
            session::SessionKind::Session => Err(ChatError::NotAChat),
        }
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

    /// Whose session `key` is, for its launch's facts: a chat's carries the chat and its subject (a parent's with its
    /// kind), a thread its project's chat. A chat the state can't read leaves the session without the chat's extension,
    /// as a failed `chat_state` would.
    pub(super) fn fact_owner(&self, key: SessionKey) -> crate::agent::facts::FactOwner {
        use crate::agent::facts::{FactOwner, FactSubject};
        let Some(record) = self.records.get(key) else {
            return FactOwner::Standalone;
        };
        match record.kind() {
            session::SessionKind::Session => FactOwner::Standalone,
            session::SessionKind::Thread => match self.memory_chat_of(key) {
                Ok(chat) => FactOwner::Thread {
                    chat: chat.id,
                    source: record.project,
                },
                Err(e) => {
                    crate::log!("session {key}: can't read its project's chat for the facts: {e}");
                    FactOwner::Standalone
                }
            },
            session::SessionKind::Chat => match self.chat_of_session(key) {
                Ok(chat) => {
                    let parent = match &chat.subject {
                        ChatSubject::Parent { project, .. } => {
                            parents::parent_kind(&chat, &self.parents(&project.path))
                        }
                        ChatSubject::App | ChatSubject::Project { .. } | ChatSubject::Scope { .. } => None,
                    };
                    match FactSubject::of(chat.subject, parent) {
                        Some(subject) => FactOwner::Chat { chat: chat.id, subject },
                        None => FactOwner::Standalone,
                    }
                }
                Err(e) => {
                    crate::log!("session {key}: can't read its chat for the facts: {e}");
                    FactOwner::Standalone
                }
            },
        }
    }

    /// The pi package's parts session `key` loads: the Assistant is about Piton, so it never loads the workflows (it
    /// explains them from Piton's docs when asked); every other session loads what its workspace decided.
    pub(super) fn package_for(
        &self,
        key: SessionKey,
        package: crate::launch::package::PackageLoad,
    ) -> crate::launch::package::PackageLoad {
        use crate::agent::facts::{FactOwner, FactSubject};
        match self.fact_owner(key) {
            FactOwner::Chat {
                subject: FactSubject::App,
                ..
            } => package.without_workflows(),
            FactOwner::Chat {
                subject: FactSubject::Project { .. } | FactSubject::Parent { .. },
                ..
            }
            | FactOwner::Thread { .. }
            | FactOwner::Standalone => package,
        }
    }

    /// What a chat session's extension asks first. A thread gets its project chat's id and subject, with a thread's
    /// settings: it shares that chat's memory and nothing else.
    pub fn chat_state(&self, key: SessionKey) -> std::result::Result<ChatState, ChatError> {
        let thread = self
            .records
            .get(key)
            .is_some_and(|r| r.kind() == session::SessionKind::Thread);
        if thread {
            let chat = self.memory_chat_of(key)?;
            let table = self.chats_table(&chat.subject).unwrap_or_default();
            return Ok(ChatState {
                chat: chat.id,
                subject: chat.subject.by_path(),
                settings: ChatSubject::thread_settings(&table),
                previous: None,
                child_events: Vec::new(),
            });
        }
        let chat = self.chat_of_session(key)?;
        let settings = self.chat_settings(&chat.subject);
        let previous = chat.previous().map(|link| Previous {
            file: link.file.clone(),
            ended_at: link.ended_at.unwrap_or_default(),
        });
        let child_events = lock(&self.state)
            .chat_subscriptions(chat.id)
            .map_err(|e| ChatError::Failed { message: e.to_string() })?
            .events();
        Ok(ChatState {
            chat: chat.id,
            subject: chat.subject.by_path(),
            settings,
            previous,
            child_events,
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
        let (results, result_length) = match chat.subject.settings(&self.chats_table(&chat.subject)?) {
            Settings::Rotating(settings) => match settings.history_search {
                crate::chat::HistorySearch::On { results, result_length } => (results, result_length),
                crate::chat::HistorySearch::Off => return Err(ChatError::SearchOff),
            },
            Settings::Parent(_) | Settings::Thread(_) => return Err(ChatError::SearchOff),
        };
        lock(&self.state)
            .search_archive(chat.id, query, after, before, results, result_length)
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
        let result_length = match chat.subject.settings(&self.chats_table(&chat.subject)?) {
            Settings::Rotating(settings) => match settings.history_search {
                crate::chat::HistorySearch::On { result_length, .. } => result_length,
                crate::chat::HistorySearch::Off => return Err(ChatError::SearchOff),
            },
            Settings::Parent(_) | Settings::Thread(_) => return Err(ChatError::SearchOff),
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
        let cap = (result_length as usize).saturating_mul(5);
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

/// Makes the Assistant's folder a checkout of its own, once: sessions run in checkouts. The folder is Piton's, not an
/// agent's checkout, so the daemon runs Git there itself.
fn ensure_app_folder(folder: &Path) -> std::result::Result<(), String> {
    std::fs::create_dir_all(folder).map_err(|e| format!("can't create {}: {e}", folder.display()))?;
    if folder.join(".git").exists() {
        return Ok(());
    }
    crate::project::git::read(folder, &["init", "-q"]).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_folder_becomes_a_checkout_once() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("piton/chat");
        ensure_app_folder(&folder).unwrap();
        assert!(folder.join(".git").exists());
        ensure_app_folder(&folder).unwrap();
    }
}
