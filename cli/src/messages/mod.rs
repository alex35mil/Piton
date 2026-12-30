//! Messages between agents: a session's agent writes to its parent's chat, to a child, or to any other agent of its
//! project ([`AgentAddress`], listed by [`agents`]), and the daemon reports a child's events to its parent itself. Parent
//! means manager: only an Epic's or a parent Task's chat is one. The daemon resolves who receives a message ([`Recipient`]), keeps it in the
//! state database until pi takes it ([`Delivery`]), and hands a recipient everything waiting at once, as one custom
//! message ([`Batch`]). Two agents can't keep each other running: past [`LOOP_LIMIT`] messages between them with no
//! message from the user, new ones are held ([`Pairs`]). See "Messages between agents" in docs/design.md.

pub mod agents;
pub mod conversation;
pub mod events;

use serde::{Deserialize, Serialize};

use crate::{
    chat::ChatId,
    relations::{TrackerItem, TrackerItemId},
    session::{SessionKey, SessionStatus},
};

/// A message's identity in the state database.
pub type MessageId = u64;

/// pi's `customType` for a batch of messages: never a user message, so no template or skill expands from it.
pub const CUSTOM_TYPE: &str = "piton-message";

/// A message's longest text, in bytes.
pub const MAX_TEXT: usize = 64 * 1024;

/// How many messages two agents exchange with no message from the user before new ones between them are held. A parent
/// and a child normally exchange a few questions and a done; the figure T3 Code proposes for the same case.
pub const LOOP_LIMIT: u32 = 10;

/// Who receives a message: a chat (by its id, so a rotation never strands it) or a standalone session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Recipient {
    Chat { chat: ChatId },
    Session { session: SessionKey },
}

impl Recipient {
    /// How the tools write it, as [`AgentAddress::text`] does.
    pub fn text(self) -> String {
        AgentAddress::from(self).text()
    }

    /// Who `text` writes; none for anything else.
    pub fn read(text: &str) -> Option<Recipient> {
        let (kind, id) = text.split_once(':')?;
        let id = id.parse().ok()?;
        match kind {
            "chat" => Some(Recipient::Chat { chat: id }),
            "session" => Some(Recipient::Session { session: id }),
            _ => None,
        }
    }
}

// `From` here is a message's sender.
impl std::convert::From<Recipient> for AgentAddress {
    fn from(recipient: Recipient) -> AgentAddress {
        match recipient {
            Recipient::Chat { chat } => AgentAddress::Chat { chat },
            Recipient::Session { session } => AgentAddress::Session { session },
        }
    }
}

/// Who a message is for, as the agent names it. The daemon resolves it ([`parent`], [`child`], [`AgentAddress`]);
/// agents never name sockets.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Address {
    /// The sender's manager: its item's parent entity's chat, else the parent's chat that started it.
    Parent,
    /// One of a parent's chat's children.
    Child { child: Child },
    /// Any other agent, by what [`agents`] lists. Only the sender's project's today.
    Agent { agent: AgentAddress },
}

/// An agent by its global identity, as [`agents`] lists it: a chat by its id, a thread or a session by its key, or the
/// sender's project's chat. Global, so another project's agent can be named once messages across projects are allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentAddress {
    /// The sender's project's chat.
    Project,
    Chat {
        chat: ChatId,
    },
    Session {
        session: SessionKey,
    },
}

impl AgentAddress {
    /// How the tools write it (`project`, `chat:<id>`, `session:<key>`; the messages extension parses it), for refusals.
    pub fn text(self) -> String {
        match self {
            AgentAddress::Project => "project".into(),
            AgentAddress::Chat { chat } => format!("chat:{chat}"),
            AgentAddress::Session { session } => format!("session:{session}"),
        }
    }
}

/// A chat's child, as its agent names it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Child {
    /// By its item: a reference (`#12`, `ENG-12`), its link, or its id.
    Item { item: String },
    /// By its session's key.
    Session { session: SessionKey },
}

/// Where a session's parent is, before the daemon finds its chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParentFound {
    /// The chat of this Epic or parent Task: the sender's item's parent entity.
    Item { item: TrackerItem },
    /// The parent's chat that started the sender.
    StartedBy { chat: ChatId },
}

/// Who started a session, as its parent rule sees it: the user, a manager (a parent's chat), or an agent that starts
/// work and forgets it (the project's chat, a thread).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartedAs {
    User,
    Manager { chat: ChatId },
    Agent,
}

/// A session's parent: its item's parent entity (`item_parent`, from the relations) first, else the manager that
/// started it. The project's chat and threads are no one's parent.
pub fn parent(item_parent: Option<TrackerItem>, started: StartedAs) -> Result<ParentFound, MessageRefusal> {
    match (item_parent, started) {
        (Some(item), _) => Ok(ParentFound::Item { item }),
        (None, StartedAs::Manager { chat }) => Ok(ParentFound::StartedBy { chat }),
        (None, StartedAs::User | StartedAs::Agent) => Err(MessageRefusal::NoParent),
    }
}

/// One of a parent chat's child items: a Task of its plan, or a session's item it started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildItem {
    pub item: TrackerItem,
    pub kind: ChildKind,
}

/// What a child item starts: a session, or (an Epic or parent Task) its own chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildKind {
    Task,
    Parent,
}

/// A session that's one of a chat's children: it started it, or its item is one of the chat's child items. Never
/// archived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildSession {
    pub key: SessionKey,
    /// Its current item.
    pub item: Option<TrackerItem>,
    /// When it last changed (Unix ms): the newest of an item's sessions is the one addressed.
    pub updated_at: u64,
}

/// Who a child address names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildFound {
    Session {
        key: SessionKey,
    },
    /// An Epic's or a parent Task's item: its chat.
    ParentItem {
        item: TrackerItem,
    },
}

/// The child `wanted` names among a chat's `items` and `sessions`. An item that's a parent goes to its chat; any other
/// item to its newest session.
pub fn child(wanted: &Child, items: &[ChildItem], sessions: &[ChildSession]) -> Result<ChildFound, MessageRefusal> {
    match wanted {
        Child::Session { session } => match sessions.iter().any(|s| s.key == *session) {
            true => Ok(ChildFound::Session { key: *session }),
            false => Err(MessageRefusal::NoSuchChild {
                child: format!("session {session}"),
            }),
        },
        Child::Item { item: reference } => {
            let named = |item: &TrackerItem| names(item, reference.trim());
            let not_found = || MessageRefusal::NoSuchChild {
                child: reference.clone(),
            };
            let id: TrackerItemId = match items.iter().find(|c| named(&c.item)) {
                Some(ChildItem {
                    item,
                    kind: ChildKind::Parent,
                }) => return Ok(ChildFound::ParentItem { item: item.clone() }),
                Some(ChildItem {
                    item,
                    kind: ChildKind::Task,
                }) => item.id.clone(),
                None => sessions
                    .iter()
                    .filter_map(|s| s.item.as_ref())
                    .find(|item| named(item))
                    .map(|item| item.id.clone())
                    .ok_or_else(not_found)?,
            };
            sessions
                .iter()
                .filter(|s| s.item.as_ref().is_some_and(|item| item.id == id))
                .max_by_key(|s| (s.updated_at, s.key))
                .map(|s| ChildFound::Session { key: s.key })
                .ok_or_else(not_found)
        }
    }
}

/// Whether `reference` names `item`: its reference, its link, or its id.
fn names(item: &TrackerItem, reference: &str) -> bool {
    item.reference.as_deref() == Some(reference)
        || item.url.as_deref() == Some(reference)
        || item.id.to_string() == reference
}

/// Who sent a message: an agent in a session (a chat's session carries its chat, which a reply goes to), or the
/// daemon, reporting an event of the child session `about`: the notice shows as from that child.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Sender {
    Agent {
        session: SessionKey,
        chat: Option<ChatId>,
    },
    Daemon {
        about: SessionKey,
    },
    /// The merge queue, about the turn of the recipient itself.
    MergeQueue,
    /// Piton, about the recipient's own work.
    Piton,
}

impl Sender {
    /// Where an answer to this sender goes; none for the daemon's notice, which no one wrote.
    pub fn recipient(&self) -> Option<Recipient> {
        match self {
            Sender::Agent { chat: Some(chat), .. } => Some(Recipient::Chat { chat: *chat }),
            Sender::Agent { session, chat: None } => Some(Recipient::Session { session: *session }),
            Sender::Daemon { .. } | Sender::MergeQueue | Sender::Piton => None,
        }
    }
}

/// What a message is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessageKind {
    /// Expects nothing back ("all done").
    Message,
    /// Asks for an answer, which comes back as a `reply`.
    Question,
    /// The answer to question `to`.
    Reply { to: MessageId },
    /// The daemon's report of a child's event.
    Notice { event: events::ChildEvent },
    /// It's the recipient's turn to merge (`crate::merge_queue`).
    MergeTurn,
    /// Nothing blocks the recipient's work any more (`crate::relations::blocker`).
    Unblocked,
}

/// Where a message is in its delivery. Changes only through [`Delivery::after`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Delivery {
    /// Waiting for the recipient's pi.
    Waiting,
    /// Past the loop limit: shown, not delivered, until the user sends the recipient something.
    Held,
    /// Given to pi in a batch, until pi's custom message shows it arrived.
    Handed,
    /// pi has it. Unix milliseconds.
    Delivered { at: u64 },
}

/// What happens to a message's delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryEvent {
    /// Handed to pi in a batch.
    HandOver,
    /// pi's custom message with it arrived, at this time.
    Arrived { at: u64 },
    /// The pi it was handed to ended before it arrived: it goes again.
    Lost,
    /// The user sent the recipient something: a held message goes.
    Release,
}

/// Why a delivery state doesn't take an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a {state:?} message can't take {event:?}")]
pub struct WrongDelivery {
    pub state: Delivery,
    pub event: DeliveryEvent,
}

impl Delivery {
    /// The state after `event`.
    pub fn after(self, event: DeliveryEvent) -> Result<Delivery, WrongDelivery> {
        let wrong = Err(WrongDelivery { state: self, event });
        match (self, event) {
            (Delivery::Waiting, DeliveryEvent::HandOver) => Ok(Delivery::Handed),
            // pi's file may show a message the daemon never saw arrive (it ended right after): it has it.
            (Delivery::Waiting | Delivery::Handed, DeliveryEvent::Arrived { at }) => Ok(Delivery::Delivered { at }),
            (Delivery::Handed, DeliveryEvent::Lost) => Ok(Delivery::Waiting),
            (Delivery::Held, DeliveryEvent::Release) => Ok(Delivery::Waiting),
            (Delivery::Waiting, DeliveryEvent::Release | DeliveryEvent::Lost) => Ok(Delivery::Waiting),
            (
                Delivery::Delivered { .. },
                DeliveryEvent::Arrived { .. } | DeliveryEvent::Lost | DeliveryEvent::Release,
            ) => Ok(self),
            (Delivery::Held, DeliveryEvent::HandOver | DeliveryEvent::Arrived { .. } | DeliveryEvent::Lost)
            | (Delivery::Handed, DeliveryEvent::HandOver | DeliveryEvent::Release)
            | (Delivery::Delivered { .. }, DeliveryEvent::HandOver) => wrong,
        }
    }
}

/// One stored message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: MessageId,
    pub recipient: Recipient,
    pub sender: Sender,
    /// The sender's name as the recipient sees it: a chat's name, a session's title with its item's reference (a
    /// notice's: the child's).
    pub from: String,
    pub kind: MessageKind,
    pub text: String,
    /// Unix milliseconds.
    pub sent_at: u64,
    pub delivery: Delivery,
}

impl Message {
    /// Whether it's about to wake its recipient: pi doesn't have it yet and it isn't held for the user. Every message
    /// wakes, the daemon's notices too: only events a parent acts on are sent (`events::ChildEvent::sent`).
    pub fn wakes(&self) -> bool {
        match self.delivery {
            Delivery::Waiting | Delivery::Handed => true,
            Delivery::Held | Delivery::Delivered { .. } => false,
        }
    }
}

/// The messages a recipient's pi doesn't have yet, for the session list: all of them, and those about to wake it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Waiting {
    pub total: usize,
    pub waking: usize,
}

impl Waiting {
    /// The counts of `undelivered`, the recipient's messages pi doesn't have yet.
    pub fn of(undelivered: &[Message]) -> Waiting {
        Waiting {
            total: undelivered.len(),
            waking: undelivered.iter().filter(|m| m.wakes()).count(),
        }
    }

    /// The status the list shows for a live recipient whose pi reports `status`: an idle one with messages about to
    /// wake it isn't done (the gap before their run starts). Held ones wait for the user, so they leave it idle.
    pub fn listed_status(&self, status: SessionStatus) -> SessionStatus {
        match status {
            SessionStatus::Idle if self.waking > 0 => SessionStatus::Working,
            SessionStatus::Idle | SessionStatus::Working | SessionStatus::NeedsInput | SessionStatus::Stopping => {
                status
            }
        }
    }
}

/// A message about to be stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMessage {
    pub recipient: Recipient,
    pub sender: Sender,
    pub from: String,
    pub kind: MessageKind,
    pub text: String,
}

/// Why a message isn't sent, for the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessageRefusal {
    #[error(
        "this session has no parent: its item has no Epic or parent Task, and no Epic's chat started it; to write to another agent of the project, use to=agent"
    )]
    NoParent,
    #[error("{child} isn't one of this chat's children")]
    NoSuchChild { child: String },
    #[error(
        "only an Epic's or a parent Task's chat has children; to write to another agent of the project, use to=agent"
    )]
    NotAParent,
    #[error("{agent} isn't an agent of this project")]
    OtherProject { agent: String },
    #[error("that's this agent itself")]
    ToSelf,
    #[error("no agent {agent}")]
    NoSuchAgent { agent: String },
    #[error("message {id} isn't a question sent to this session")]
    NotAQuestion { id: MessageId },
    #[error("question {id} is answered already")]
    AlreadyAnswered { id: MessageId },
    #[error("the recipient's session is gone (archived or deleted)")]
    RecipientGone,
    #[error("the message is longer than {max} bytes")]
    TooLong { max: usize },
    #[error("the message is empty")]
    Empty,
    #[error("{message}")]
    Failed { message: String },
}

/// Why an [`AgentAddress`] names no agent the asking one can reach, to write to it or to read its conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddressRefusal {
    /// Another project's, or no project's (the Assistant).
    OtherProject {
        agent: String,
    },
    ToSelf,
    NoSuchAgent {
        agent: String,
    },
    Failed {
        message: String,
    },
}

// `From` here is a message's sender.
impl std::convert::From<AddressRefusal> for MessageRefusal {
    fn from(refusal: AddressRefusal) -> MessageRefusal {
        match refusal {
            AddressRefusal::OtherProject { agent } => MessageRefusal::OtherProject { agent },
            AddressRefusal::ToSelf => MessageRefusal::ToSelf,
            AddressRefusal::NoSuchAgent { agent } => MessageRefusal::NoSuchAgent { agent },
            AddressRefusal::Failed { message } => MessageRefusal::Failed { message },
        }
    }
}

/// The messages handed to a recipient's pi at once, as one custom message: `text` for the model, `details` for the
/// view (the conversation item) and for knowing which arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    pub ids: Vec<MessageId>,
    pub text: String,
    pub details: BatchDetails,
}

/// A batch's structured form, kept in pi's file with the custom message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchDetails {
    pub messages: Vec<ShownMessage>,
}

impl BatchDetails {
    pub fn ids(&self) -> Vec<MessageId> {
        self.messages.iter().map(|m| m.id).collect()
    }
}

/// One message of a batch, as the recipient sees it, and as the view shows it while it waits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShownMessage {
    pub id: MessageId,
    #[serde(flatten)]
    pub kind: ShownKind,
    pub from: From,
    pub text: String,
    /// When it was sent, Unix milliseconds. Absent in a batch pi's file kept from before it was written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<u64>,
}

impl ShownMessage {
    /// `message` as its recipient sees it: a notice is from the child it's about, linked to its session.
    pub fn of(message: &Message) -> ShownMessage {
        ShownMessage {
            id: message.id,
            kind: match &message.kind {
                MessageKind::Message => ShownKind::Message,
                MessageKind::Question => ShownKind::Question,
                MessageKind::Reply { to } => ShownKind::Reply { to: *to },
                MessageKind::Notice { .. } | MessageKind::MergeTurn | MessageKind::Unblocked => ShownKind::Notice,
            },
            from: match &message.sender {
                Sender::Agent { session, chat } => From {
                    name: message.from.clone(),
                    session: Some(*session),
                    chat: *chat,
                },
                Sender::Daemon { about } => From {
                    name: message.from.clone(),
                    session: Some(*about),
                    chat: None,
                },
                Sender::MergeQueue | Sender::Piton => From {
                    name: message.from.clone(),
                    session: None,
                    chat: None,
                },
            },
            text: message.text.clone(),
            sent_at: Some(message.sent_at),
        }
    }
}

/// A shown message's kind: what the view and the model are told.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ShownKind {
    Message,
    Question,
    Reply { to: MessageId },
    Notice,
}

/// Who a shown message is from: a name, and the session or chat it links to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct From {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<ChatId>,
}

/// A moment a recipient's pi can take messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moment {
    /// A turn ended and the run goes on.
    BetweenTurns,
    /// The run would stop or has settled, or pi is idle.
    RunEnd,
}

/// Who reads a batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reader {
    /// The agent of an Epic's or a parent Task's chat: what it does with its Tasks' messages is quiet, so it's reminded
    /// how to reach the user.
    ParentChat,
    Other,
}

/// What a parent's agent is told after the messages that start a run: its reply alone reaches no device.
const REMINDER: &str = "Piton: the user isn't notified of a plain reply to this, only sees the chat marked unread. Before \
     your final message, call request_user when they must decide or do something, or tell_user for important news. Call \
     neither for routine progress, or for what the Task's own session or a workflow step told them already.";

impl Batch {
    /// The batch pi takes at `moment` when `messages` wait for it, in the order they were sent: all of them, so none
    /// overtakes another. Between turns only what an agent wrote is worth the interruption: the daemon's notices alone
    /// wait for the run's end. A run that goes on needs no reminder: it had one, or it's the user's, who hears its end.
    pub fn at(moment: Moment, reader: Reader, messages: &[Message]) -> Option<Batch> {
        let goes = messages.iter().any(|m| match (moment, &m.kind) {
            (
                Moment::BetweenTurns | Moment::RunEnd,
                MessageKind::Message | MessageKind::Question | MessageKind::Reply { .. },
            )
            | (Moment::RunEnd, MessageKind::Notice { .. } | MessageKind::MergeTurn | MessageKind::Unblocked) => true,
            (Moment::BetweenTurns, MessageKind::Notice { .. } | MessageKind::MergeTurn | MessageKind::Unblocked) => {
                false
            }
        });
        if !goes {
            return None;
        }
        let shown: Vec<ShownMessage> = messages.iter().map(ShownMessage::of).collect();
        let reminder = match (moment, reader) {
            (Moment::RunEnd, Reader::ParentChat) => Some(REMINDER.to_string()),
            (Moment::RunEnd, Reader::Other) | (Moment::BetweenTurns, Reader::ParentChat | Reader::Other) => None,
        };
        let text = shown.iter().map(frame).chain(reminder).collect::<Vec<_>>().join("\n\n");
        Some(Batch {
            ids: shown.iter().map(|m| m.id).collect(),
            text,
            details: BatchDetails { messages: shown },
        })
    }
}

/// One message as the model reads it: its sender and kind in a `<piton-message>` tag, and how to answer a question.
fn frame(message: &ShownMessage) -> String {
    let kind = match &message.kind {
        ShownKind::Message => "message".to_string(),
        ShownKind::Question => "question".to_string(),
        ShownKind::Reply { to } => format!("reply\" to=\"{to}"),
        ShownKind::Notice => "notice".to_string(),
    };
    let link = match (message.from.chat, message.from.session) {
        (Some(chat), _) => format!(" chat=\"{chat}\""),
        (None, Some(session)) => format!(" session=\"{session}\""),
        (None, None) => String::new(),
    };
    let tail = match &message.kind {
        ShownKind::Question => format!("\n\nAnswer with reply_to_message id={}.", message.id),
        ShownKind::Message | ShownKind::Reply { .. } | ShownKind::Notice => String::new(),
    };
    format!(
        "<piton-message id=\"{}\" kind=\"{kind}\" from=\"{}\"{link}>\n{}{tail}\n</piton-message>",
        message.id,
        attribute(&message.from.name),
        message.text.trim_end()
    )
}

/// A name as an attribute value: quotes and angle brackets can't end the tag.
fn attribute(name: &str) -> String {
    name.replace('"', "'").replace(['<', '>'], "")
}

/// Two agents, in either order: the pair the loop limit counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Pair(Recipient, Recipient);

impl Pair {
    pub fn of(a: Recipient, b: Recipient) -> Pair {
        match a <= b {
            true => Pair(a, b),
            false => Pair(b, a),
        }
    }

    pub fn has(&self, side: Recipient) -> bool {
        self.0 == side || self.1 == side
    }
}

/// Whether a new message between two agents goes or waits for the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    Deliver,
    Hold,
}

/// The loop limit's counts: messages between each pair of agents since the user last sent either of them something.
/// Kept by the daemon until it restarts: a restart starts every count again.
#[derive(Debug, Default)]
pub struct Pairs(std::collections::HashMap<Pair, u32>);

impl Pairs {
    /// A message between `from` and `to`: counted, and held past the limit.
    pub fn admit(&mut self, from: Recipient, to: Recipient) -> Admission {
        let count = self.0.entry(Pair::of(from, to)).or_insert(0);
        *count += 1;
        match *count > LOOP_LIMIT {
            true => Admission::Hold,
            false => Admission::Deliver,
        }
    }

    /// The user sent `side` something: every count it's part of starts again.
    pub fn user_sent(&mut self, side: Recipient) {
        self.0.retain(|pair, _| !pair.has(side));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(n: u32) -> TrackerItem {
        TrackerItem {
            id: format!("github:o/r#{n}").parse().unwrap(),
            reference: Some(format!("#{n}")),
            title: format!("Item {n}"),
            url: Some(format!("https://github.com/o/r/issues/{n}")),
        }
    }

    #[test]
    fn a_parent_is_the_item_s_parent_entity_else_the_starting_manager() {
        assert_eq!(
            parent(Some(item(1)), StartedAs::Manager { chat: 9 }),
            Ok(ParentFound::Item { item: item(1) }),
            "the work's parent wins over who started it"
        );
        assert_eq!(
            parent(Some(item(1)), StartedAs::Agent),
            Ok(ParentFound::Item { item: item(1) })
        );
        assert_eq!(
            parent(None, StartedAs::Manager { chat: 9 }),
            Ok(ParentFound::StartedBy { chat: 9 })
        );
        assert_eq!(
            parent(None, StartedAs::Agent),
            Err(MessageRefusal::NoParent),
            "the project's chat and threads start work and forget it"
        );
        assert_eq!(parent(None, StartedAs::User), Err(MessageRefusal::NoParent));
    }

    #[test]
    fn agent_addresses_on_the_wire() {
        assert_eq!(AgentAddress::Chat { chat: 4 }.text(), "chat:4");
        assert_eq!(AgentAddress::Session { session: 87 }.text(), "session:87");
        for recipient in [Recipient::Chat { chat: 4 }, Recipient::Session { session: 87 }] {
            assert_eq!(Recipient::read(&recipient.text()), Some(recipient));
        }
        for other in ["project", "chat:", "session:x", "file:3", "session:-1"] {
            assert_eq!(Recipient::read(other), None, "{other}");
        }
        let wire: Address =
            serde_json::from_value(serde_json::json!({"kind": "agent", "agent": {"kind": "chat", "chat": 4}})).unwrap();
        assert_eq!(
            wire,
            Address::Agent {
                agent: AgentAddress::Chat { chat: 4 }
            }
        );
    }

    #[test]
    fn a_child_is_named_by_its_item_or_session() {
        let items = [
            ChildItem {
                item: item(12),
                kind: ChildKind::Task,
            },
            ChildItem {
                item: item(20),
                kind: ChildKind::Parent,
            },
            ChildItem {
                item: item(13),
                kind: ChildKind::Task,
            },
        ];
        let session = |key, n: Option<u32>, at| ChildSession {
            key,
            item: n.map(item),
            updated_at: at,
        };
        let sessions = [
            session(5, Some(12), 100),
            session(6, Some(12), 200),
            session(7, None, 50),
            session(8, Some(30), 10),
        ];
        let found = |wanted: Child| child(&wanted, &items, &sessions);
        assert_eq!(
            found(Child::Item { item: "#12".into() }),
            Ok(ChildFound::Session { key: 6 }),
            "the item's newest session"
        );
        assert_eq!(
            found(Child::Item {
                item: "https://github.com/o/r/issues/12".into()
            }),
            Ok(ChildFound::Session { key: 6 })
        );
        assert_eq!(
            found(Child::Item { item: "#20".into() }),
            Ok(ChildFound::ParentItem { item: item(20) }),
            "an Epic or parent Task: its chat"
        );
        assert_eq!(
            found(Child::Item { item: "#30".into() }),
            Ok(ChildFound::Session { key: 8 }),
            "a session the chat started, by its item"
        );
        assert!(
            matches!(
                found(Child::Item { item: "#13".into() }),
                Err(MessageRefusal::NoSuchChild { .. })
            ),
            "a planned Task with no session yet"
        );
        assert!(matches!(
            found(Child::Item { item: "#99".into() }),
            Err(MessageRefusal::NoSuchChild { .. })
        ));
        assert_eq!(found(Child::Session { session: 7 }), Ok(ChildFound::Session { key: 7 }));
        assert!(
            matches!(
                found(Child::Session { session: 40 }),
                Err(MessageRefusal::NoSuchChild { .. })
            ),
            "not one of the chat's"
        );
    }

    #[test]
    fn addresses_parse_strictly() {
        let parent: Address = serde_json::from_value(serde_json::json!({"kind": "parent"})).unwrap();
        assert_eq!(parent, Address::Parent);
        let child: Address =
            serde_json::from_value(serde_json::json!({"kind": "child", "child": {"kind": "session", "session": 4}}))
                .unwrap();
        assert_eq!(
            child,
            Address::Child {
                child: Child::Session { session: 4 }
            }
        );
        assert!(
            serde_json::from_value::<Address>(serde_json::json!({"kind": "session", "session": 4})).is_err(),
            "no address names an arbitrary session"
        );
    }

    fn message(id: MessageId, kind: MessageKind, sender: Sender) -> Message {
        Message {
            id,
            recipient: Recipient::Chat { chat: 1 },
            sender,
            from: "Task #12 Fix \"login\"".into(),
            kind,
            text: "done\n".into(),
            sent_at: 0,
            delivery: Delivery::Waiting,
        }
    }

    fn done() -> MessageKind {
        MessageKind::Notice {
            event: events::ChildEvent::Status {
                status: crate::relations::TrackerItemStatus::Lifecycle {
                    lifecycle: crate::relations::Lifecycle::Done,
                },
            },
        }
    }

    #[test]
    fn a_message_about_to_go_turns_an_idle_recipient_working() {
        let agent = Sender::Agent {
            session: 87,
            chat: None,
        };
        let held = Message {
            delivery: Delivery::Held,
            ..message(3, MessageKind::Message, agent.clone())
        };
        let handed = Message {
            delivery: Delivery::Handed,
            ..message(4, MessageKind::Question, agent.clone())
        };
        let delivered = Message {
            delivery: Delivery::Delivered { at: 1 },
            ..message(6, MessageKind::Message, agent.clone())
        };

        // A held message waits for the user.
        let held_only = Waiting::of(&[held.clone(), delivered]);
        assert_eq!(held_only, Waiting { total: 2, waking: 0 });
        assert_eq!(held_only.listed_status(SessionStatus::Idle), SessionStatus::Idle);
        // An agent's message or a notice waiting, or one handed to pi, wakes it.
        for waking in [
            message(5, MessageKind::Message, agent.clone()),
            message(7, done(), Sender::Daemon { about: 87 }),
            handed,
        ] {
            let waiting = Waiting::of(&[held.clone(), waking]);
            assert_eq!(waiting, Waiting { total: 2, waking: 1 });
            assert_eq!(waiting.listed_status(SessionStatus::Idle), SessionStatus::Working);
            assert_eq!(
                waiting.listed_status(SessionStatus::NeedsInput),
                SessionStatus::NeedsInput
            );
        }
    }

    #[test]
    fn delivery_moves_only_forward_and_back_to_waiting_when_lost() {
        use Delivery::*;
        use DeliveryEvent::*;
        assert_eq!(Waiting.after(HandOver), Ok(Handed));
        assert_eq!(Handed.after(Arrived { at: 5 }), Ok(Delivered { at: 5 }));
        assert_eq!(Handed.after(Lost), Ok(Waiting));
        assert_eq!(Held.after(Release), Ok(Waiting));
        assert_eq!(Waiting.after(Arrived { at: 1 }), Ok(Delivered { at: 1 }));
        assert!(Held.after(HandOver).is_err(), "a held message waits for the user");
        assert!(Handed.after(HandOver).is_err());
        assert!(Delivered { at: 1 }.after(HandOver).is_err());
        assert_eq!(Delivered { at: 1 }.after(Arrived { at: 2 }), Ok(Delivered { at: 1 }));
    }

    #[test]
    fn a_batch_frames_each_message_with_its_sender_and_how_to_answer() {
        let agent = Sender::Agent {
            session: 87,
            chat: None,
        };
        let batch = Batch::at(
            Moment::RunEnd,
            Reader::Other,
            &[
                message(41, MessageKind::Question, agent.clone()),
                Message {
                    sent_at: 1_700_000_000_000,
                    ..message(42, done(), Sender::Daemon { about: 87 })
                },
            ],
        )
        .unwrap();
        assert_eq!(batch.ids, vec![41, 42]);
        assert!(batch.text.starts_with(
            "<piton-message id=\"41\" kind=\"question\" from=\"Task #12 Fix 'login'\" session=\"87\">\ndone\n\nAnswer with reply_to_message id=41.\n</piton-message>"
        ));
        assert!(
            batch
                .text
                .contains("<piton-message id=\"42\" kind=\"notice\" from=\"Task #12 Fix 'login'\" session=\"87\">"),
            "a notice is from the child it's about"
        );
        assert_eq!(batch.details.ids(), vec![41, 42]);
        let json = serde_json::to_value(&batch.details).unwrap();
        assert_eq!(json["messages"][0]["kind"], "question");
        assert_eq!(json["messages"][0]["from"]["session"], 87);
        assert_eq!(json["messages"][1]["from"]["session"], 87);
        assert_eq!(json["messages"][1]["sent_at"], 1_700_000_000_000u64);
        let back: BatchDetails = serde_json::from_value(json).unwrap();
        assert_eq!(back, batch.details);
        // A batch kept from before `sent_at` still reads.
        let old: BatchDetails = serde_json::from_value(serde_json::json!({"messages": [
            {"id": 1, "kind": "notice", "from": {"name": "Piton"}, "text": "x"}
        ]}))
        .unwrap();
        assert_eq!(old.messages[0].sent_at, None);
    }

    #[test]
    fn notices_wait_for_the_run_s_end_unless_an_agent_s_message_goes() {
        let agent = Sender::Agent {
            session: 87,
            chat: None,
        };
        let notice = |id| message(id, done(), Sender::Daemon { about: 87 });
        let ids = |moment, messages: &[Message]| Batch::at(moment, Reader::Other, messages).map(|b| b.ids);
        assert_eq!(ids(Moment::BetweenTurns, &[notice(1), notice(2)]), None);
        assert_eq!(ids(Moment::RunEnd, &[notice(1), notice(2)]), Some(vec![1, 2]));
        for kind in [
            MessageKind::Message,
            MessageKind::Question,
            MessageKind::Reply { to: 7 },
        ] {
            assert_eq!(
                ids(
                    Moment::BetweenTurns,
                    &[notice(1), message(2, kind, agent.clone()), notice(3)]
                ),
                Some(vec![1, 2, 3]),
                "what waits goes together, in order"
            );
        }
        for moment in [Moment::BetweenTurns, Moment::RunEnd] {
            assert_eq!(ids(moment, &[]), None);
        }
    }

    #[test]
    fn a_parent_s_agent_is_reminded_how_to_reach_the_user_when_a_run_starts() {
        let from = Sender::Agent {
            session: 87,
            chat: None,
        };
        let messages = [message(1, MessageKind::Message, from)];
        let text = |moment, reader| Batch::at(moment, reader, &messages).unwrap().text;
        let plain = text(Moment::RunEnd, Reader::Other);
        assert_eq!(
            text(Moment::RunEnd, Reader::ParentChat),
            format!("{plain}\n\n{REMINDER}")
        );
        assert_eq!(text(Moment::BetweenTurns, Reader::ParentChat), plain);
    }

    #[test]
    fn a_reply_names_its_question() {
        let batch = Batch::at(
            Moment::BetweenTurns,
            Reader::Other,
            &[message(
                43,
                MessageKind::Reply { to: 41 },
                Sender::Agent {
                    session: 9,
                    chat: Some(2),
                },
            )],
        )
        .unwrap();
        assert!(batch.text.contains("kind=\"reply\" to=\"41\""));
        assert!(batch.text.contains("chat=\"2\""));
    }

    #[test]
    fn a_reply_goes_to_the_sender_s_chat_else_its_session() {
        assert_eq!(
            Sender::Agent {
                session: 3,
                chat: Some(7)
            }
            .recipient(),
            Some(Recipient::Chat { chat: 7 })
        );
        assert_eq!(
            Sender::Agent { session: 3, chat: None }.recipient(),
            Some(Recipient::Session { session: 3 })
        );
        assert_eq!(Sender::Daemon { about: 3 }.recipient(), None, "no one wrote a notice");
    }

    #[test]
    fn the_loop_limit_counts_each_pair_both_ways_until_the_user_sends() {
        let parent = Recipient::Chat { chat: 1 };
        let child = Recipient::Session { session: 5 };
        let other = Recipient::Session { session: 6 };
        let mut pairs = Pairs::default();
        for n in 0..LOOP_LIMIT {
            let (from, to) = match n % 2 {
                0 => (child, parent),
                _ => (parent, child),
            };
            assert_eq!(pairs.admit(from, to), Admission::Deliver, "message {n}");
        }
        assert_eq!(pairs.admit(child, parent), Admission::Hold);
        assert_eq!(
            pairs.admit(other, parent),
            Admission::Deliver,
            "another pair has its own count"
        );
        pairs.user_sent(child);
        assert_eq!(pairs.admit(parent, child), Admission::Deliver);
    }
}
