//! Messages between agents, for every caller: a session's agent sends one (`agent/messages.rs`), the daemon reports a
//! child's events, and the user's sends reset the loop limit. The daemon resolves the recipient, stores the message,
//! and delivers what's waiting when the recipient can take it: at once to an idle pi (`/piton-messages` makes its queue
//! extension ask), to a working one at a turn's end (a notice alone at its run's end), and to a stopped one after
//! resuming it. The model is
//! `crate::messages`. See "Messages between agents" in docs/design.md.

use std::{collections::BTreeMap, path::Path, sync::Arc};

use super::{Caller, Daemon, RouteError, chats::chat_name, drafts::CheckedTarget};
use crate::{
    apps::PromptPlace,
    chat::{ChatSubject, Place},
    messages::{
        self, Address, AddressRefusal, Admission, AgentAddress, Batch, Child, ChildFound, ChildItem, ChildKind,
        ChildSession, Delivery, DeliveryEvent, Message, MessageId, MessageKind, MessageRefusal, Moment, NewMessage,
        ParentFound, Reader, Recipient, Sender,
        agents::{AgentEntry, AgentKind, AgentName, AgentState},
        events::{ChildEvent, Subscribable, Subscriptions},
    },
    project::{
        identity::{ProjectId, ProjectRef},
        place::PlaceRefusal,
    },
    relations::{TrackerItem, TrackerItemId, TrackerItemStatus},
    session::{self, Lifecycle, Owner, SessionCmd, SessionKey, SessionStatus, lock},
};

/// What a sent message comes to, for the agent.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Sent {
    pub id: MessageId,
    /// Who gets it, by name.
    pub recipient: String,
    /// Past the loop limit: it waits for the user.
    pub held: bool,
}

/// The daemon's mailbox state that lives until it restarts: the loop limit's counts, and the child sessions working now
/// (a pi that exits during a run failed).
#[derive(Debug, Default)]
pub struct Mailbox {
    pairs: messages::Pairs,
    working: std::collections::HashSet<SessionKey>,
}

/// Where a session's messages go and come from: the recipient a session is, and the name it shows as.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Party {
    recipient: Recipient,
    sender: Sender,
    name: String,
}

impl Daemon {
    /// The session `key`'s agent sends `text` to `to`; a question when `expects_reply`.
    pub fn send_message(
        self: &Arc<Self>,
        key: SessionKey,
        to: Address,
        text: String,
        expects_reply: bool,
    ) -> Result<Sent, MessageRefusal> {
        check_text(&text)?;
        let from = self.party(key)?;
        let recipient = match to {
            Address::Parent => self.parent_of(key)?,
            Address::Child { child } => self.child_of(key, &child)?,
            Address::Agent { agent } => self.agent_of(key, agent)?,
        };
        let kind = match expects_reply {
            true => MessageKind::Question,
            false => MessageKind::Message,
        };
        self.post(from, recipient, kind, text)
    }

    /// The session `key`'s agent answers question `question` sent to it: the answer goes to the question's sender.
    pub fn reply_to_message(
        self: &Arc<Self>,
        key: SessionKey,
        question: MessageId,
        text: String,
    ) -> Result<Sent, MessageRefusal> {
        check_text(&text)?;
        let from = self.party(key)?;
        let not_a_question = MessageRefusal::NotAQuestion { id: question };
        let asked = lock(&self.state)
            .message(question)
            .map_err(failed)?
            .ok_or(not_a_question.clone())?;
        match asked.kind {
            MessageKind::Question => {}
            MessageKind::Message
            | MessageKind::Reply { .. }
            | MessageKind::Notice { .. }
            | MessageKind::MergeTurn
            | MessageKind::Unblocked => {
                return Err(not_a_question);
            }
        }
        if asked.recipient != from.recipient {
            return Err(not_a_question);
        }
        if lock(&self.state).answered(question).map_err(failed)? {
            return Err(MessageRefusal::AlreadyAnswered { id: question });
        }
        let to = asked.sender.recipient().ok_or(not_a_question)?;
        self.post(from, to, MessageKind::Reply { to: question }, text)
    }

    /// Stores a message from an agent, counted against the loop limit, and delivers it when its recipient can take it.
    fn post(
        self: &Arc<Self>,
        from: Party,
        to: Recipient,
        kind: MessageKind,
        text: String,
    ) -> Result<Sent, MessageRefusal> {
        let delivery = match lock(&self.mailbox).pairs.admit(from.recipient, to) {
            Admission::Deliver => Delivery::Waiting,
            Admission::Hold => Delivery::Held,
        };
        let recipient = self.recipient_name(to)?;
        let message = NewMessage {
            recipient: to,
            sender: from.sender,
            from: from.name,
            kind,
            text,
        };
        let id = lock(&self.state)
            .put_message(&message, delivery, session::now_ms())
            .map_err(failed)?;
        let held = match delivery {
            Delivery::Held => {
                crate::log!("message {id}: to {recipient}, held: the loop limit");
                true
            }
            Delivery::Waiting | Delivery::Handed | Delivery::Delivered { .. } => {
                crate::log!("message {id}: to {recipient}");
                false
            }
        };
        self.messages_changed(to);
        Ok(Sent { id, recipient, held })
    }

    /// Who session `key` is as a party to messages: a chat's session is its chat.
    fn party(&self, key: SessionKey) -> Result<Party, MessageRefusal> {
        let record = self.records.get(key).ok_or(MessageRefusal::RecipientGone)?;
        match record.owner {
            Owner::Chat { chat } => {
                let subject = self.chat(chat).map_err(|e| failed(e.to_string()))?.subject;
                Ok(Party {
                    recipient: Recipient::Chat { chat },
                    sender: Sender::Agent {
                        session: key,
                        chat: Some(chat),
                    },
                    name: chat_name(&subject),
                })
            }
            Owner::Standalone => {
                let item = self.current_tracker_items().remove(&key).or(record.item.clone());
                Ok(Party {
                    recipient: Recipient::Session { session: key },
                    sender: Sender::Agent {
                        session: key,
                        chat: None,
                    },
                    name: session_name(record.title.as_deref(), item.as_ref(), key),
                })
            }
        }
    }

    /// Session `key`'s parent's chat: its item's parent entity's (saved when it has none yet), else the parent's chat
    /// that started it. The project's chat and standalone sessions are no one's parent.
    fn parent_of(&self, key: SessionKey) -> Result<Recipient, MessageRefusal> {
        let record = self.records.get(key).ok_or(MessageRefusal::RecipientGone)?;
        let (item, started_by) = match record.owner {
            // A chat's session: its subject's item (a parent's chat) and the chat that started it.
            Owner::Chat { chat } => {
                let item = match self.chat(chat).map_err(|e| failed(e.to_string()))?.subject {
                    ChatSubject::Parent { item, .. } => Some(item),
                    ChatSubject::App | ChatSubject::Project { .. } | ChatSubject::Scope { .. } => None,
                };
                let by = lock(&self.state).chat_started_by(chat).map_err(failed)?;
                let started_by = match by {
                    Some(chat) => session::StartedBy::Chat { chat },
                    None => session::StartedBy::User,
                };
                (item, started_by)
            }
            Owner::Standalone => (
                self.current_tracker_items().remove(&key).or(record.item.clone()),
                record.started_by,
            ),
        };
        let starter = match started_by {
            session::StartedBy::User => messages::StartedAs::User,
            session::StartedBy::Session { .. } => messages::StartedAs::Agent,
            session::StartedBy::Chat { chat } => match self.chat(chat).map(|c| c.subject) {
                Ok(ChatSubject::Parent { .. }) => messages::StartedAs::Manager { chat },
                Ok(ChatSubject::App | ChatSubject::Project { .. } | ChatSubject::Scope { .. }) => {
                    messages::StartedAs::Agent
                }
                // The chat that started it is gone: no one manages it.
                Err(_) => messages::StartedAs::User,
            },
        };
        let project = self.agents_project(&record).map_err(|e| failed(e.to_string()))?;
        let item_parent = match (&item, &project) {
            (Some(item), Some(project)) => lock(&self.state).parent_item(&project.path, &item.id).map_err(failed)?,
            (Some(_) | None, Some(_) | None) => None,
        };
        match messages::parent(item_parent, starter)? {
            // It started this very session: that's recorded with their numbers.
            ParentFound::StartedBy { chat } => Ok(Recipient::Chat { chat }),
            ParentFound::Item { item } => self.parents_chat(project, item),
        }
    }

    /// The chat of `item`, a parent in `project`, which an agent works for, saved when it has none yet. What's recorded of
    /// parents is a path's: once two projects had it, that alone makes no chat.
    fn parents_chat(&self, project: Option<ProjectRef>, item: TrackerItem) -> Result<Recipient, MessageRefusal> {
        let other = |item: &TrackerItem| MessageRefusal::OtherProject {
            agent: item.title.clone(),
        };
        let Some(project) = project else {
            return Err(other(&item));
        };
        let ambiguous = self.ambiguous(&project.path);
        let subject = ChatSubject::Parent {
            project: project.id,
            item,
        };
        let state = lock(&self.state);
        let chat = match (state.chat_about(&subject).map_err(failed)?, subject) {
            (Some(chat), _) => chat,
            (None, ChatSubject::Parent { item, .. }) if ambiguous => return Err(other(&item)),
            (None, subject) => state.chat_for(&subject, session::now_ms()).map_err(failed)?.id,
        };
        Ok(Recipient::Chat { chat })
    }

    /// The child of parent's chat session `key` that `child` names: a session it started or one for its child items, or
    /// a child parent's chat. Only a manager has children, and only in its own project.
    fn child_of(&self, key: SessionKey, child: &Child) -> Result<Recipient, MessageRefusal> {
        let record = self.records.get(key).ok_or(MessageRefusal::NotAParent)?;
        let Owner::Chat { chat } = record.owner else {
            return Err(MessageRefusal::NotAParent);
        };
        let reached = self.reached_projects(&record).map_err(|e| failed(e.to_string()))?;
        let (project, parent) = match self.chat(chat).map_err(|e| failed(e.to_string()))?.subject {
            ChatSubject::Parent { project, item } => (project, item),
            ChatSubject::App | ChatSubject::Project { .. } | ChatSubject::Scope { .. } => {
                return Err(MessageRefusal::NotAParent);
            }
        };
        let items: Vec<ChildItem> = lock(&self.state)
            .child_items(&project.path, &parent.id)
            .map_err(failed)?
            .into_iter()
            .map(|(item, parent)| ChildItem {
                item,
                kind: match parent {
                    true => ChildKind::Parent,
                    false => ChildKind::Task,
                },
            })
            .collect();
        let current = self.current_tracker_items();
        let sessions: Vec<ChildSession> = self
            .records
            .standalone()
            .into_iter()
            .filter(|r| !archived(r))
            .filter_map(|r| {
                let item = current.get(&r.key).cloned().or(r.item.clone());
                let started = r.started_by == session::StartedBy::Chat { chat };
                let planned = item
                    .as_ref()
                    .is_some_and(|item| items.iter().any(|c| c.item.id == item.id));
                // Another project, here or elsewhere, may work on the same item. Read last, for the few that are left: each is
                // a look in the state database.
                let ours = started
                    || planned
                        && self
                            .record_project(&r)
                            .is_ok_and(|project| project.is_some_and(|project| reached.contains(&project)));
                ours.then_some(ChildSession {
                    key: r.key,
                    item,
                    updated_at: r.updated_at,
                })
            })
            .collect();
        match messages::child(child, &items, &sessions)? {
            ChildFound::Session { key } => Ok(Recipient::Session { session: key }),
            ChildFound::ParentItem { item } => self.parents_chat(Some(project), item),
        }
    }

    /// The agent `agent` names for a message from session `key`'s agent: `agent_at`, but not an archived session, whose
    /// pi can't run again to take it.
    fn agent_of(&self, key: SessionKey, agent: AgentAddress) -> Result<Recipient, MessageRefusal> {
        let recipient = self.agent_at(key, agent)?;
        let gone = match agent {
            AgentAddress::Session { session } => self.records.get(session).is_none_or(|record| archived(&record)),
            AgentAddress::Project | AgentAddress::Chat { .. } => false,
        };
        match gone {
            true => Err(MessageRefusal::RecipientGone),
            false => Ok(recipient),
        }
    }

    /// The agent `agent` names for session `key`'s agent, to write to it or to read its conversation: one of its own
    /// project's (`other_project` for anyone else's, so messages across projects stay out until they have safeguards of
    /// their own), archived or not, never itself.
    pub(super) fn agent_at(&self, key: SessionKey, agent: AgentAddress) -> Result<Recipient, AddressRefusal> {
        let failed = |message: String| AddressRefusal::Failed { message };
        let asking = self
            .records
            .get(key)
            .ok_or_else(|| failed("this session is gone".into()))?;
        let reached = self.reached_projects(&asking).map_err(|e| failed(e.to_string()))?;
        let other = || AddressRefusal::OtherProject { agent: agent.text() };
        let no_such = || AddressRefusal::NoSuchAgent { agent: agent.text() };
        let recipient = match agent {
            AgentAddress::Project => {
                let works_for = self.agents_project(&asking).map_err(|e| failed(e.to_string()))?;
                let subject = ChatSubject::Project {
                    project: works_for.ok_or_else(other)?.id,
                };
                let chat = lock(&self.state)
                    .chat_for(&subject, session::now_ms())
                    .map_err(|e| failed(e.to_string()))?;
                Recipient::Chat { chat: chat.id }
            }
            AgentAddress::Chat { chat } => {
                let found = self.chat(chat).map_err(|_| no_such())?.subject.project_id();
                match found.is_some_and(|found| reached.contains(&found)) {
                    true => Recipient::Chat { chat },
                    false => return Err(other()),
                }
            }
            AgentAddress::Session { session } => {
                let record = self.records.get(session).ok_or_else(no_such)?;
                let theirs = self.reached_projects(&record).map_err(|e| failed(e.to_string()))?;
                if record.project != asking.project || !theirs.iter().any(|project| reached.contains(project)) {
                    return Err(other());
                }
                // A chat's session is its chat: a rotation never strands the message.
                match record.owner {
                    Owner::Chat { chat } => Recipient::Chat { chat },
                    Owner::Standalone => Recipient::Session { session },
                }
            }
        };
        match self.recipient_of(key) == Some(recipient) {
            true => Err(AddressRefusal::ToSelf),
            false => Ok(recipient),
        }
    }

    /// The agents session `key`'s agent can write to: its project's chat (saved when it has none), the listed parents'
    /// chats, and every thread and session that isn't archived, itself left out.
    pub fn project_agents(self: &Arc<Self>, key: SessionKey) -> Result<Vec<AgentEntry>, MessageRefusal> {
        let sender = self.records.get(key).ok_or(MessageRefusal::RecipientGone)?;
        self.agents_reached(&sender).map_err(|_| MessageRefusal::RecipientGone)
    }

    /// The agents a message in a prompt box can reference: those the box's own agent could write to. None in the
    /// Assistant's, which is no project's.
    pub fn prompt_agents(self: &Arc<Self>, place: PromptPlace) -> Result<Vec<AgentEntry>, RouteError> {
        match place {
            PromptPlace::Session { session } => self.session_prompt_agents(session),
            PromptPlace::Chat { chat } => {
                let subject = self.lookup_chat(chat)?.subject;
                Ok(subject
                    .project()
                    .map(|project| {
                        let its = Some(project.id);
                        self.agents_of(its, &project.path, its, Some(Recipient::Chat { chat }))
                    })
                    .unwrap_or_default())
            }
            PromptPlace::Target { target } => match self.checked_target(*target, Caller::Apps)? {
                CheckedTarget::NewSession(new) => {
                    let its = new.found.project;
                    Ok(self.agents_of(its, new.place.source(), its, None))
                }
                CheckedTarget::Session { session } => self.session_prompt_agents(session),
            },
        }
    }

    fn session_prompt_agents(self: &Arc<Self>, key: SessionKey) -> Result<Vec<AgentEntry>, RouteError> {
        let record = self.records.get(key).ok_or(RouteError::Unknown { key })?;
        Ok(self.agents_reached(&record)?)
    }

    /// The agents that of `record`'s session can write to: the chats of the project it works for, and the sessions where it runs.
    fn agents_reached(self: &Arc<Self>, record: &session::Record) -> Result<Vec<AgentEntry>, PlaceRefusal> {
        let chats_of = self.agents_project(record)?.map(|project| project.id);
        let its = self.record_project(record)?;
        Ok(self.agents_of(chats_of, &record.project, its, self.recipient_of(record.key)))
    }

    /// The chats of project `chats_of` and the sessions of the project `its` at `project` (its source) but `except`.
    fn agents_of(
        self: &Arc<Self>,
        chats_of: Option<ProjectId>,
        project: &Path,
        its: Option<ProjectId>,
        except: Option<Recipient>,
    ) -> Vec<AgentEntry> {
        let state = |entry: Option<&session::SessionEntry>| match entry.map(|e| &e.state) {
            Some(session::ListedState::Live { live }) => match live.status {
                SessionStatus::Idle => AgentState::Idle,
                SessionStatus::Working | SessionStatus::NeedsInput | SessionStatus::Stopping => AgentState::Working,
            },
            Some(session::ListedState::Creating { .. }) => AgentState::Working,
            Some(
                session::ListedState::Failed { .. }
                | session::ListedState::Stopped
                | session::ListedState::Deleting
                | session::ListedState::DeleteFailed { .. }
                | session::ListedState::ClearFailed { .. },
            )
            | None => AgentState::Stopped,
        };
        if let Some(chats_of) = chats_of {
            self.ensure_project_chat(chats_of);
        }
        let mut agents: Vec<AgentEntry> = self
            .chat_entries()
            .into_iter()
            .filter(|entry| chats_of.is_some() && entry.subject.project_id() == chats_of)
            .filter(|entry| except != Some(Recipient::Chat { chat: entry.chat }))
            .map(|entry| AgentEntry {
                address: Recipient::Chat { chat: entry.chat },
                kind: match &entry.subject {
                    ChatSubject::Parent { .. } => AgentKind::ParentChat,
                    ChatSubject::App | ChatSubject::Project { .. } | ChatSubject::Scope { .. } => {
                        AgentKind::ProjectChat
                    }
                },
                item: match &entry.subject {
                    ChatSubject::Parent { item, .. } => Some(item.clone()),
                    ChatSubject::App | ChatSubject::Project { .. } | ChatSubject::Scope { .. } => None,
                },
                worker: None,
                state: state(entry.session.as_ref()),
                name: AgentName::of(&entry.name),
            })
            .collect();
        let current = self.current_tracker_items();
        let records = self.sessions_of(project, its);
        // All at once: an entry reads what a whole list needs.
        let entries: BTreeMap<SessionKey, session::SessionEntry> = self
            .entries_of(records.clone())
            .into_iter()
            .map(|entry| (entry.key, entry))
            .collect();
        for record in records {
            let address = Recipient::Session { session: record.key };
            if except == Some(address) || archived(&record) {
                continue;
            }
            let kind = match record.kind() {
                session::SessionKind::Thread => AgentKind::Thread,
                session::SessionKind::Session => AgentKind::Session,
                session::SessionKind::Chat => continue,
            };
            let item = current.get(&record.key).cloned().or(record.item.clone());
            agents.push(AgentEntry {
                address,
                kind,
                name: AgentName::of(&session_name(record.title.as_deref(), item.as_ref(), record.key)),
                item,
                worker: worker(&record),
                state: state(entries.get(&record.key)),
            });
        }
        messages::agents::sort(&mut agents);
        agents
    }

    /// The name a recipient shows as to its sender; `recipient_gone` for an archived session's.
    fn recipient_name(&self, recipient: Recipient) -> Result<String, MessageRefusal> {
        let gone = match recipient {
            Recipient::Chat { .. } => false,
            Recipient::Session { session } => self.records.get(session).is_none_or(|record| archived(&record)),
        };
        match gone {
            true => Err(MessageRefusal::RecipientGone),
            false => Ok(self.agent_name(recipient)?),
        }
    }

    /// The name an agent shows as to another, archived or not.
    pub(super) fn agent_name(&self, agent: Recipient) -> Result<String, AddressRefusal> {
        match agent {
            Recipient::Chat { chat } => {
                let chat = self
                    .chat(chat)
                    .map_err(|e| AddressRefusal::Failed { message: e.to_string() })?;
                Ok(chat_name(&chat.subject))
            }
            Recipient::Session { session } => {
                let record = self.records.get(session).ok_or_else(|| AddressRefusal::NoSuchAgent {
                    agent: AgentAddress::Session { session }.text(),
                })?;
                let item = self.current_tracker_items().remove(&session).or(record.item.clone());
                Ok(session_name(record.title.as_deref(), item.as_ref(), session))
            }
        }
    }

    /// The session a recipient's messages go to now: a chat's current session, else none.
    fn recipient_session(&self, recipient: Recipient) -> Option<SessionKey> {
        match recipient {
            Recipient::Session { session } => Some(session),
            Recipient::Chat { chat } => self.chat(chat).ok().and_then(|c| c.session),
        }
    }

    /// Who receives what session `key` gets: its chat for a chat's session, else the session.
    pub(super) fn recipient_of(&self, key: SessionKey) -> Option<Recipient> {
        match self.records.get(key)?.owner {
            Owner::Chat { chat } => Some(Recipient::Chat { chat }),
            Owner::Standalone => Some(Recipient::Session { session: key }),
        }
    }

    /// `recipient` has messages to take: delivered now when its pi is idle, at its next boundary they go at when
    /// working (`Batch::at`), after a resume when it's stopped. A chat wakes as a message from the user would wake it: resumed, and given a new
    /// session first when the idle gap passed (`rotate_before_prompt`). A chat with no session yet keeps them until it
    /// first runs.
    pub(super) fn messages_changed(self: &Arc<Self>, recipient: Recipient) {
        let _ = self.list_changed.send(());
        let Some(key) = self.recipient_session(recipient) else {
            crate::debug!("messages for {recipient:?}: wait for its first session");
            return;
        };
        let Some(record) = self.records.get(key) else { return };
        // Its worker is being deleted, or the user decides about one whose deletion failed: a message doesn't wake it.
        if self.place_deletion(&record).is_some() {
            return;
        }
        let stopped = match record.placement.lifecycle() {
            Some(Lifecycle::Stopped { .. }) => true,
            Some(Lifecycle::Live { .. }) => false,
            // Starting or resuming: it takes them once live (`messages_live`). A failed one waits for the user.
            Some(Lifecycle::Creating { .. } | Lifecycle::Failed { .. }) | None => return,
        };
        match (recipient, stopped) {
            // Live: the session asks its pi to take them when it's idle; a working one takes them at its boundaries.
            (Recipient::Session { .. }, false) => self.tell_waiting(key, recipient),
            (Recipient::Session { .. }, true) => {
                let daemon = self.clone();
                tokio::spawn(async move {
                    crate::log!("session {key}: resuming to take its messages");
                    if let Err(e) = daemon.resume_session(key, Caller::Cli).await {
                        crate::log!("session {key}: can't resume for its messages: {e}");
                    }
                });
            }
            (Recipient::Chat { chat }, _) => {
                let daemon = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = daemon.wake_chat(chat, key, stopped).await {
                        crate::log!("chat {chat}: can't wake for its messages: {e}");
                    }
                });
            }
        }
    }

    /// A chat's session `key` takes its messages: resumed when `stopped`, then, when it's idle and the idle gap passed,
    /// rotated to a new session first, as before a message from the user (`rotate_before_prompt`). Then it's offered
    /// them; a working one takes them at its boundaries.
    async fn wake_chat(
        self: &Arc<Self>,
        chat: crate::chat::ChatId,
        key: SessionKey,
        stopped: bool,
    ) -> Result<(), String> {
        if stopped {
            crate::log!("chat {chat}: resuming its session {key} to take its messages");
            // Resuming creates nothing: who started it stays as recorded.
            let caller = Caller::Chat {
                chat,
                started_by: session::StartedBy::User,
            };
            self.resume_session(key, caller).await.map_err(|e| e.to_string())?;
        }
        let handle = self.await_live(key).await.map_err(|e| e.to_string())?;
        if matches!(handle.snapshot().status, SessionStatus::Idle) {
            let current = self.chat(chat).map_err(|e| e.to_string())?;
            self.rotate_before_prompt(&current, &handle)
                .await
                .map_err(|e| e.to_string())?;
        }
        self.tell_waiting(key, Recipient::Chat { chat });
        Ok(())
    }

    /// A session became live: messages waiting for it are offered; a chat's after the idle-gap rotation decision.
    pub(super) fn messages_live(self: &Arc<Self>, key: SessionKey) {
        match self.recipient_of(key) {
            Some(recipient @ Recipient::Session { .. }) => self.tell_waiting(key, recipient),
            Some(Recipient::Chat { chat }) => {
                // Held messages wait for the user.
                let waits = lock(&self.state)
                    .undelivered_messages(Recipient::Chat { chat })
                    .is_ok_and(|m| m.iter().any(Message::wakes));
                if !waits {
                    return;
                }
                let daemon = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = daemon.wake_chat(chat, key, false).await {
                        crate::log!("chat {chat}: can't offer its messages: {e}");
                    }
                });
            }
            None => {}
        }
    }

    /// Hands live session `key` the list of messages waiting for `recipient`: its view shows them, and an idle pi is
    /// asked to take the ones that can go.
    fn tell_waiting(&self, key: SessionKey, recipient: Recipient) {
        let Some(handle) = self.session(key) else { return };
        let waiting = lock(&self.state)
            .undelivered_messages(recipient)
            .unwrap_or_default()
            .into_iter()
            .map(|m| session::WaitingMessage {
                message: messages::ShownMessage::of(&m),
                state: match m.delivery {
                    Delivery::Waiting => session::WaitingState::Waiting,
                    Delivery::Held => session::WaitingState::Held,
                    Delivery::Handed | Delivery::Delivered { .. } => session::WaitingState::Sending,
                },
            })
            .collect();
        let _ = handle.tx.send(SessionCmd::Messages { waiting });
    }

    /// At start: every recipient with messages a pi had but never showed arriving goes again, and every recipient
    /// with waiting messages is offered them (a stopped one resumes).
    pub(super) fn messages_at_start(self: &Arc<Self>) {
        let recipients = match lock(&self.state).recipients_waiting() {
            Ok(recipients) => recipients,
            Err(e) => {
                crate::log!("messages: can't read the waiting ones: {e}");
                return;
            }
        };
        for recipient in recipients {
            let waiting = lock(&self.state).undelivered_messages(recipient).unwrap_or_default();
            for message in waiting.iter().filter(|m| m.delivery == Delivery::Handed) {
                self.message_event(message.id, DeliveryEvent::Lost);
            }
            // Held ones wait for the user.
            if waiting.iter().any(Message::wakes) {
                self.messages_changed(recipient);
            }
        }
    }

    /// What session `key` tells about messages (its `Hooks::messages`): the batch its pi takes now, an arrival, or the
    /// user's send.
    pub(super) fn messages_hook(self: &Arc<Self>, key: SessionKey, hook: session::MessagesHook) -> Option<Batch> {
        match hook {
            session::MessagesHook::Take { moment } => self.take_messages(key, moment),
            session::MessagesHook::Arrived { ids } => {
                self.messages_delivered(&ids, DeliveryEvent::Arrived { at: session::now_ms() });
                if let Some(recipient) = self.recipient_of(key) {
                    self.tell_waiting(key, recipient);
                }
                None
            }
            session::MessagesHook::UserSent => {
                self.user_sent(key);
                None
            }
        }
    }

    /// The batch session `key`'s pi takes at `moment` of what waits for its recipient (`Batch::at`), handed over. None
    /// when nothing goes.
    fn take_messages(&self, key: SessionKey, moment: Moment) -> Option<Batch> {
        let recipient = self.recipient_of(key)?;
        let waiting: Vec<Message> = lock(&self.state)
            .undelivered_messages(recipient)
            .ok()?
            .into_iter()
            .filter(|m| m.delivery == Delivery::Waiting)
            .collect();
        let reader = match self.is_parent_chat(recipient) {
            true => Reader::ParentChat,
            false => Reader::Other,
        };
        let batch = Batch::at(moment, reader, &waiting)?;
        for id in &batch.ids {
            self.message_event(*id, DeliveryEvent::HandOver);
        }
        crate::log!("session {key}: takes {} message(s)", batch.ids.len());
        let _ = self.list_changed.send(());
        self.tell_waiting(key, recipient);
        Some(batch)
    }

    /// pi showed messages `ids` arriving, or its file has them (`arrived`), or the pi they were handed to ended
    /// without them (`lost`).
    fn messages_delivered(&self, ids: &[MessageId], event: DeliveryEvent) {
        for id in ids {
            self.message_event(*id, event);
        }
        let _ = self.list_changed.send(());
    }

    /// Session `key`'s pi ended: what it was handed and never showed arriving goes again.
    pub(super) fn messages_pi_ended(&self, key: SessionKey) {
        let Some(recipient) = self.recipient_of(key) else {
            return;
        };
        let handed: Vec<MessageId> = lock(&self.state)
            .undelivered_messages(recipient)
            .unwrap_or_default()
            .into_iter()
            .filter(|m| m.delivery == Delivery::Handed)
            .map(|m| m.id)
            .collect();
        self.messages_delivered(&handed, DeliveryEvent::Lost);
    }

    /// The user sent session `key` something: the loop limit's counts it's in start again, and what it held goes.
    pub(super) fn user_sent(self: &Arc<Self>, key: SessionKey) {
        let Some(recipient) = self.recipient_of(key) else {
            return;
        };
        lock(&self.mailbox).pairs.user_sent(recipient);
        let held: Vec<MessageId> = lock(&self.state)
            .undelivered_messages(recipient)
            .unwrap_or_default()
            .into_iter()
            .filter(|m| m.delivery == Delivery::Held)
            .map(|m| m.id)
            .collect();
        if held.is_empty() {
            return;
        }
        for id in &held {
            self.message_event(*id, DeliveryEvent::Release);
        }
        crate::log!(
            "session {key}: the user's message releases {} held message(s)",
            held.len()
        );
        self.messages_changed(recipient);
    }

    /// The messages `recipient`'s pi doesn't have yet, for the list.
    pub(super) fn messages_waiting(&self, recipient: Recipient) -> messages::Waiting {
        messages::Waiting::of(&lock(&self.state).undelivered_messages(recipient).unwrap_or_default())
    }

    fn message_event(&self, id: MessageId, event: DeliveryEvent) {
        if let Err(e) = lock(&self.state).message_delivery(id, event) {
            crate::log!("message {id}: can't record {event:?}: {e}");
        }
    }

    /// Session `key`'s pi ended and the session stopped (`exited`: by itself, not asked to): a child whose pi exited
    /// while it worked failed; any other end is nothing its parent acts on.
    pub(super) fn child_stopped(self: &Arc<Self>, key: SessionKey, exited: bool) {
        let was_working = lock(&self.mailbox).working.remove(&key);
        if !(exited && was_working) {
            return;
        }
        match self.records.get(key).map(|r| r.owner) {
            Some(Owner::Standalone) => {}
            // A chat that ran reports through its item, never its session.
            Some(Owner::Chat { .. }) | None => return,
        }
        if let Some(chat) = self.managing_chat(key) {
            let error = "pi exited".into();
            self.notify_agent(key, Recipient::Chat { chat }, ChildEvent::Failed { error });
        }
    }

    /// `item`'s Status in `source` changed to `status` (the relations' kept value did, so a restart or a read that
    /// confirms it sends nothing): the parent of the session working on it hears it.
    pub(super) fn child_status(self: &Arc<Self>, source: &Path, item: &TrackerItemId, status: TrackerItemStatus) {
        let event = ChildEvent::Status { status };
        let current = self.current_tracker_items();
        // The item's newest session reports it; with none, nothing is told (no session, nothing a parent waits on).
        let session = self
            .records
            .standalone()
            .into_iter()
            .filter(|r| r.project == source && !archived(r))
            .filter(|r| current.get(&r.key).or(r.item.as_ref()).is_some_and(|i| &i.id == item))
            .max_by_key(|r| (r.updated_at, r.key));
        if let Some(key) = session.map(|record| record.key)
            && let Some(chat) = self.managing_chat(key)
        {
            self.notify_agent(key, Recipient::Chat { chat }, event);
        }
    }

    /// Whether `recipient` can still take messages: not deleted, nor in History or archived with its worker.
    pub(super) fn takes_messages(&self, recipient: Recipient) -> bool {
        let listed = match recipient {
            Recipient::Session { .. } => true,
            Recipient::Chat { chat } => self.chat(chat).is_ok_and(|c| match c.place {
                Place::Listed => true,
                Place::InHistory { .. } => false,
            }),
        };
        listed
            && self
                .recipient_session(recipient)
                .and_then(|key| self.records.get(key))
                .is_some_and(|record| !archived(&record))
    }

    /// The Epic's or parent Task's chat that manages session `key`: its parent, which hears its events. None for a
    /// session with no parent.
    pub(super) fn managing_chat(&self, key: SessionKey) -> Option<crate::chat::ChatId> {
        let parent = self.parent_of(key).ok()?;
        match parent {
            Recipient::Chat { chat } => self.is_parent_chat(parent).then_some(chat),
            Recipient::Session { .. } => None,
        }
    }

    /// Whether `recipient` is an Epic's or a parent Task's chat.
    pub(super) fn is_parent_chat(&self, recipient: Recipient) -> bool {
        let chat = match recipient {
            Recipient::Chat { chat } => chat,
            Recipient::Session { .. } => return false,
        };
        match self.chat(chat).map(|c| c.subject) {
            Ok(ChatSubject::Parent { .. }) => true,
            Ok(ChatSubject::App | ChatSubject::Project { .. } | ChatSubject::Scope { .. }) => false,
            Err(e) => {
                crate::log!("chat {chat}: can't tell whether it's a parent's: {e}");
                false
            }
        }
    }

    /// The daemon tells `agent` about session `key`'s `event`, when it hears it: what it acts on, or what a chat subscribed
    /// to. It's from the session and wakes the agent, as the session's own message would. The agent is the chat that
    /// manages the session, which hears all its events, or the one that started it, told only of a failed start: any
    /// other word it gets when the user has the session write to it. Whether the notice is kept for it.
    pub(super) fn notify_agent(self: &Arc<Self>, key: SessionKey, agent: Recipient, event: ChildEvent) -> bool {
        let subscriptions = match agent {
            Recipient::Chat { chat } => lock(&self.state).chat_subscriptions(chat).unwrap_or_else(|e| {
                crate::log!("chat {chat}: can't read its subscriptions: {e}");
                Default::default()
            }),
            Recipient::Session { .. } => Subscriptions::default(),
        };
        if !event.sent(&subscriptions) {
            crate::debug!("session {key}: {event:?} isn't news for {agent:?}");
            return false;
        }
        let Ok(child) = self.party(key) else { return false };
        let message = NewMessage {
            recipient: agent,
            sender: Sender::Daemon { about: key },
            from: child.name,
            text: event.text(),
            kind: MessageKind::Notice { event },
        };
        match lock(&self.state).put_message(&message, Delivery::Waiting, session::now_ms()) {
            Ok(id) => crate::log!("message {id}: notice about session {key} to {agent:?}"),
            Err(e) => {
                crate::log!("session {key}: can't keep the notice for {agent:?}: {e}");
                return false;
            }
        }
        self.messages_changed(agent);
        true
    }

    /// The child events chat session `key`'s chat subscribes to, after adding `add` and removing `remove`.
    pub fn child_subscriptions(
        &self,
        key: SessionKey,
        add: &[Subscribable],
        remove: &[Subscribable],
    ) -> Result<Subscriptions, MessageRefusal> {
        let Some(Owner::Chat { chat }) = self.records.get(key).map(|r| r.owner) else {
            return Err(MessageRefusal::NotAParent);
        };
        match self.chat(chat).map_err(|e| failed(e.to_string()))?.subject {
            ChatSubject::Parent { .. } => {}
            ChatSubject::App | ChatSubject::Project { .. } | ChatSubject::Scope { .. } => {
                return Err(MessageRefusal::NotAParent);
            }
        }
        let state = lock(&self.state);
        let mut subscriptions = state.chat_subscriptions(chat).map_err(failed)?;
        subscriptions.subscribe(add);
        subscriptions.unsubscribe(remove);
        state.set_chat_subscriptions(chat, &subscriptions).map_err(failed)?;
        crate::log!("chat {chat}: subscribes to {:?}", subscriptions.events());
        Ok(subscriptions)
    }

    /// A session's status changed: a pi that exits while it works failed. A child waiting for the user tells no parent: no
    /// parent can answer it, and the user sees the question in the child.
    pub(super) fn messages_status(self: &Arc<Self>, key: SessionKey, status: SessionStatus) {
        let mut mailbox = lock(&self.mailbox);
        match status {
            SessionStatus::Working => {
                mailbox.working.insert(key);
            }
            SessionStatus::NeedsInput | SessionStatus::Idle | SessionStatus::Stopping => {
                mailbox.working.remove(&key);
            }
        }
    }
}

/// A standalone session as a sender: its item's reference and its title ("#12 Fix login"), else its title, else its key.
fn session_name(title: Option<&str>, item: Option<&TrackerItem>, key: SessionKey) -> String {
    match (item, title) {
        (Some(item), _) => match &item.reference {
            Some(reference) => format!("{reference} {}", item.title),
            None => item.title.clone(),
        },
        (None, Some(title)) => title.to_string(),
        (None, None) => format!("session {key}"),
    }
}

/// The name of the worker a session is in; none at the source, and before its worker is made.
fn worker(record: &session::Record) -> Option<String> {
    match &record.placement {
        session::Placement::Worker {
            worker: session::WorkerPlacement::Active { name, .. },
        } => Some(name.clone()),
        session::Placement::Source { .. }
        | session::Placement::Worker {
            worker: session::WorkerPlacement::Archived { .. } | session::WorkerPlacement::Pending { .. },
        } => None,
    }
}

/// Whether a session's worker was deleted: its pi can't run again.
fn archived(record: &session::Record) -> bool {
    match &record.placement {
        session::Placement::Worker {
            worker: session::WorkerPlacement::Archived { .. },
        } => true,
        session::Placement::Source { .. }
        | session::Placement::Worker {
            worker: session::WorkerPlacement::Active { .. } | session::WorkerPlacement::Pending { .. },
        } => false,
    }
}

fn check_text(text: &str) -> Result<(), MessageRefusal> {
    if text.trim().is_empty() {
        return Err(MessageRefusal::Empty);
    }
    if text.len() > messages::MAX_TEXT {
        return Err(MessageRefusal::TooLong {
            max: messages::MAX_TEXT,
        });
    }
    Ok(())
}

fn failed(e: impl std::fmt::Display) -> MessageRefusal {
    MessageRefusal::Failed { message: e.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_shows_as_its_item_else_its_title() {
        let item = TrackerItem {
            id: "github:o/r#12".parse().unwrap(),
            reference: Some("#12".into()),
            title: "Fix login".into(),
            url: None,
        };
        assert_eq!(session_name(Some("t"), Some(&item), 3), "#12 Fix login");
        assert_eq!(session_name(Some("A title"), None, 3), "A title");
        assert_eq!(session_name(None, None, 3), "session 3");
    }

    #[test]
    fn text_is_checked() {
        assert_eq!(check_text("  "), Err(MessageRefusal::Empty));
        assert!(matches!(
            check_text(&"x".repeat(messages::MAX_TEXT + 1)),
            Err(MessageRefusal::TooLong { .. })
        ));
        assert_eq!(check_text("done"), Ok(()));
    }
}
