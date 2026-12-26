//! Parents start in their chat: a new session for an Epic's or a parent Task's item goes to the parent's chat as its
//! first message, whoever asks (the apps' Start, `piton start`, an agent), and a Task that becomes a parent (its accepted
//! plan lists subtasks) moves its session into its new chat. The daemon decides the item's kind here; no client sends
//! it.

use std::{path::Path, sync::Arc};

use super::super::{Daemon, RouteError};
use crate::{
    chat::{ChainLink, Chat, ChatScope, Place, models::ChatModels},
    relations::{ParentKind, ParentRecord, TrackerItem, TrackerItemId, WorkflowEntityKind},
    session::{self, Lifecycle, Owner, SessionKey, SessionStatus, StopReason, lock},
    tracker::{ItemKind, Listing},
};

/// What a new session's item starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemStart {
    /// A session of its own: a Task, a pull request's review, or work whose kind the tracker doesn't say.
    Session,
    /// Its parent's chat: an Epic, or a Task recorded as a parent.
    ParentChat { kind: ParentKind },
}

/// An item known to be a parent: what starts in its chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentItem {
    pub item: TrackerItem,
    pub kind: ParentKind,
}

/// The kind of the parent `chat` is for: its record's among `recorded` (its project's parents) when the relations have
/// it, else the one kept with the chat. None for the Assistant's and a project's chat, and when nothing has said.
pub(super) fn parent_kind(chat: &Chat, recorded: &[ParentRecord]) -> Option<ParentKind> {
    match &chat.scope {
        ChatScope::Parent { item, .. } => recorded
            .iter()
            .find(|parent| parent.item == item.id)
            .map(|parent| parent.kind)
            .or(chat.parent_kind),
        ChatScope::App | ChatScope::Project { .. } => None,
    }
}

impl ItemStart {
    /// What an item found in the tracker starts: the relations' recorded kind decides (a parent Task only they know),
    /// else the tracker's.
    fn of_found(recorded: Option<WorkflowEntityKind>, found: &ItemKind) -> Self {
        recorded.map_or_else(|| ItemStart::of_tracker(found), ItemStart::of_recorded)
    }

    /// What the relations' recorded kind starts.
    pub(in crate::daemon) fn of_recorded(kind: WorkflowEntityKind) -> Self {
        match kind {
            WorkflowEntityKind::Epic => ItemStart::ParentChat { kind: ParentKind::Epic },
            WorkflowEntityKind::ParentTask => ItemStart::ParentChat { kind: ParentKind::Task },
            WorkflowEntityKind::Task => ItemStart::Session,
        }
    }

    /// What the tracker's kind starts: only an Epic is a parent before the relations record it.
    fn of_tracker(kind: &ItemKind) -> Self {
        match kind {
            ItemKind::Epic => ItemStart::ParentChat { kind: ParentKind::Epic },
            ItemKind::Task { .. } | ItemKind::PullRequest | ItemKind::Unclassified => ItemStart::Session,
        }
    }
}

/// How long the move of a Task's session into its chat waits for the session to be idle before restarting pi.
const MOVE_WAIT: std::time::Duration = std::time::Duration::from_secs(30 * 60);

impl Daemon {
    /// The kind the relations record for `item` in `source`, when they have one and can be read.
    pub(in crate::daemon) fn recorded_kind(&self, source: &Path, item: &TrackerItemId) -> Option<WorkflowEntityKind> {
        let recorded = lock(&self.state).workflow_entity_kind(source, item);
        recorded.unwrap_or_else(|e| {
            crate::log!("relations: can't read {item}'s kind in {}: {e}", source.display());
            None
        })
    }

    /// What `found`, an item a tracker search just returned, starts in `source`: as [`Daemon::item_start`] decides,
    /// without searching again.
    pub(in crate::daemon) fn found_item_start(&self, source: &Path, found: &crate::tracker::Item) -> ItemStart {
        ItemStart::of_found(self.recorded_kind(source, &found.id), &found.kind)
    }

    /// What `item` starts in `source`: the relations' recorded kind, else the tracker's, read with the item's reference
    /// (or its link, when it has none) as the tracker step's own lookup does. Refused when the tracker can't be read.
    pub(in crate::daemon) async fn item_start(
        &self,
        source: &Path,
        item: &TrackerItem,
    ) -> Result<ItemStart, RouteError> {
        if let Some(kind) = self.recorded_kind(source, &item.id) {
            return Ok(ItemStart::of_recorded(kind));
        }
        let name = item.reference.clone().unwrap_or_else(|| item.title.clone());
        let unreadable = |message: String| RouteError::ItemUnreadable {
            reference: name.clone(),
            message,
        };
        // Every tracker list names an item by its reference, or a Linear Project by its link: an item with neither
        // (named by its ID alone, as a test's or a script's) wasn't picked from one, and starts a session.
        let Some(query) = item.reference.clone().or_else(|| item.url.clone()) else {
            crate::log!(
                "{}: no reference or link to read its kind by: a session of its own",
                item.id
            );
            return Ok(ItemStart::Session);
        };
        match self.tracker_search(source, &query).await {
            Ok(Listing::Ready { items, .. }) => items
                .iter()
                .find(|found| found.id == item.id)
                .map(|found| ItemStart::of_tracker(&found.kind))
                .ok_or_else(|| unreadable("the tracker didn't find it".into())),
            // No tracker to say it's an Epic: the relations didn't either.
            Ok(Listing::WorkflowsOff { .. } | Listing::NoTracker(_)) => Ok(ItemStart::Session),
            Err(e) => Err(unreadable(e.to_string())),
        }
    }

    /// Starts an Epic's or a parent Task's item in its chat: opens the chat (the scope is checked as `chat.open` checks
    /// it), keeping its kind, and sends `text` as its message, which creates its session the first time, with `first`'s
    /// models when given (an agent's start). `by` is who starts it. The chat's id.
    pub(in crate::daemon) async fn start_in_parent_chat(
        self: &Arc<Self>,
        source: &Path,
        parent: ParentItem,
        text: String,
        draft: Option<session::DraftKey>,
        first: Option<crate::pi::models::ModelChoice>,
        by: session::StartedBy,
    ) -> Result<crate::chat::ChatId, RouteError> {
        let ParentItem { item, kind } = parent;
        let scope = ChatScope::Parent {
            source: source.to_path_buf(),
            item,
        };
        let chat_error = |e: super::ChatRequestError| match e {
            super::ChatRequestError::Chat(error) => RouteError::Chat { error },
            super::ChatRequestError::Route(e) => e,
        };
        // An Epic the tracker names may not be recorded yet: its kind lists it until then.
        let opened = {
            let daemon = self.clone();
            tokio::task::spawn_blocking(move || daemon.save_chat(&scope, Some(kind)).map(|chat| chat.id))
                .await
                .map_err(|e| RouteError::State { message: e.to_string() })?
        }
        .map_err(chat_error)?;
        let message = format!("start-{}", session::now_ms());
        // Boxed: the chat's first message creates its session through the same route (as the chat's, never rerouted).
        Box::pin(self.chat_send_first(opened, message, text, session::SendMode::Prompt, draft, first, by))
            .await
            .map_err(chat_error)?;
        crate::log!("chat {opened}: started with its item's first prompt");
        Ok(opened)
    }

    /// A Task recorded as a parent in `source` (its plan lists subtasks): its standalone session for `item` becomes its
    /// chat's (with the models it runs with as the chat's own), its pi file the chain's first link, and pi restarts on
    /// that file once the session is idle so the chat extension loads. A Task whose chat has been used already (a
    /// session, or a conversation), or with no standalone session, is left as it is; a chat only listed so far
    /// (`ensure_listed_chats`) takes the session.
    pub(in crate::daemon) fn task_became_parent(self: &Arc<Self>, source: &Path, item: &TrackerItem) {
        let scope = ChatScope::Parent {
            source: source.to_path_buf(),
            item: item.clone(),
        };
        let used = {
            let state = lock(&self.state);
            match state.chat_known(&scope) {
                Ok(false) => Ok(false),
                Ok(true) => state
                    .chat_for(&scope, session::now_ms())
                    .map(|chat| chat.session.is_some() || !chat.chain.is_empty()),
                Err(e) => Err(e),
            }
        };
        match used {
            Ok(true) => return,
            Ok(false) => {}
            Err(e) => {
                crate::log!("chat for {}: can't read it: {e}", item.id);
                return;
            }
        }
        // The Task's newest standalone session for its item in this project, any state but archived.
        let Some(record) = self
            .records
            .standalone()
            .into_iter()
            .filter(|r| r.project == source && r.item.as_ref().is_some_and(|i| i.id == item.id))
            .filter(|r| r.workspace().is_some())
            .max_by_key(|r| r.created_at)
        else {
            return;
        };
        let key = record.key;
        let now = session::now_ms();
        let mut chat = match lock(&self.state).chat_for(&scope, now) {
            Ok(chat) => chat,
            Err(e) => {
                crate::log!("session {key}: can't make its parent's chat: {e}");
                return;
            }
        };
        chat.session = Some(key);
        chat.chain = record
            .placement
            .file()
            .map(|file| ChainLink {
                file: file.clone(),
                started_at: record.created_at,
                reason: None,
                last_message_at: record.message_at,
                ended_at: None,
                indexed: false,
            })
            .into_iter()
            .collect();
        if let Err(e) = lock(&self.state).put_chat(&chat) {
            crate::log!("session {key}: can't save its parent's chat: {e}");
            return;
        }
        // Before pi restarts as the chat's: a session keeps its models, whatever the default is.
        let models = ChatModels::of_session(record.model.as_ref(), &record.reviewer);
        if let Err(e) = self.keep_chat_models(chat.id, &models) {
            crate::log!("session {key}: can't keep its models for its parent's chat: {e}");
            return;
        }
        let moved = self.update(key, |r| {
            r.owner = Owner::Chat { chat: chat.id };
            true
        });
        if let Err(e) = moved {
            crate::log!("session {key}: can't move it into chat {}: {e}", chat.id);
            return;
        }
        crate::log!("session {key}: moved into chat {} (its Task became a parent)", chat.id);
        let daemon = self.clone();
        tokio::spawn(async move { daemon.restart_moved(key).await });
    }

    /// The listed parent chat that runs in the worker made for `item` in `source` (`chat_placement` picks the worker by
    /// its item), when there's one.
    pub(in crate::daemon) fn worker_parent_chat(&self, source: &Path, item: Option<&str>) -> Option<Chat> {
        let item = item.and_then(crate::relations::TrackerItemId::parse)?;
        let chats = lock(&self.state).chats();
        let chats = match chats {
            Ok(chats) => chats,
            Err(e) => {
                crate::log!("chats: can't read them for a worker's deletion: {e}");
                return None;
            }
        };
        chats.into_iter().find(|chat| match (&chat.scope, chat.place) {
            (ChatScope::Parent { source: s, item: i }, Place::Listed) => s == source && i.id == item,
            (ChatScope::Parent { .. }, Place::InHistory { .. }) | (ChatScope::App | ChatScope::Project { .. }, _) => {
                false
            }
        })
    }

    /// The worker a parent's chat runs in was deleted: its work is done, so the chat goes to its project's History
    /// (out of the list and ⌘T, its conversation kept). Its session went to History with the worker's.
    pub(in crate::daemon) fn retire_chat(&self, mut chat: Chat) {
        chat.place = Place::InHistory {
            since: session::now_ms(),
        };
        match lock(&self.state).put_chat(&chat) {
            Ok(()) => crate::log!("chat {}: moved to History with its worker", chat.id),
            Err(e) => crate::log!("chat {}: can't move it to History: {e}", chat.id),
        }
        let _ = self.list_changed.send(());
    }

    /// `source`'s parent chats in History, as its History lists them.
    pub(in crate::daemon) fn retired_chats(&self, source: &Path) -> Vec<super::super::projects::ProjectHistoryEntry> {
        let chats = match lock(&self.state).chats() {
            Ok(chats) => chats,
            Err(e) => {
                crate::log!("chats: can't read them for {}'s History: {e}", source.display());
                return Vec::new();
            }
        };
        let parents = self.parents(source);
        let mut flags = self.shown_flags();
        chats
            .into_iter()
            .filter_map(|chat| match (&chat.scope, chat.place) {
                (ChatScope::Parent { source: s, .. }, Place::InHistory { since }) if s == source => {
                    Some(super::super::projects::ProjectHistoryEntry::Chat {
                        chat: chat.id,
                        name: super::chat_name(&chat.scope),
                        parent: parent_kind(&chat, &parents),
                        updated_at: since,
                        flag: chat.session.and_then(|key| flags.remove(&key)),
                    })
                }
                (ChatScope::Parent { .. }, Place::InHistory { .. } | Place::Listed)
                | (ChatScope::App | ChatScope::Project { .. }, _) => None,
            })
            .collect()
    }

    /// Lists a chat from History again: its next message makes a new worker for its item (the old one is gone) and
    /// carries the conversation on there.
    pub async fn restore_chat(&self, id: crate::chat::ChatId) -> Result<(), super::ChatRequestError> {
        self.in_use(self.chat(id)?).map(drop)
    }

    /// Deletes a chat in History for good: its pi files, its memory, its sessions' records, and its rows. A listed
    /// chat isn't deleted: the apps list it, and its project or item would make it again.
    pub async fn delete_chat(&self, id: crate::chat::ChatId) -> Result<(), super::ChatRequestError> {
        let chat = self.chat(id)?;
        match chat.place {
            Place::InHistory { .. } => {}
            Place::Listed => {
                return Err(crate::chat::ChatError::Failed {
                    message: "only a chat in History can be deleted".into(),
                }
                .into());
            }
        }
        // Its sessions (archived with its worker): their records go with it. One running (started again since) holds
        // its files: refused.
        let owned: Vec<SessionKey> = self
            .records
            .all()
            .into_iter()
            .filter(|r| match r.owner {
                Owner::Chat { chat } => chat == id,
                Owner::Standalone => false,
            })
            .map(|r| r.key)
            .collect();
        if owned.iter().any(|key| self.session(*key).is_some()) {
            return Err(crate::chat::ChatError::Failed {
                message: "the chat is running: stop it before deleting it".into(),
            }
            .into());
        }
        for key in owned {
            if let Err(e) = self.forget(key) {
                crate::log!("chat {id}: can't remove its session {key}: {e}");
            }
        }
        for link in &chat.chain {
            match std::fs::remove_file(&link.file) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => crate::log!("chat {id}: can't remove {}: {e}", link.file.display()),
            }
        }
        let memory = self.memory_path(id);
        if let Some(dir) = memory.parent() {
            match std::fs::remove_dir_all(dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => crate::log!("chat {id}: can't remove {}: {e}", dir.display()),
            }
        }
        lock(&self.state).delete_chat(id)?;
        crate::log!("chat {id}: deleted");
        let _ = self.list_changed.send(());
        Ok(())
    }

    /// Restarts a moved session's pi on its file once it's idle, so it loads as the chat's. A stopped session needs no
    /// restart: it resumes as the chat's.
    async fn restart_moved(self: &Arc<Self>, key: SessionKey) {
        let deadline = tokio::time::Instant::now() + MOVE_WAIT;
        let mut changed = self.list_changed.subscribe();
        loop {
            let Some(record) = self.records.get(key) else { return };
            match record.placement.lifecycle() {
                Some(Lifecycle::Live { .. }) => {}
                Some(Lifecycle::Stopped { .. } | Lifecycle::Failed { .. } | Lifecycle::Creating { .. }) | None => {
                    return;
                }
            }
            let Some(handle) = self.session(key) else { return };
            match handle.snapshot().status {
                SessionStatus::Idle => {
                    crate::log!("session {key}: restarting as its chat's");
                    handle.stop(StopReason::Restart).await;
                    return;
                }
                SessionStatus::Working | SessionStatus::NeedsInput | SessionStatus::Stopping => {}
            }
            match tokio::time::timeout_at(deadline, changed.recv()).await {
                Ok(Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) | Err(_) => {
                    crate::log!("session {key}: didn't settle to restart as its chat's: its next resume loads it");
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::Parent;

    const EPIC: ItemStart = ItemStart::ParentChat { kind: ParentKind::Epic };
    const PARENT_TASK: ItemStart = ItemStart::ParentChat { kind: ParentKind::Task };

    #[test]
    fn epics_and_parent_tasks_start_in_their_chat() {
        assert_eq!(ItemStart::of_recorded(WorkflowEntityKind::Epic), EPIC);
        assert_eq!(ItemStart::of_recorded(WorkflowEntityKind::ParentTask), PARENT_TASK);
        assert_eq!(ItemStart::of_recorded(WorkflowEntityKind::Task), ItemStart::Session);
        assert_eq!(ItemStart::of_tracker(&ItemKind::Epic), EPIC);
        assert_eq!(
            ItemStart::of_tracker(&ItemKind::Task { parent: Parent::None }),
            ItemStart::Session
        );
        assert_eq!(ItemStart::of_tracker(&ItemKind::PullRequest), ItemStart::Session);
        assert_eq!(ItemStart::of_tracker(&ItemKind::Unclassified), ItemStart::Session);
    }

    /// A Task the relations record as a parent starts its chat, though the tracker calls it a Task; one they don't
    /// record is the tracker's to say.
    #[test]
    fn a_recorded_kind_decides_over_the_tracker_s() {
        let task = ItemKind::Task { parent: Parent::None };
        assert_eq!(
            ItemStart::of_found(Some(WorkflowEntityKind::ParentTask), &task),
            PARENT_TASK
        );
        assert_eq!(
            ItemStart::of_found(Some(WorkflowEntityKind::Task), &ItemKind::Epic),
            ItemStart::Session
        );
        assert_eq!(ItemStart::of_found(None, &task), ItemStart::Session);
        assert_eq!(ItemStart::of_found(None, &ItemKind::Epic), EPIC);
    }

    /// A parent's chat has the kind kept with it until the relations record the parent; then theirs.
    #[test]
    fn a_parent_s_kind_is_its_chat_s_until_it_s_recorded() {
        let item = TrackerItem {
            id: "github:o/r#10".parse().unwrap(),
            reference: Some("#10".into()),
            title: "Epic 10".into(),
            url: None,
        };
        let chat = |scope, parent_kind| Chat {
            id: 1,
            scope,
            created_at: 0,
            session: None,
            chain: Vec::new(),
            place: Place::Listed,
            parent_kind,
            gates: None,
            models: Default::default(),
        };
        let scope = ChatScope::Parent {
            source: "/p".into(),
            item: item.clone(),
        };
        let recorded = ParentRecord {
            item: item.id,
            reference: item.reference,
            title: item.title,
            kind: ParentKind::Task,
            children: Vec::new(),
            status: None,
        };
        let started = chat(scope.clone(), Some(ParentKind::Epic));
        assert_eq!(parent_kind(&started, &[]), Some(ParentKind::Epic));
        assert_eq!(
            parent_kind(&started, std::slice::from_ref(&recorded)),
            Some(ParentKind::Task)
        );
        assert_eq!(parent_kind(&chat(scope, None), &[]), None, "nothing has said");
        assert_eq!(parent_kind(&chat(ChatScope::App, None), &[recorded]), None);
    }
}
