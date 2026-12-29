//! The session's queue: messages sent while the agent works, held by Piton instead of pi, so each can be shown, edited,
//! removed, or switched until it's handed over (`docs/design.md`, "The queue").
//!
//! The pi package's `queue` extension takes every queued message before pi queues it and sends it here; at each of pi's
//! boundaries (a turn ended, the run would stop, the run settled) it asks for the one message to hand pi, and pi
//! delivers that message at the same boundary. So a message is in exactly one place: here until it's handed over, pi's
//! after. Waiting steers merge into one message as they're queued ([`MessageQueue::merge_steers`]); follow-ups stay
//! separate and go one at a time. One message per hand-off means pi's own queue modes never apply and nothing handed over
//! stays in pi's queue.
//!
//! A steer open in the prompt box when a turn ends holds the agent there: the boundary waits ([`Next::WaitForEdit`]) until
//! the edit is done, so the next turn never starts without it.
//!
//! Each message's lifecycle is one state ([`Held`]): waiting, kept after an abort, open in the prompt box, or handed to
//! pi until pi delivers it. Every change goes through [`MessageQueue`]'s operations, which return typed errors
//! ([`QueueError`]) for a message that's gone or in the wrong state.

use serde::Serialize;
use serde_json::{Value, json};

use super::{
    message_text::{MessageText, WrittenReference, written_in},
    view::ImageId,
};
use crate::messages::Moment;

/// How a message is delivered: a steer at the next turn boundary, a follow-up when the run would stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    Steer,
    FollowUp,
}

impl Lane {
    /// pi's `deliverAs` (and `streamingBehavior`) for it.
    pub fn pi_name(self) -> &'static str {
        match self {
            Lane::Steer => "steer",
            Lane::FollowUp => "followUp",
        }
    }

    fn other(self) -> Lane {
        match self {
            Lane::Steer => Lane::FollowUp,
            Lane::FollowUp => Lane::Steer,
        }
    }
}

/// The daemon's id for a queued message, stable while it's queued.
pub type MessageId = u64;

/// One image of a queued message: pi's data, kept until it's handed over, and its id for `session.image`.
#[derive(Debug, Clone, PartialEq)]
pub struct QueuedImage {
    pub id: ImageId,
    pub mime_type: String,
    /// pi's base64 data.
    pub data: String,
}

impl QueuedImage {
    /// pi's image block.
    pub fn for_pi(&self) -> Value {
        json!({"type": "image", "data": self.data, "mimeType": self.mime_type})
    }
}

/// A prompt box's content: what one had before a queued message was loaded into it, put back when the edit ends.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BoxContent {
    pub text: MessageText,
    /// pi's image blocks (`{type, data, mimeType}`).
    pub images: Vec<Value>,
}

/// Where a queued message is in its lifecycle. It changes only through [`Held::after`].
#[derive(Debug, Clone, PartialEq)]
pub enum Held {
    /// Waiting for its boundary.
    Waiting,
    /// Kept after an abort: nothing sends it until the user does.
    Paused,
    /// Loaded into the session's prompt box: never handed over while it's there. `previous` is what the box had;
    /// `paused` whether it was kept after an abort (a cancelled edit leaves it so).
    Editing { previous: BoxContent, paused: bool },
    /// Given to pi at a boundary, until pi's next user message (the one it delivered).
    Handed,
}

/// What happens to one queued message.
#[derive(Debug, Clone, PartialEq)]
enum HeldEvent {
    /// Opened in the prompt box, which had `previous`.
    Edit { previous: BoxContent },
    /// The edit ends: cancelled, or sent as edited.
    EndEdit,
    /// The run was aborted: what waits is kept.
    Abort,
    /// Handed to pi at a boundary.
    HandOver,
    /// The user sends it now, while the agent works: it waits for the next boundary again.
    SendNow,
    /// The user sent something: what an abort kept goes at its boundary again.
    Resume,
}

/// Why a message's state doesn't take an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    BeingEdited,
    Sending,
    NotEditing,
    /// A paused message isn't handed over at a boundary.
    Paused,
}

impl Refusal {
    /// The error a client gets. (`Paused` comes only from a hand-off, which skips what can't go; a client never sees it.)
    fn for_message(self, message: MessageId) -> QueueError {
        match self {
            Refusal::BeingEdited => QueueError::BeingEdited { message },
            Refusal::Sending => QueueError::Sending { message },
            Refusal::NotEditing | Refusal::Paused => QueueError::NotEditing,
        }
    }
}

/// A message's next state, and, when an edit ended, what the prompt box had before it.
#[derive(Debug, Clone, PartialEq)]
struct Transition {
    next: Held,
    released: Option<BoxContent>,
}

impl Held {
    /// The state after `event`, or why this state doesn't take it.
    fn after(&self, event: HeldEvent) -> Result<Transition, Refusal> {
        let next = |next| Ok(Transition { next, released: None });
        match (self, event) {
            (Held::Waiting, HeldEvent::Edit { previous }) => next(Held::Editing {
                previous,
                paused: false,
            }),
            (Held::Paused, HeldEvent::Edit { previous }) => next(Held::Editing { previous, paused: true }),
            (Held::Editing { previous, paused }, HeldEvent::EndEdit) => Ok(Transition {
                next: match paused {
                    true => Held::Paused,
                    false => Held::Waiting,
                },
                released: Some(previous.clone()),
            }),
            (Held::Waiting, HeldEvent::Abort) => next(Held::Paused),
            // Open in the box during an abort: kept, paused, once the edit ends.
            (Held::Editing { previous, .. }, HeldEvent::Abort) => next(Held::Editing {
                previous: previous.clone(),
                paused: true,
            }),
            (Held::Paused | Held::Handed, HeldEvent::Abort) => next(self.clone()),
            (Held::Paused, HeldEvent::Resume) => next(Held::Waiting),
            (Held::Editing { previous, .. }, HeldEvent::Resume) => next(Held::Editing {
                previous: previous.clone(),
                paused: false,
            }),
            (Held::Waiting | Held::Handed, HeldEvent::Resume) => next(self.clone()),
            (Held::Waiting, HeldEvent::HandOver) => next(Held::Handed),
            (Held::Waiting | Held::Paused, HeldEvent::SendNow) => next(Held::Waiting),
            (Held::Waiting | Held::Paused, HeldEvent::EndEdit) => Err(Refusal::NotEditing),
            // Kept after an abort: only the user sends it.
            (Held::Paused, HeldEvent::HandOver) => Err(Refusal::Paused),
            (Held::Editing { .. }, HeldEvent::Edit { .. } | HeldEvent::HandOver | HeldEvent::SendNow) => {
                Err(Refusal::BeingEdited)
            }
            (Held::Handed, HeldEvent::Edit { .. } | HeldEvent::HandOver | HeldEvent::SendNow | HeldEvent::EndEdit) => {
                Err(Refusal::Sending)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct QueuedMessage {
    pub id: MessageId,
    /// The clients' ids of the sends it holds (`session.send`'s `message_id`), in order: those the view saw land here
    /// (`super::arrivals`). Several once steers merged.
    pub message_ids: Vec<String>,
    pub lane: Lane,
    pub text: String,
    pub images: Vec<QueuedImage>,
    pub held: Held,
}

impl QueuedMessage {
    /// A skill or prompt template, which pi expands only at a message's start: it's always sent alone.
    fn command(&self) -> bool {
        self.text.starts_with('/')
    }

    /// Whether the steer after this one joins it: both wait for the same boundary, and neither is a command.
    fn takes(&self, next: &QueuedMessage) -> bool {
        let together = match (&self.held, &next.held) {
            (Held::Waiting, Held::Waiting) | (Held::Paused, Held::Paused) => true,
            (Held::Waiting, Held::Paused | Held::Editing { .. } | Held::Handed)
            | (Held::Paused, Held::Waiting | Held::Editing { .. } | Held::Handed)
            | (
                Held::Editing { .. } | Held::Handed,
                Held::Waiting | Held::Paused | Held::Editing { .. } | Held::Handed,
            ) => false,
        };
        together && !self.command() && !next.command()
    }

    /// Joins `next` to this one: texts by a blank line (an image alone adds none), images and sends in order.
    fn merge(&mut self, next: QueuedMessage) {
        if !self.text.is_empty() && !next.text.is_empty() {
            self.text.push_str("\n\n");
        }
        self.text.push_str(&next.text);
        self.images.extend(next.images);
        self.message_ids.extend(next.message_ids);
    }

    fn content(&self) -> BoxContent {
        BoxContent {
            text: MessageText::read(&self.text),
            images: self.images_for_pi(),
        }
    }

    fn handover(&self) -> Handover {
        Handover {
            lane: self.lane,
            text: self.text.clone(),
            images: self.images_for_pi(),
        }
    }

    fn images_for_pi(&self) -> Vec<Value> {
        self.images.iter().map(QueuedImage::for_pi).collect()
    }
}

/// Why a queue operation didn't happen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum QueueError {
    /// The message isn't queued: the agent already took it, or it was removed.
    #[error("that message was already sent or removed")]
    AlreadySent { message: MessageId },
    /// The agent is taking the message at this boundary.
    #[error("the agent is taking that message now")]
    Sending { message: MessageId },
    /// The message is open in the prompt box: send or cancel that edit first.
    #[error("that message is being edited")]
    BeingEdited { message: MessageId },
    /// Another message is open in the prompt box: a session edits one at a time.
    #[error("another queued message is being edited")]
    OtherEditing { editing: MessageId },
    /// No message is open in the prompt box.
    #[error("no queued message is being edited")]
    NotEditing,
    /// Send Now while the agent works: the message goes at its boundary anyway.
    #[error("the agent is working: the message goes when its turn comes")]
    AgentWorking { message: MessageId },
}

/// One of pi's boundaries, as the extension reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Boundary {
    /// A turn ended: steers go.
    TurnEnd,
    /// The run would stop: steers, else one follow-up, continue it.
    AgentEnd,
    /// The run settled: the next message starts a run.
    Settled,
}

/// How the turn or run before a boundary ended, as the extension reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ended {
    /// A reply that ended normally (with or without tool calls).
    Normally,
    /// The user or an extension aborted it.
    Aborted,
    /// A provider error (a context overflow among them): pi may retry or compact.
    Error,
    /// The reply was cut off at its token limit.
    Length,
}

/// The one message handed to pi at a boundary: a steer (several, merged as they were queued) or a follow-up.
#[derive(Debug, Clone, PartialEq)]
pub struct Handover {
    pub lane: Lane,
    /// What pi gets.
    pub text: String,
    /// pi's image blocks.
    pub images: Vec<Value>,
}

/// What the queue has for a boundary.
#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    HandOver(Handover),
    /// A steer is open in the prompt box: the agent waits here until the edit is done, then the boundary is asked again.
    WaitForEdit,
    /// The user has nothing for it.
    Nothing,
}

/// What a sent prompt box does: an edit's message is saved in its place; a new one goes to pi.
#[derive(Debug, Clone, PartialEq)]
pub enum Sent {
    /// The prompt box held a queued message: it's saved as edited, in its place and lane, and the box gets back what it
    /// had (`previous`). While the agent is idle, the caller hands over what's next (`next` at `Settled`).
    Edited { previous: BoxContent },
    /// No message was being edited: the caller sends the box as a new message.
    New,
}

/// What becomes of a steer open in the prompt box once the edit is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SteerEdit {
    /// It goes at the next boundary: a turn's end waits for it.
    Goes,
    /// An abort kept it: it stays until the user sends something, so nothing waits for it.
    Kept,
}

/// The session's queue.
#[derive(Debug, Default)]
pub struct MessageQueue {
    /// In the order they were queued; each lane keeps its own order.
    messages: Vec<QueuedMessage>,
    next_id: MessageId,
    /// The sends of messages that left the queue without going to pi, until they're told (`take_dropped`).
    dropped: Vec<String>,
}

impl MessageQueue {
    /// A message pi would have queued: `images` are its images, each with the id the view serves it under, and
    /// `message_id` the client's send it came from, when the view knows it. A new message is a send: it resumes what an
    /// abort kept. A steer joins the one already waiting.
    pub fn add(&mut self, lane: Lane, text: String, images: Vec<QueuedImage>, message_id: Option<String>) {
        self.resume();
        self.next_id += 1;
        self.messages.push(QueuedMessage {
            id: self.next_id,
            message_ids: message_id.into_iter().collect(),
            lane,
            text,
            images,
            held: Held::Waiting,
        });
        self.merge_steers();
    }

    /// Joins each steer to the steer before it when they'd go together ([`QueuedMessage::takes`]), so a queued steer is
    /// always the message pi will get. Every operation that can make two steers neighbors ends with it. The merged message
    /// keeps the first one's id and place.
    fn merge_steers(&mut self) {
        let mut previous: Option<usize> = None;
        let mut at = 0;
        while at < self.messages.len() {
            match (self.messages[at].lane, previous) {
                (Lane::FollowUp, _) => at += 1,
                (Lane::Steer, Some(before)) if self.messages[before].takes(&self.messages[at]) => {
                    let next = self.messages.remove(at);
                    self.messages[before].merge(next);
                }
                (Lane::Steer, Some(_) | None) => {
                    previous = Some(at);
                    at += 1;
                }
            }
        }
    }

    pub fn messages(&self) -> &[QueuedMessage] {
        &self.messages
    }

    pub fn image(&self, id: ImageId) -> Option<&QueuedImage> {
        self.messages.iter().flat_map(|m| &m.images).find(|i| i.id == id)
    }

    fn position(&self, id: MessageId) -> Result<usize, QueueError> {
        self.messages
            .iter()
            .position(|m| m.id == id)
            .ok_or(QueueError::AlreadySent { message: id })
    }

    /// Where the message is, when the user may change it: queued, not with pi, not open in the box.
    fn changeable(&self, id: MessageId) -> Result<usize, QueueError> {
        let at = self.position(id)?;
        match self.messages[at].held {
            Held::Waiting | Held::Paused => Ok(at),
            Held::Editing { .. } => Err(QueueError::BeingEdited { message: id }),
            Held::Handed => Err(QueueError::Sending { message: id }),
        }
    }

    /// Applies `event` to the message at `at`: its next state, and what the box had when an edit ended.
    fn apply(&mut self, at: usize, event: HeldEvent) -> Result<Option<BoxContent>, QueueError> {
        let message = &mut self.messages[at];
        let Transition { next, released } = message.held.after(event).map_err(|r| r.for_message(message.id))?;
        message.held = next;
        Ok(released)
    }

    /// A user's send releases what an abort kept: the waiting messages go at their boundaries again.
    pub fn resume(&mut self) {
        for at in 0..self.messages.len() {
            let _ = self.apply(at, HeldEvent::Resume);
        }
    }

    /// The run was aborted: every waiting message is kept, paused, until the user sends something.
    pub fn abort(&mut self) {
        for at in 0..self.messages.len() {
            let _ = self.apply(at, HeldEvent::Abort);
        }
    }

    /// The message at `at` leaves without going to pi.
    fn drop_message(&mut self, at: usize) {
        let message = self.messages.remove(at);
        self.dropped.extend(message.message_ids);
    }

    /// The sends whose messages left the queue without going to pi, since last asked.
    pub fn take_dropped(&mut self) -> Vec<String> {
        std::mem::take(&mut self.dropped)
    }

    /// pi ended: everything it wasn't handed is gone, and these were its sends.
    pub fn abandon(&mut self) -> Vec<String> {
        for message in std::mem::take(&mut self.messages) {
            match message.held {
                Held::Waiting | Held::Paused | Held::Editing { .. } => self.dropped.extend(message.message_ids),
                Held::Handed => {}
            }
        }
        self.take_dropped()
    }

    pub fn remove(&mut self, id: MessageId) -> Result<(), QueueError> {
        let at = self.changeable(id)?;
        self.drop_message(at);
        self.merge_steers();
        Ok(())
    }

    /// Moves a message to the other lane, at that lane's end; a new steer joins the one waiting there.
    pub fn switch(&mut self, id: MessageId) -> Result<Lane, QueueError> {
        let at = self.changeable(id)?;
        let mut message = self.messages.remove(at);
        message.lane = message.lane.other();
        let lane = message.lane;
        self.messages.push(message);
        self.merge_steers();
        Ok(lane)
    }

    /// Opens a message in the prompt box, which had `previous`: held there until the edit ends. Returns its content.
    pub fn edit(&mut self, id: MessageId, previous: BoxContent) -> Result<BoxContent, QueueError> {
        if let Some(editing) = self.editing().filter(|&editing| editing != id) {
            return Err(QueueError::OtherEditing { editing });
        }
        let at = self.position(id)?;
        self.apply(at, HeldEvent::Edit { previous })?;
        Ok(self.messages[at].content())
    }

    /// The message open in the prompt box, when one is.
    pub fn editing(&self) -> Option<MessageId> {
        self.messages
            .iter()
            .find(|m| matches!(m.held, Held::Editing { .. }))
            .map(|m| m.id)
    }

    /// Cancels the edit: the message stays as it was, in its place, and the box gets back what it had. The caller hands
    /// over what's next: at the boundary that waited for the edit, or, while the agent is idle, at `Settled`.
    pub fn cancel_edit(&mut self) -> Result<BoxContent, QueueError> {
        let id = self.editing().ok_or(QueueError::NotEditing)?;
        let at = self.position(id)?;
        let previous = self.apply(at, HeldEvent::EndEdit)?.unwrap_or_default();
        self.merge_steers();
        Ok(previous)
    }

    /// The prompt box was sent with `content`. When it held a queued message, that message is saved as edited, in its
    /// place and lane (`switch` changes the lane); edited to nothing, it's removed. Steers that waited for the edit join
    /// it. Saving isn't a send: what an abort kept stays kept. Otherwise it's a new message, which resumes what an abort kept. `image_id` numbers images new
    /// in the edit.
    pub fn send(&mut self, content: BoxContent, image_id: impl FnMut() -> ImageId) -> Sent {
        let Some(at) = self.editing().and_then(|id| self.position(id).ok()) else {
            self.resume();
            return Sent::New;
        };
        let previous = match self.apply(at, HeldEvent::EndEdit) {
            Ok(previous) => previous.unwrap_or_default(),
            Err(_) => {
                self.resume();
                return Sent::New;
            }
        };
        if content.text.is_blank() && content.images.is_empty() {
            self.drop_message(at);
            self.merge_steers();
            return Sent::Edited { previous };
        }
        let message = &mut self.messages[at];
        // Its images as sent: the ones it kept keep their ids; new ones get theirs now.
        message.images = images_of(&content.images, &message.images, image_id);
        message.text = content.text.written();
        self.merge_steers();
        Sent::Edited { previous }
    }

    /// The user sends a queued message now; like any send, it resumes what an abort kept.
    /// Only while the agent is idle: it leaves the queue, and the caller starts a run with it. While the agent works it
    /// couldn't go any sooner than its boundary, so it's refused.
    pub fn send_now(&mut self, id: MessageId, working: bool) -> Result<Handover, QueueError> {
        let at = self.position(id)?;
        if working {
            return Err(QueueError::AgentWorking { message: id });
        }
        self.apply(at, HeldEvent::SendNow)?;
        self.resume();
        let message = self.messages.remove(at);
        self.merge_steers();
        Ok(message.handover())
    }

    /// pi reached `boundary` after a turn or run that `ended` so: the one message to hand it, if any.
    ///
    /// The first steer goes (the ones queued together are merged already; one after a `/` command waits for the next
    /// boundary). While a steer is being edited, a turn's end waits for it, with every other steer: handing one over would
    /// start the next turn without the edit. When the run would stop, the steer, else the first follow-up. After an error
    /// pi may retry or a cut-off reply, nothing until the run settles: pi's own recovery comes first. After an abort,
    /// nothing: the waiting messages are kept, paused, until the user sends them.
    pub fn next(&mut self, boundary: Boundary, ended: Ended) -> Next {
        if boundary == Boundary::Settled {
            // A hand-off pi never delivered (an abort right after it): it's pi's now, and it runs with pi's next run.
            self.messages.retain(|m| m.held != Held::Handed);
        }
        match (ended, boundary) {
            (Ended::Aborted, _) => {
                self.abort();
                return Next::Nothing;
            }
            (Ended::Error | Ended::Length, Boundary::TurnEnd | Boundary::AgentEnd) => return Next::Nothing,
            (Ended::Normally, _) | (Ended::Error | Ended::Length, Boundary::Settled) => {}
        }
        if self.messages.iter().any(|m| m.held == Held::Handed) {
            // pi hasn't delivered the last one yet.
            return Next::Nothing;
        }
        let handover = match (self.steer_edit(), boundary) {
            (Some(SteerEdit::Goes), Boundary::TurnEnd) => return Next::WaitForEdit,
            (Some(SteerEdit::Kept) | None, Boundary::TurnEnd) => self.take_steer(),
            // No turn follows by itself, so nothing waits. Steers go before follow-ups: a steer being edited holds them.
            (Some(SteerEdit::Goes | SteerEdit::Kept), Boundary::AgentEnd | Boundary::Settled) => self.take_steer(),
            (None, Boundary::AgentEnd | Boundary::Settled) => self.take_steer().or_else(|| self.take_follow_up()),
        };
        match handover {
            Some(handover) => Next::HandOver(handover),
            None => Next::Nothing,
        }
    }

    /// The moment `boundary` is for messages from other agents, after a turn or run that `ended` so, when the user's own
    /// queue had nothing to hand over there; none when they don't go. Between turns they go once no steer waits, is
    /// open in the prompt box, or is with pi: the user's follow-ups are for the run's end and hold nothing back before
    /// it. When the run would stop or has settled, they go after the follow-ups too. Never after an abort (the user
    /// stopped the agent: the next thing it hears is the user's) or before pi's own recovery from an error.
    pub fn agent_messages_go(&self, boundary: Boundary, ended: Ended) -> Option<Moment> {
        let moment = match (boundary, ended) {
            (_, Ended::Aborted) => return None,
            (Boundary::TurnEnd | Boundary::AgentEnd, Ended::Error | Ended::Length) => return None,
            (Boundary::TurnEnd, Ended::Normally) => Moment::BetweenTurns,
            (Boundary::AgentEnd, Ended::Normally)
            | (Boundary::Settled, Ended::Normally | Ended::Error | Ended::Length) => Moment::RunEnd,
        };
        let free = self.messages.iter().all(|m| match (&m.held, m.lane, moment) {
            // Paused messages wait for the user, who resumes them by sending: they hold nothing else back.
            (Held::Paused, Lane::Steer | Lane::FollowUp, Moment::BetweenTurns | Moment::RunEnd) => true,
            (Held::Waiting | Held::Editing { .. }, Lane::FollowUp, Moment::BetweenTurns) => true,
            (Held::Waiting | Held::Editing { .. }, Lane::Steer, Moment::BetweenTurns)
            | (Held::Waiting | Held::Editing { .. }, Lane::Steer | Lane::FollowUp, Moment::RunEnd)
            | (Held::Handed, Lane::Steer | Lane::FollowUp, Moment::BetweenTurns | Moment::RunEnd) => false,
        });
        free.then_some(moment)
    }

    /// The steer open in the prompt box, when one is, by what happens to it once the edit is done.
    fn steer_edit(&self) -> Option<SteerEdit> {
        self.messages.iter().find_map(|m| match (m.lane, &m.held) {
            (Lane::Steer, Held::Editing { paused: false, .. }) => Some(SteerEdit::Goes),
            (Lane::Steer, Held::Editing { paused: true, .. }) => Some(SteerEdit::Kept),
            (Lane::Steer, Held::Waiting | Held::Paused | Held::Handed)
            | (Lane::FollowUp, Held::Waiting | Held::Paused | Held::Editing { .. } | Held::Handed) => None,
        })
    }

    /// The first waiting steer, unless one before it is open in the prompt box.
    fn take_steer(&mut self) -> Option<Handover> {
        self.take_first(Lane::Steer)
    }

    /// The first waiting follow-up, unless one before it is open in the prompt box.
    fn take_follow_up(&mut self) -> Option<Handover> {
        self.take_first(Lane::FollowUp)
    }

    /// The first message of `lane` that isn't kept after an abort, handed over when it's waiting: nothing overtakes the
    /// one being edited.
    fn take_first(&mut self, lane: Lane) -> Option<Handover> {
        let at = self
            .messages
            .iter()
            .position(|m| m.lane == lane && matches!(m.held, Held::Waiting | Held::Editing { .. }))?;
        if self.messages[at].held != Held::Waiting {
            return None;
        }
        self.apply(at, HeldEvent::HandOver).ok()?;
        Some(self.messages[at].handover())
    }

    /// pi started a user message with `text`: when it's the hand-off, that's delivered and leaves the queue. Returns how
    /// it was queued. The hand-off's text is the message's, or its start when pi appended image hints after a blank line;
    /// a `/` command's is expanded, so any message matches it. A prompt that starts its own run (sent while idle) isn't
    /// the hand-off and leaves it waiting.
    pub fn delivered(&mut self, text: &str) -> Option<Lane> {
        let at = self.messages.iter().position(|m| m.held == Held::Handed)?;
        if !matches_sent(&self.messages[at].text, text) {
            return None;
        }
        Some(self.messages.remove(at).lane)
    }

    /// An attached client's `clear_queue` (pi.nvim's): every message Piton holds leaves the queue, by lane, as pi's
    /// response lists them. One with pi or open in the prompt box stays.
    pub fn clear(&mut self) -> Value {
        let mut steering = Vec::new();
        let mut follow_up = Vec::new();
        let dropped = &mut self.dropped;
        self.messages.retain(|m| match m.held {
            Held::Waiting | Held::Paused => {
                dropped.extend(m.message_ids.iter().cloned());
                match m.lane {
                    Lane::Steer => steering.push(m.text.clone()),
                    Lane::FollowUp => follow_up.push(m.text.clone()),
                }
                false
            }
            Held::Editing { .. } | Held::Handed => true,
        });
        json!({"steering": steering, "followUp": follow_up})
    }

    /// The queue as the view state shows it.
    /// `working`: the agent is working, so no message can be sent now.
    pub fn state(&self, working: bool) -> QueueState {
        QueueState {
            messages: self
                .messages
                .iter()
                .map(|m| QueueEntry {
                    id: m.id,
                    message_ids: m.message_ids.clone(),
                    lane: m.lane,
                    text: m.text.clone(),
                    references: written_in(&m.text),
                    images: m
                        .images
                        .iter()
                        .map(|i| QueueImage {
                            image: i.id,
                            mime_type: i.mime_type.clone(),
                        })
                        .collect(),
                    state: match m.held {
                        Held::Waiting => EntryState::Waiting,
                        Held::Paused => EntryState::Paused,
                        Held::Editing { .. } => EntryState::Editing,
                        Held::Handed => EntryState::Sending,
                    },
                    sendable: !working && m.held.after(HeldEvent::SendNow).is_ok(),
                })
                .collect(),
        }
    }

    /// The queue as pi's `queue_update` lists it, for attached clients (pi.nvim): the messages Piton still holds.
    pub fn pi_record(&self) -> Value {
        let texts = |lane: Lane| -> Vec<&str> {
            self.messages
                .iter()
                .filter(|m| m.lane == lane && m.held != Held::Handed)
                .map(|m| m.text.as_str())
                .collect()
        };
        json!({"type": "queue_update", "steering": texts(Lane::Steer), "followUp": texts(Lane::FollowUp)})
    }
}

/// Whether pi's user message `delivered` (as the user typed it) is the message sent as `sent`: the same text, the text
/// followed by pi's image hints after a blank line, or anything for a `/` command, which pi expands.
pub fn matches_sent(sent: &str, delivered: &str) -> bool {
    delivered == sent
        || delivered
            .strip_prefix(sent)
            .is_some_and(|rest| rest.starts_with("\n\n"))
        || sent.starts_with('/')
}

/// An edit's images as `QueuedImage`s: one the message already had (the same data) keeps its id; a new one gets one from
/// `image_id`.
fn images_of(blocks: &[Value], kept: &[QueuedImage], mut image_id: impl FnMut() -> ImageId) -> Vec<QueuedImage> {
    blocks
        .iter()
        .filter_map(|block| {
            let data = block.get("data")?.as_str()?;
            let mime_type = block.get("mimeType")?.as_str()?;
            let id = match kept.iter().find(|i| i.data == data) {
                Some(kept) => kept.id,
                None => image_id(),
            };
            Some(QueuedImage {
                id,
                mime_type: mime_type.to_string(),
                data: data.to_string(),
            })
        })
        .collect()
}

/// The queue in the view state.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct QueueState {
    pub messages: Vec<QueueEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QueueEntry {
    pub id: MessageId,
    /// The clients' ids of the sends it holds (`QueuedMessage::message_ids`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub message_ids: Vec<String>,
    pub lane: Lane,
    pub text: String,
    /// The references in `text`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<WrittenReference>,
    pub images: Vec<QueueImage>,
    pub state: EntryState,
    /// Whether Send Now applies: the agent is idle and the message is waiting or kept after an abort.
    pub sendable: bool,
}

/// An image reference, as items carry them: fetched with `session.image`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QueueImage {
    pub image: ImageId,
    pub mime_type: String,
}

/// Where a queued message is, for the apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryState {
    /// Waiting for its boundary: editable.
    Waiting,
    /// Kept after an abort until the user sends it: editable.
    Paused,
    /// Open in the prompt box.
    Editing,
    /// Given to the agent: it's being delivered.
    Sending,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(messages: &[(Lane, &str)]) -> MessageQueue {
        let mut q = MessageQueue::default();
        for (lane, text) in messages {
            q.add(*lane, text.to_string(), Vec::new(), None);
        }
        q
    }

    fn listed(q: &MessageQueue) -> Vec<(Lane, String, EntryState)> {
        q.state(false)
            .messages
            .into_iter()
            .map(|m| (m.lane, m.text, m.state))
            .collect()
    }

    fn handed(next: Next) -> Option<Handover> {
        match next {
            Next::HandOver(handover) => Some(handover),
            Next::WaitForEdit | Next::Nothing => None,
        }
    }

    fn text(next: Next) -> Option<String> {
        handed(next).map(|h| h.text)
    }

    fn id_of(q: &MessageQueue, text: &str) -> MessageId {
        q.messages().iter().find(|m| m.text == text).unwrap().id
    }

    fn content(text: &str) -> BoxContent {
        BoxContent {
            text: MessageText::read(text),
            images: Vec::new(),
        }
    }

    #[test]
    fn a_steer_goes_at_a_turn_and_follow_ups_one_at_a_time() {
        let mut q = queue(&[
            (Lane::Steer, "a"),
            (Lane::FollowUp, "f1"),
            (Lane::Steer, "b"),
            (Lane::FollowUp, "f2"),
        ]);
        let steers = handed(q.next(Boundary::TurnEnd, Ended::Normally)).unwrap();
        assert_eq!((steers.lane, steers.text.as_str()), (Lane::Steer, "a\n\nb"));
        assert_eq!(
            q.next(Boundary::TurnEnd, Ended::Normally),
            Next::Nothing,
            "one hand-off at a time"
        );
        assert_eq!(
            q.delivered("unrelated"),
            None,
            "another user message isn't the hand-off"
        );
        assert_eq!(q.delivered("a\n\nb"), Some(Lane::Steer));
        assert_eq!(
            q.next(Boundary::TurnEnd, Ended::Normally),
            Next::Nothing,
            "follow-ups wait for the run's end"
        );
        let first = handed(q.next(Boundary::AgentEnd, Ended::Normally)).unwrap();
        assert_eq!((first.lane, first.text.as_str()), (Lane::FollowUp, "f1"));
        assert_eq!(
            q.delivered("f1\n\n[image resized]"),
            Some(Lane::FollowUp),
            "pi's image hints follow a blank line"
        );
        assert_eq!(text(q.next(Boundary::Settled, Ended::Normally)).as_deref(), Some("f2"));
        q.delivered("f2");
        assert!(q.messages().is_empty());
        assert_eq!(q.delivered("f2"), None, "nothing handed");
    }

    #[test]
    fn a_command_steer_goes_alone() {
        let mut q = queue(&[(Lane::Steer, "a"), (Lane::Steer, "/skill:x go"), (Lane::Steer, "b")]);
        for expected in ["a", "/skill:x go", "b"] {
            assert_eq!(
                text(q.next(Boundary::TurnEnd, Ended::Normally)).as_deref(),
                Some(expected)
            );
            // pi expands a command: whatever it delivers is the hand-off.
            let delivered = match expected.starts_with('/') {
                true => "the skill's text",
                false => expected,
            };
            assert_eq!(q.delivered(delivered), Some(Lane::Steer));
        }
    }

    /// The box shows a queued reference as one, and what's sent from it is queued as the agent gets it.
    #[test]
    fn references_open_for_editing_and_queue_as_text() {
        let mut q = queue(&[(Lane::FollowUp, "see [file: src/a.rs]")]);
        let id = q.messages()[0].id;
        assert_eq!(q.state(true).messages[0].references.len(), 1);
        let opened = q.edit(id, content("")).unwrap();
        assert_eq!(opened.text.shown(), "see src/a.rs");
        q.send(content("and [file: b/c/d.rs]"), || 1);
        assert_eq!(
            text(q.next(Boundary::Settled, Ended::Normally)).as_deref(),
            Some("and [file: b/c/d.rs]")
        );
    }

    #[test]
    fn images_merge_in_order() {
        let mut q = MessageQueue::default();
        let image = |id| QueuedImage {
            id,
            mime_type: "image/png".into(),
            data: format!("d{id}"),
        };
        q.add(Lane::Steer, "a".into(), vec![image(1)], None);
        q.add(Lane::Steer, String::new(), vec![image(2)], None);
        let handover = handed(q.next(Boundary::TurnEnd, Ended::Normally)).unwrap();
        assert_eq!(handover.text, "a", "an image-only steer adds no text");
        let data: Vec<&str> = handover.images.iter().map(|i| i["data"].as_str().unwrap()).collect();
        assert_eq!(data, ["d1", "d2"]);
        assert_eq!(q.image(2).unwrap().data, "d2", "served until delivered");
    }

    #[test]
    fn recovery_comes_before_the_queue() {
        let mut q = queue(&[(Lane::Steer, "s"), (Lane::FollowUp, "f")]);
        for ended in [Ended::Error, Ended::Length] {
            assert_eq!(q.next(Boundary::TurnEnd, ended), Next::Nothing);
            assert_eq!(q.next(Boundary::AgentEnd, ended), Next::Nothing);
        }
        assert_eq!(text(q.next(Boundary::Settled, Ended::Error)).as_deref(), Some("s"));
    }

    /// Agent messages go at every boundary the user's queue leaves free, never after an abort or before pi's recovery.
    #[test]
    fn agent_messages_go_at_each_boundary_unless_stopped_or_recovering() {
        let empty = MessageQueue::default();
        for (boundary, ended, moment) in [
            (Boundary::TurnEnd, Ended::Normally, Some(Moment::BetweenTurns)),
            (Boundary::AgentEnd, Ended::Normally, Some(Moment::RunEnd)),
            (Boundary::Settled, Ended::Normally, Some(Moment::RunEnd)),
            // pi may retry or compact until the run settles.
            (Boundary::TurnEnd, Ended::Error, None),
            (Boundary::TurnEnd, Ended::Length, None),
            (Boundary::AgentEnd, Ended::Error, None),
            (Boundary::AgentEnd, Ended::Length, None),
            (Boundary::Settled, Ended::Error, Some(Moment::RunEnd)),
            (Boundary::Settled, Ended::Length, Some(Moment::RunEnd)),
            // The user stopped it.
            (Boundary::TurnEnd, Ended::Aborted, None),
            (Boundary::AgentEnd, Ended::Aborted, None),
            (Boundary::Settled, Ended::Aborted, None),
        ] {
            assert_eq!(
                empty.agent_messages_go(boundary, ended),
                moment,
                "{boundary:?} {ended:?}"
            );
        }
    }

    #[test]
    fn the_user_s_steers_go_before_agent_messages_between_turns_and_follow_ups_only_at_the_run_s_end() {
        let between = |q: &MessageQueue| q.agent_messages_go(Boundary::TurnEnd, Ended::Normally);
        let at_end = |q: &MessageQueue| q.agent_messages_go(Boundary::AgentEnd, Ended::Normally);
        let mut q = queue(&[(Lane::Steer, "s")]);
        let s = q.messages()[0].id;
        assert_eq!(between(&q), None, "a waiting steer first");
        q.edit(s, content("")).unwrap();
        assert_eq!(between(&q), None, "one open for editing isn't overtaken");
        q.cancel_edit().unwrap();
        q.next(Boundary::TurnEnd, Ended::Normally);
        assert_eq!(between(&q), None, "with pi");
        q.delivered("s");
        assert_eq!(between(&q), Some(Moment::BetweenTurns));

        let mut q = queue(&[(Lane::FollowUp, "f")]);
        let f = q.messages()[0].id;
        assert_eq!(
            between(&q),
            Some(Moment::BetweenTurns),
            "a follow-up is for the run's end"
        );
        assert_eq!(at_end(&q), None, "where it goes first");
        q.edit(f, content("")).unwrap();
        assert_eq!(between(&q), Some(Moment::BetweenTurns));
        assert_eq!(at_end(&q), None);
        q.cancel_edit().unwrap();
        q.next(Boundary::AgentEnd, Ended::Normally);
        assert_eq!((between(&q), at_end(&q)), (None, None), "with pi");
        q.delivered("f");
        assert_eq!(at_end(&q), Some(Moment::RunEnd));

        let mut paused = queue(&[(Lane::Steer, "s"), (Lane::FollowUp, "f")]);
        paused.next(Boundary::Settled, Ended::Aborted);
        assert_eq!(
            (between(&paused), at_end(&paused)),
            (Some(Moment::BetweenTurns), Some(Moment::RunEnd)),
            "what an abort kept waits for the user, not the agents"
        );
    }

    #[test]
    fn an_abort_keeps_everything_until_the_user_sends_it() {
        let mut q = queue(&[(Lane::Steer, "s"), (Lane::FollowUp, "f")]);
        assert_eq!(q.next(Boundary::TurnEnd, Ended::Aborted), Next::Nothing);
        assert_eq!(
            q.next(Boundary::Settled, Ended::Normally),
            Next::Nothing,
            "nothing goes by itself"
        );
        assert_eq!(
            listed(&q),
            [
                (Lane::Steer, "s".into(), EntryState::Paused),
                (Lane::FollowUp, "f".into(), EntryState::Paused)
            ]
        );
        // The user sends a paused one while idle: out of the queue, to start a run; the rest wait for their boundaries
        // again.
        let f = q.messages()[1].id;
        assert!(q.state(false).messages.iter().all(|m| m.sendable));
        assert_eq!(q.send_now(f, false).unwrap().text, "f");
        assert_eq!(q.remove(f), Err(QueueError::AlreadySent { message: f }));
        assert_eq!(listed(&q), [(Lane::Steer, "s".into(), EntryState::Waiting)]);
    }

    #[test]
    fn a_new_message_resumes_what_an_abort_kept() {
        let mut q = queue(&[(Lane::FollowUp, "f"), (Lane::FollowUp, "g")]);
        q.next(Boundary::Settled, Ended::Aborted);
        // Queued after the abort (the user sent while a new run works).
        q.add(Lane::FollowUp, "later".into(), Vec::new(), None);
        assert!(listed(&q).iter().all(|(_, _, state)| *state == EntryState::Waiting));
        assert_eq!(text(q.next(Boundary::AgentEnd, Ended::Normally)).as_deref(), Some("f"));
        // A prompt sent while idle (not queued): its send resumes them too.
        let mut q = queue(&[(Lane::Steer, "s")]);
        q.next(Boundary::Settled, Ended::Aborted);
        assert_eq!(q.send(content("new"), || 1), Sent::New);
        assert_eq!(listed(&q)[0].2, EntryState::Waiting);
    }

    #[test]
    fn a_hand_off_pi_never_delivered_is_pis_after_the_run() {
        let mut q = queue(&[(Lane::Steer, "s")]);
        q.next(Boundary::TurnEnd, Ended::Normally);
        let s = q.messages()[0].id;
        assert_eq!(q.remove(s), Err(QueueError::Sending { message: s }));
        q.next(Boundary::Settled, Ended::Aborted);
        assert!(q.messages().is_empty());
    }

    #[test]
    fn send_now_only_while_idle() {
        let mut q = queue(&[(Lane::Steer, "s"), (Lane::FollowUp, "f")]);
        let f = q.messages()[1].id;
        assert!(
            q.state(true).messages.iter().all(|m| !m.sendable),
            "nothing goes sooner while it works"
        );
        assert_eq!(q.send_now(f, true), Err(QueueError::AgentWorking { message: f }));
        assert_eq!(listed(&q).len(), 2, "unchanged");
        // Open in the box, or with pi: not sendable even when idle.
        q.edit(f, content("")).unwrap();
        assert_eq!(
            q.state(false).messages.iter().map(|m| m.sendable).collect::<Vec<_>>(),
            [true, false]
        );
    }

    #[test]
    fn an_edit_holds_its_lane_and_gives_back_the_box() {
        let mut q = queue(&[
            (Lane::FollowUp, "one"),
            (Lane::FollowUp, "two"),
            (Lane::FollowUp, "three"),
        ]);
        let [one, two] = [0, 1].map(|i| q.messages()[i].id);
        assert_eq!(q.edit(two, content("typing")), Ok(content("two")));
        assert_eq!(q.edit(one, content("")), Err(QueueError::OtherEditing { editing: two }));
        assert_eq!(q.remove(two), Err(QueueError::BeingEdited { message: two }));
        // What's before it goes; it and what's after it wait.
        assert_eq!(
            text(q.next(Boundary::AgentEnd, Ended::Normally)).as_deref(),
            Some("one")
        );
        q.delivered("one");
        assert_eq!(
            q.next(Boundary::AgentEnd, Ended::Normally),
            Next::Nothing,
            "three never overtakes two"
        );
        assert_eq!(q.remove(one), Err(QueueError::AlreadySent { message: one }));
        // Saved: in its place and lane, and the box gets back what it had.
        assert_eq!(
            q.send(content("two!"), || 1),
            Sent::Edited {
                previous: content("typing")
            }
        );
        assert_eq!(
            listed(&q),
            [
                (Lane::FollowUp, "two!".into(), EntryState::Waiting),
                (Lane::FollowUp, "three".into(), EntryState::Waiting)
            ]
        );
        assert_eq!(q.send(content("new"), || 1), Sent::New, "nothing open: a new message");
        for expected in ["two!", "three"] {
            assert_eq!(
                text(q.next(Boundary::AgentEnd, Ended::Normally)).as_deref(),
                Some(expected)
            );
            q.delivered(expected);
        }
        // Edited to nothing: removed.
        q.add(Lane::FollowUp, "four".into(), Vec::new(), None);
        q.edit(id_of(&q, "four"), content("")).unwrap();
        q.send(content("  "), || 1);
        assert!(q.messages().is_empty());
        // Cancelled: unchanged, in place.
        q.add(Lane::FollowUp, "five".into(), Vec::new(), None);
        q.edit(id_of(&q, "five"), content("")).unwrap();
        assert_eq!(q.cancel_edit(), Ok(content("")));
        assert_eq!(q.cancel_edit(), Err(QueueError::NotEditing));
        assert_eq!(listed(&q), [(Lane::FollowUp, "five".into(), EntryState::Waiting)]);
        // Ended while idle: the caller hands over what's next, which is it.
        assert_eq!(
            text(q.next(Boundary::Settled, Ended::Normally)).as_deref(),
            Some("five")
        );
    }

    #[test]
    fn a_steer_being_edited_holds_the_follow_ups_and_a_follow_up_holds_only_its_lane() {
        let mut q = queue(&[(Lane::Steer, "s"), (Lane::FollowUp, "f1"), (Lane::FollowUp, "f2")]);
        let [s, f1, _] = [0, 1, 2].map(|i| q.messages()[i].id);
        q.edit(s, content("")).unwrap();
        assert_eq!(
            q.next(Boundary::AgentEnd, Ended::Normally),
            Next::Nothing,
            "steers go before follow-ups"
        );
        q.cancel_edit().unwrap();
        q.edit(f1, content("")).unwrap();
        assert_eq!(text(q.next(Boundary::TurnEnd, Ended::Normally)).as_deref(), Some("s"));
        q.delivered("s");
        assert_eq!(
            q.next(Boundary::AgentEnd, Ended::Normally),
            Next::Nothing,
            "f2 never overtakes f1"
        );
    }

    #[test]
    fn a_turn_s_end_waits_for_a_steer_being_edited() {
        let mut q = queue(&[(Lane::Steer, "first"), (Lane::Steer, "/skill:x"), (Lane::Steer, "last")]);
        q.edit(id_of(&q, "last"), content("")).unwrap();
        assert_eq!(
            q.next(Boundary::TurnEnd, Ended::Normally),
            Next::WaitForEdit,
            "the steers before it wait too: one would start a turn"
        );
        for ended in [Ended::Error, Ended::Length] {
            assert_eq!(q.next(Boundary::TurnEnd, ended), Next::Nothing, "pi's recovery first");
        }
        q.send(content("last!"), || 1);
        for (expected, delivered) in [("first", "first"), ("/skill:x", "the skill"), ("last!", "last!")] {
            assert_eq!(
                text(q.next(Boundary::TurnEnd, Ended::Normally)).as_deref(),
                Some(expected)
            );
            q.delivered(delivered);
        }

        // Cancelled: the original goes. Saved empty: nothing does.
        let mut q = queue(&[(Lane::Steer, "s")]);
        q.edit(id_of(&q, "s"), content("")).unwrap();
        q.cancel_edit().unwrap();
        assert_eq!(text(q.next(Boundary::TurnEnd, Ended::Normally)).as_deref(), Some("s"));
        let mut q = queue(&[(Lane::Steer, "s")]);
        q.edit(id_of(&q, "s"), content("")).unwrap();
        q.send(content(""), || 1);
        assert_eq!(q.next(Boundary::TurnEnd, Ended::Normally), Next::Nothing);
    }

    #[test]
    fn nothing_waits_for_a_follow_up_s_edit_or_a_steer_an_abort_kept() {
        let mut q = queue(&[(Lane::FollowUp, "f")]);
        q.edit(id_of(&q, "f"), content("")).unwrap();
        assert_eq!(q.next(Boundary::TurnEnd, Ended::Normally), Next::Nothing);

        let mut q = queue(&[(Lane::Steer, "s")]);
        q.edit(id_of(&q, "s"), content("")).unwrap();
        q.abort();
        assert_eq!(
            q.next(Boundary::TurnEnd, Ended::Normally),
            Next::Nothing,
            "the edit's end sends nothing"
        );
        q.cancel_edit().unwrap();
        assert_eq!(listed(&q), [(Lane::Steer, "s".into(), EntryState::Paused)]);
    }

    #[test]
    fn a_new_steer_joins_the_one_waiting() {
        let mut q = MessageQueue::default();
        q.add(Lane::Steer, "a".into(), Vec::new(), Some("m1".into()));
        let first = q.messages()[0].id;
        q.add(Lane::FollowUp, "f".into(), Vec::new(), Some("m2".into()));
        q.add(Lane::Steer, "b".into(), Vec::new(), Some("m3".into()));
        q.add(Lane::FollowUp, "g".into(), Vec::new(), None);
        let shown: Vec<_> = q
            .state(true)
            .messages
            .into_iter()
            .map(|m| (m.id, m.text, m.message_ids))
            .collect();
        assert_eq!(
            shown[0],
            (first, "a\n\nb".into(), vec!["m1".to_string(), "m3".to_string()])
        );
        assert_eq!(
            (shown.len(), &shown[1].1[..], &shown[2].1[..]),
            (3, "f", "g"),
            "follow-ups stay separate"
        );
        // One message: opened, switched, and removed whole.
        assert_eq!(q.edit(first, content("")), Ok(content("a\n\nb")));
        q.cancel_edit().unwrap();
        assert_eq!(q.switch(first), Ok(Lane::FollowUp));
        assert_eq!(
            listed(&q).last(),
            Some(&(Lane::FollowUp, "a\n\nb".into(), EntryState::Waiting))
        );
        q.remove(first).unwrap();
        assert_eq!(q.messages().len(), 2);
    }

    #[test]
    fn a_steer_waits_separately_from_one_edited_or_handed_over() {
        let texts = |q: &MessageQueue| q.messages().iter().map(|m| m.text.clone()).collect::<Vec<_>>();
        for save in [true, false] {
            let mut q = queue(&[(Lane::Steer, "a")]);
            q.edit(id_of(&q, "a"), content("")).unwrap();
            q.add(Lane::Steer, "b".into(), Vec::new(), None);
            assert_eq!(texts(&q), ["a", "b"]);
            let merged = match save {
                true => {
                    q.send(content("a!"), || 1);
                    "a!\n\nb"
                }
                false => {
                    q.cancel_edit().unwrap();
                    "a\n\nb"
                }
            };
            assert_eq!(texts(&q), [merged]);
        }
        let mut q = queue(&[(Lane::Steer, "a")]);
        q.next(Boundary::TurnEnd, Ended::Normally);
        q.add(Lane::Steer, "b".into(), Vec::new(), None);
        assert_eq!(texts(&q), ["a", "b"]);
        assert_eq!(q.delivered("a"), Some(Lane::Steer));
        assert_eq!(text(q.next(Boundary::TurnEnd, Ended::Normally)).as_deref(), Some("b"));
    }

    #[test]
    fn a_command_between_steers_keeps_them_apart_until_it_goes() {
        let texts = |q: &MessageQueue| q.messages().iter().map(|m| m.text.clone()).collect::<Vec<_>>();
        let steers = [(Lane::Steer, "a"), (Lane::Steer, "/x"), (Lane::Steer, "b")];
        let mut q = queue(&steers);
        assert_eq!(texts(&q), ["a", "/x", "b"]);
        q.remove(id_of(&q, "/x")).unwrap();
        assert_eq!(texts(&q), ["a\n\nb"]);
        // Edited so it isn't a command any more.
        let mut q = queue(&steers);
        q.edit(id_of(&q, "/x"), content("")).unwrap();
        q.send(content("x"), || 1);
        assert_eq!(texts(&q), ["a\n\nx\n\nb"]);
        // Kept after an abort, they merge the same way, and stay kept.
        let mut q = queue(&steers);
        q.abort();
        q.remove(id_of(&q, "/x")).unwrap();
        assert_eq!(listed(&q), [(Lane::Steer, "a\n\nb".into(), EntryState::Paused)]);
    }

    #[test]
    fn an_edit_after_an_abort_stays_kept_until_a_send() {
        let mut q = queue(&[(Lane::Steer, "s"), (Lane::FollowUp, "t")]);
        q.next(Boundary::Settled, Ended::Aborted);
        let s = q.messages()[0].id;
        // Cancelled or saved, an edit isn't a send: kept.
        q.edit(s, content("")).unwrap();
        q.cancel_edit().unwrap();
        assert_eq!(listed(&q)[0].2, EntryState::Paused);
        q.edit(s, content("")).unwrap();
        q.send(content("s!"), || 1);
        assert_eq!(listed(&q)[0], (Lane::Steer, "s!".into(), EntryState::Paused));
        assert_eq!(q.next(Boundary::Settled, Ended::Normally), Next::Nothing);
        // Aborted while it's open: kept once the edit ends.
        let mut q = queue(&[(Lane::FollowUp, "f")]);
        let f = q.messages()[0].id;
        q.edit(f, content("")).unwrap();
        q.next(Boundary::Settled, Ended::Aborted);
        q.cancel_edit().unwrap();
        assert_eq!(listed(&q)[0].2, EntryState::Paused);
    }

    #[test]
    fn an_edit_keeps_its_images_ids() {
        let mut q = MessageQueue::default();
        let image = QueuedImage {
            id: 4,
            mime_type: "image/png".into(),
            data: "old".into(),
        };
        q.add(Lane::Steer, "a".into(), vec![image.clone()], None);
        q.edit(id_of(&q, "a"), content("")).unwrap();
        let blocks = vec![
            image.for_pi(),
            json!({"type": "image", "data": "new", "mimeType": "image/png"}),
        ];
        let mut next = 9;
        q.send(
            BoxContent {
                text: MessageText::plain("a"),
                images: blocks,
            },
            || {
                next += 1;
                next
            },
        );
        let ids: Vec<ImageId> = q.messages()[0].images.iter().map(|i| i.id).collect();
        assert_eq!(ids, [4, 10]);
    }

    #[test]
    fn switching_moves_to_the_other_lanes_end() {
        let mut q = queue(&[(Lane::FollowUp, "f"), (Lane::Steer, "s")]);
        let f = q.messages()[0].id;
        assert_eq!(q.switch(f), Ok(Lane::Steer));
        assert_eq!(
            text(q.next(Boundary::TurnEnd, Ended::Normally)).as_deref(),
            Some("s\n\nf")
        );
    }

    /// Whoever sent a message hears when it goes without having reached pi, whatever was done to it before.
    #[test]
    fn sends_that_never_reach_pi_are_told() {
        let sent = |sends: &[(Lane, &str)]| {
            let mut q = MessageQueue::default();
            for (lane, name) in sends {
                q.add(*lane, name.to_string(), Vec::new(), Some(name.to_string()));
            }
            q
        };
        // Removed, merged steers with every send they hold.
        let mut q = sent(&[(Lane::Steer, "a"), (Lane::Steer, "b"), (Lane::FollowUp, "f")]);
        q.remove(q.messages()[0].id).unwrap();
        assert_eq!(q.take_dropped(), ["a", "b"]);
        assert!(q.take_dropped().is_empty(), "told once");
        // After an edit that was cancelled, and one that was saved.
        let f = id_of(&q, "f");
        q.edit(f, BoxContent::default()).unwrap();
        q.cancel_edit().unwrap();
        q.edit(f, BoxContent::default()).unwrap();
        q.send(content("f, edited"), || 1);
        assert!(q.take_dropped().is_empty());
        q.remove(f).unwrap();
        assert_eq!(q.take_dropped(), ["f"]);
        // Edited to nothing.
        let mut q = sent(&[(Lane::FollowUp, "f")]);
        q.edit(id_of(&q, "f"), BoxContent::default()).unwrap();
        q.send(content(" "), || 1);
        assert_eq!(q.take_dropped(), ["f"]);
        // Cleared, and left when pi ends: never what pi was handed.
        for gone in [
            |q: &mut MessageQueue| {
                q.clear();
                q.take_dropped()
            },
            MessageQueue::abandon,
        ] {
            let mut q = sent(&[(Lane::Steer, "s"), (Lane::FollowUp, "f")]);
            q.next(Boundary::TurnEnd, Ended::Normally);
            assert_eq!(gone(&mut q), ["f"]);
        }
        // Delivered, or sent now.
        let mut q = sent(&[(Lane::Steer, "s"), (Lane::FollowUp, "f")]);
        q.next(Boundary::TurnEnd, Ended::Normally);
        q.delivered("s");
        q.send_now(id_of(&q, "f"), false).unwrap();
        assert!(q.abandon().is_empty());
    }

    #[test]
    fn attached_clients_see_and_clear_what_piton_holds() {
        let mut q = queue(&[(Lane::Steer, "s"), (Lane::FollowUp, "f"), (Lane::FollowUp, "g")]);
        q.next(Boundary::TurnEnd, Ended::Normally);
        assert_eq!(
            q.pi_record(),
            json!({"type": "queue_update", "steering": [], "followUp": ["f", "g"]})
        );
        assert_eq!(q.clear(), json!({"steering": [], "followUp": ["f", "g"]}));
        assert_eq!(q.messages().len(), 1, "the steer with pi stays");
    }
}
