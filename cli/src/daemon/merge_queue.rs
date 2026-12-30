//! Running the merge queues (`crate::merge_queue`): an agent asks for its turn or leaves (`agent/merge_queue.rs`), a
//! holder's run ends, an offer runs out, and the daemon starts. Whoever is offered the turn gets a notice, which wakes
//! it as any message does (`daemon/messages.rs`).

use std::{path::Path, sync::Arc, time::Duration};

use super::Daemon;
use crate::{
    merge_queue::{AskedBy, Entry, OFFER_MS, Queue, Shipping, Target, Turn},
    messages::{Delivery, MessageKind, NewMessage, Recipient, Sender},
    session::{self, PiEnd, SessionKey, SessionStatus, StopReason, lock},
    state::StateError,
};

/// Who the notice of a turn is from, as the agent and the user see it.
const SENDER: &str = "Merge queue";

/// What asking for the turn comes to, for the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeTurn {
    Yours,
    /// Not yet: how many are ahead, and the name of the agent that has the turn.
    Waiting {
        ahead: usize,
        first: String,
    },
}

/// Why the queue couldn't answer.
#[derive(Debug, thiserror::Error)]
pub enum MergeQueueError {
    #[error("the session's record is gone")]
    NoAgent,
    #[error(transparent)]
    State(#[from] StateError),
}

impl Daemon {
    /// Session `key`'s agent asks for the turn to merge `directory` of `source` into `target`.
    pub fn ask_merge_turn(
        self: &Arc<Self>,
        key: SessionKey,
        target: &Target,
        shipping: Shipping,
        asked_by: AskedBy,
    ) -> Result<MergeTurn, MergeQueueError> {
        let agent = self.recipient_of(key).ok_or(MergeQueueError::NoAgent)?;
        let turn = self.change_merge_queue(target, |queue, _| (queue.ask(shipping, agent, asked_by), None))?;
        Ok(match turn {
            Turn::Yours => {
                crate::log!("merge queue {}: session {key} has the turn", target.branch);
                MergeTurn::Yours
            }
            Turn::Waiting { ahead, first } => {
                crate::log!("merge queue {}: session {key} waits behind {ahead}", target.branch);
                MergeTurn::Waiting {
                    ahead,
                    first: self.agent_name(first).unwrap_or_else(|_| "another agent".into()),
                }
            }
        })
    }

    /// `shipping` merged, or doesn't ship after all: it leaves whichever queue it's in. Whether it was in one.
    pub fn leave_merge_queue(self: &Arc<Self>, shipping: &Shipping) -> Result<bool, MergeQueueError> {
        let targets = lock(&self.state).merge_targets()?;
        let mut left = false;
        for target in targets {
            left |= self.change_merge_queue(&target, |queue, now| queue.leave(shipping, now))?;
        }
        Ok(left)
    }

    /// Session `key`'s status changed: once its run ended, a turn it held passes on. A question to the user keeps the
    /// turn, since the run goes on after the answer.
    pub(super) fn merge_queue_status(self: &Arc<Self>, key: SessionKey, status: SessionStatus) {
        match status {
            SessionStatus::Idle => {}
            SessionStatus::Working | SessionStatus::NeedsInput | SessionStatus::Stopping => return,
        }
        // Told off the session's task: a run that began since then may have taken the turn, and its own end counts.
        let now = self.session(key).map(|handle| handle.snapshot().status);
        match now {
            Some(SessionStatus::Working | SessionStatus::NeedsInput) => {}
            Some(SessionStatus::Idle | SessionStatus::Stopping) | None => self.merge_run_ended(key),
        }
    }

    /// Session `key`'s pi ended, and its run with it. At the daemon's shutdown the turn stays: the next start offers it
    /// again (`merge_queues_at_start`).
    pub(super) fn merge_queue_pi_ended(self: &Arc<Self>, key: SessionKey, end: PiEnd) {
        match end {
            PiEnd::Stopped(StopReason::DaemonShutdown) => {}
            // Its pi never ran, and starts again: no run ended.
            PiEnd::Stopped(StopReason::Stalled) => {}
            PiEnd::Stopped(StopReason::Requested | StopReason::Restart) | PiEnd::Exited => self.merge_run_ended(key),
        }
    }

    /// Session `key`'s run ended: a turn it held passes on.
    fn merge_run_ended(self: &Arc<Self>, key: SessionKey) {
        if let Some(agent) = self.recipient_of(key) {
            self.change_merge_queues("a run's end", |queue, now| queue.run_ended(agent, now));
        }
    }

    /// Sessions were deleted or archived: their agents leave every line at once, so a turn one had passes on.
    pub(super) fn merge_queue_agents_gone(self: &Arc<Self>) {
        // Every change drops the agents that can't run again.
        self.change_merge_queues("a deletion", |_, _| None);
    }

    /// The daemon started: each queue's turn is offered again.
    pub(super) fn merge_queues_at_start(self: &Arc<Self>) {
        self.change_merge_queues("the start", |queue, now| queue.restarted(now));
    }

    /// Changes every queue; a failure is logged, since nobody waits for the answer.
    fn change_merge_queues(self: &Arc<Self>, why: &str, change: impl Fn(&mut Queue, u64) -> Option<Entry>) {
        let targets = lock(&self.state).merge_targets();
        let changed = targets.map_err(MergeQueueError::from).and_then(|targets| {
            targets
                .iter()
                .try_for_each(|target| self.change_merge_queue(target, |queue, now| ((), change(queue, now))))
        });
        if let Err(e) = changed {
            crate::log!("merge queue: can't change it after {why}: {e}");
        }
    }

    /// Applies `change` to `target`'s queue without the agents that can't run again, keeps it, and wakes whoever is
    /// offered the turn.
    fn change_merge_queue<T>(
        self: &Arc<Self>,
        target: &Target,
        change: impl FnOnce(&mut Queue, u64) -> (T, Option<Entry>),
    ) -> Result<T, MergeQueueError> {
        let now = session::now_ms();
        let (result, offered) = {
            // One change at a time; the state's own lock is taken only for each read and write, since finding out
            // whether an agent can still run takes it too.
            let _changing = lock(&self.merge_queue_changes);
            let mut queue = lock(&self.state).merge_queue(target)?;
            let before = queue.clone();
            let gone: Vec<Recipient> = queue.agents().filter(|agent| !self.takes_messages(*agent)).collect();
            let dropped = queue.drop_agents(&gone, now);
            let (result, next) = change(&mut queue, now);
            if queue != before {
                lock(&self.state).put_merge_queue(target, &queue)?;
            }
            // The change may have moved the turn on from whoever the first step offered it to.
            (result, next.or(dropped).filter(|entry| queue.offers(entry)))
        };
        if let Some(entry) = offered {
            self.offer_merge_turn(target, &entry)?;
        }
        Ok(result)
    }

    /// Tells `entry`'s agent it's its turn, and passes the turn on when it isn't taken in time.
    fn offer_merge_turn(self: &Arc<Self>, target: &Target, entry: &Entry) -> Result<(), MergeQueueError> {
        let message = NewMessage {
            recipient: entry.agent,
            sender: Sender::MergeQueue,
            from: SENDER.into(),
            kind: MessageKind::MergeTurn,
            text: notice(target, entry.asked_by, &entry.shipping.directory),
        };
        let id = lock(&self.state).put_message(&message, Delivery::Waiting, session::now_ms())?;
        crate::log!(
            "merge queue {}: offered to {:?}, message {id}",
            target.branch,
            entry.agent
        );
        self.messages_changed(entry.agent);
        let (daemon, target) = (Arc::downgrade(self), target.clone());
        tokio::spawn(async move {
            // Past the offer's end on the wall clock too, which it's checked against.
            tokio::time::sleep(Duration::from_millis(OFFER_MS + 1000)).await;
            if let Some(daemon) = daemon.upgrade()
                && let Err(e) = daemon.change_merge_queue(&target, |queue, now| ((), queue.expire(now)))
            {
                crate::log!("merge queue {}: can't pass on an offer: {e}", target.branch);
            }
        });
        Ok(())
    }
}

/// What the agent reads when it's its turn.
fn notice(target: &Target, asked_by: AskedBy, directory: &Path) -> String {
    format!(
        "It's your turn to merge into {} ({}). Call {} again now: the turn passes on when it isn't taken within {} \
         minutes. This continues the shipping that was already approved; it approves nothing new.",
        target.branch,
        directory.display(),
        asked_by.tool(),
        OFFER_MS / 60_000,
    )
}
