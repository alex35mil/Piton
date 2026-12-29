//! The session task's queue handlers: it takes each message pi would have queued (the queue extension's `add`), hands
//! pi one message at each boundary (`next`): the user's, else the batch of other agents' messages that goes there
//! (`crate::messages`), or leaves the request waiting while a steer is edited, which holds the agent at that turn's
//! end; applies clients' changes to queued messages, and keeps attached
//! clients' view of the queue (pi's `queue_update` records) the daemon's. The queue itself is `session/queue.rs`.

use super::*;
use crate::{
    agent::queue::{Handover as WireHandover, QueueOp, QueueResponse},
    messages::Moment,
    session::{
        MessagesHook,
        message_text::MessageText,
        queue::{Boundary, BoxContent, Ended, Handover, Lane, Next, QueueError, QueuedImage, Sent},
    },
};

/// The queue extension's command that has an idle pi take the messages waiting for it (`pi/extensions/queue/`). An
/// RPC prompt of an extension command runs it and adds no user message (docs/pi-findings.md).
pub(super) const MESSAGES_COMMAND: &str = "/piton-messages";

impl SessionTask {
    /// The queue extension's request.
    pub(super) fn queue_request(&mut self, op: QueueOp, reply: oneshot::Sender<QueueResponse>) {
        match op {
            QueueOp::Add { lane, text, images } => {
                let images = self.queued_images(&images);
                self.view.add_queued(lane, text, images);
                self.queue_changed();
                let _ = reply.send(QueueResponse::Added);
            }
            QueueOp::Next { boundary, ended } => {
                // pi is past the turn's end it waited at.
                self.release_turn_end();
                // A command pi took during the run has had its chance to be added (`Arrivals::boundary`).
                self.view.arrivals_mut().boundary(boundary);
                self.answer_boundary(boundary, ended, reply);
            }
            QueueOp::Stopped => {
                self.view.queue_mut().abort();
                self.release_turn_end();
                self.queue_changed();
                let _ = reply.send(QueueResponse::Stopped);
            }
        }
    }

    /// Answers pi's `boundary` with the message for it, or keeps the request while a steer is edited: pi waits for the
    /// answer, so its next turn doesn't start (`edit_ended` asks again).
    fn answer_boundary(&mut self, boundary: Boundary, ended: Ended, reply: oneshot::Sender<QueueResponse>) {
        let handover = match self.view.queue_mut().next(boundary, ended) {
            Next::WaitForEdit => {
                self.waiting_turn_end = Some(reply);
                self.queue_changed();
                return;
            }
            Next::HandOver(h) => Some(WireHandover::User {
                deliver_as: h.lane.pi_name(),
                text: h.text,
                images: h.images,
            }),
            Next::Nothing => self.agent_messages(boundary, ended),
        };
        self.queue_changed();
        let _ = reply.send(QueueResponse::Next { handover });
    }

    /// Ends pi's wait at a turn's end, when it waits, with nothing to deliver.
    fn release_turn_end(&mut self) {
        if let Some(reply) = self.waiting_turn_end.take() {
            let _ = reply.send(QueueResponse::Next { handover: None });
        }
    }

    /// Whether pi waits at a turn's end for a steer to be edited.
    pub(super) fn paused_for_edit(&self) -> bool {
        self.waiting_turn_end.as_ref().is_some_and(|reply| !reply.is_closed())
    }

    /// The batch of other agents' messages to hand pi at `boundary`, when they go there and some wait.
    fn agent_messages(&mut self, boundary: Boundary, ended: Ended) -> Option<WireHandover> {
        let moment = self.view.queue_mut().agent_messages_go(boundary, ended)?;
        if self.restarting() {
            return None;
        }
        let key = lock(&self.shared).key;
        let batch = (self.hooks.messages)(key, MessagesHook::Take { moment })?;
        // The lane pi reads at that moment.
        let lane = match moment {
            Moment::BetweenTurns => Lane::Steer,
            Moment::RunEnd => Lane::FollowUp,
        };
        Some(WireHandover::Messages {
            deliver_as: lane.pi_name(),
            custom_type: crate::messages::CUSTOM_TYPE,
            text: batch.text,
            details: batch.details,
        })
    }

    /// The daemon's list of messages waiting for this pi: the view state shows it, and an idle pi is asked to take what
    /// can go now. Its queue extension's `/piton-messages` command runs the settled boundary, which asks for them.
    pub(super) fn messages_waiting(&mut self, waiting: Vec<crate::session::WaitingMessage>) {
        // A waiting message starts a run of an idle pi, an agent's or the daemon's notice alike; a held one waits for the
        // user.
        let goes = waiting.iter().any(|m| match m.state {
            crate::session::WaitingState::Waiting => true,
            crate::session::WaitingState::Held | crate::session::WaitingState::Sending => false,
        });
        self.view.set_waiting_messages(waiting);
        self.publish_view_state();
        let idle = !self.replay.working() && self.prompts.is_empty() && self.stopping.is_none();
        if goes
            && idle
            && self
                .view
                .queue_mut()
                .agent_messages_go(Boundary::Settled, Ended::Normally)
                .is_some()
        {
            self.next_internal += 1;
            let id = format!("piton:m:{}", self.next_internal);
            self.send_to_pi(&json!({"type": "prompt", "id": id, "message": MESSAGES_COMMAND}));
        }
    }

    /// A client's change to a queued message.
    pub(super) fn queue_change(&mut self, command: QueueCommand) -> Result<QueueOutcome, QueueError> {
        let working = self.replay.working();
        let outcome = match command {
            QueueCommand::Remove(id) => self.view.queue_mut().remove(id).map(|()| QueueOutcome::Done),
            QueueCommand::Switch(id) => self.view.queue_mut().switch(id).map(|_| QueueOutcome::Done),
            QueueCommand::Edit { message, previous } => {
                self.view.queue_mut().edit(message, previous).map(QueueOutcome::Content)
            }
            QueueCommand::CancelEdit => {
                let previous = self.view.queue_mut().cancel_edit();
                if previous.is_ok() {
                    self.edit_ended(working);
                }
                previous.map(QueueOutcome::Content)
            }
            QueueCommand::SendNow(id) => self.view.queue_mut().send_now(id, working).map(|handover| {
                self.start_with(handover);
                QueueOutcome::Done
            }),
        };
        self.queue_changed();
        outcome
    }

    /// The prompt box is sent while it holds a queued message: that message is saved as edited, in its place and lane,
    /// and the reply carries what the box had, for the daemon to put back (`restore`). `None` when no message is open in
    /// the box: the caller sends a new message (which resumed what an abort kept).
    pub(super) fn send_edited(&mut self, text: &str, images: &[Value]) -> Option<Value> {
        let content = BoxContent {
            text: MessageText::read(text),
            images: images.to_vec(),
        };
        let previous = match self.view.send_queued(content) {
            Sent::New => {
                self.queue_changed();
                return None;
            }
            Sent::Edited { previous } => previous,
        };
        self.edit_ended(self.replay.working());
        self.queue_changed();
        Some(json!({"disposition": "edited", "restore": {"text": previous.text, "images": previous.images}}))
    }

    /// An edit ended. When pi waits for it at a turn's end, what's next goes there and the run goes on; a request whose
    /// connection closed takes nothing, so no message is lost with it. Otherwise, while the agent works, the message goes at
    /// its next boundary; while it's idle, no boundary is coming, so what's next goes now, as it would have when the run
    /// ended (unless an abort kept it).
    fn edit_ended(&mut self, working: bool) {
        if let Some(reply) = self.waiting_turn_end.take().filter(|reply| !reply.is_closed()) {
            // Only a turn that ended normally waits (`MessageQueue::next`).
            self.answer_boundary(Boundary::TurnEnd, Ended::Normally, reply);
            return;
        }
        if working {
            return;
        }
        match self.view.queue_mut().next(Boundary::Settled, Ended::Normally) {
            Next::HandOver(handover) => self.start_with(handover),
            Next::WaitForEdit | Next::Nothing => {}
        }
    }

    /// A message the user sends while the agent is idle starts a run: pi's prompt, as `session.send` writes it.
    fn start_with(&mut self, handover: Handover) {
        self.next_internal += 1;
        let id = format!("piton:q:{}", self.next_internal);
        let mut rpc = json!({
            "type": "prompt",
            "id": id,
            "message": handover.text,
            "streamingBehavior": handover.lane.pi_name(),
        });
        if !handover.images.is_empty() {
            rpc["images"] = Value::Array(handover.images);
        }
        self.send_to_pi(&rpc);
    }

    /// pi's image blocks, each numbered as the view serves it.
    fn queued_images(&mut self, blocks: &[Value]) -> Vec<QueuedImage> {
        blocks
            .iter()
            .filter_map(|block| {
                let data = block.get("data")?.as_str()?.to_string();
                let mime_type = block.get("mimeType")?.as_str()?.to_string();
                Some(QueuedImage {
                    id: self.view.next_image_id(),
                    mime_type,
                    data,
                })
            })
            .collect()
    }

    /// The queue changed: the view state shows it, and attached clients (pi.nvim) get it as pi's `queue_update`.
    pub(super) fn queue_changed(&mut self) {
        let dropped = self.view.queue_mut().take_dropped();
        if !dropped.is_empty() {
            let key = lock(&self.shared).key;
            (self.hooks.messages_dropped)(key, dropped);
        }
        let record = self.view.queue_mut().pi_record();
        if self.queue_sent.as_ref() != Some(&record) {
            self.queue_sent = Some(record.clone());
            self.emit_record(record);
        }
        self.publish_view_state();
    }

    /// An attached client's `clear_queue` (pi.nvim's Esc): the daemon holds the queue, so it answers with what it held.
    pub(super) fn clear_queue(&mut self, client: ClientId, command: &Map<String, Value>) {
        let data = self.view.queue_mut().clear();
        self.queue_changed();
        let mut response = json!({"type": "response", "command": "clear_queue", "success": true, "data": data});
        if let Some(id) = command.get("id") {
            response["id"] = id.clone();
        }
        if let Some(tx) = self.clients.get(&client) {
            let _ = tx.send(Frame::Record(response.to_string().into()));
        }
    }
}
