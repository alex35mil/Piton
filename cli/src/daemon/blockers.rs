//! What blocks started work (`relations/blocker.rs`), as the daemon runs it: a workflow tool's change, the notice to an agent
//! whose work nothing blocks any more, which wakes it as any message does (`daemon/messages.rs`), and the check of the blockers
//! work waits for, since they may finish on the tracker or the forge where nothing tells the daemon.

use std::{path::Path, sync::Arc, time::Duration};

use super::{Daemon, lock};
use crate::{
    messages::{Delivery, MessageKind, NewMessage, Recipient, Sender},
    project::place::CheckoutPlace,
    relations::{
        RelationError, TrackerItem, TrackerItemId, WorkflowEntityRef,
        blocker::{BlockerChange, BlockerView, Unblocked, UnblockedBy, finished},
    },
    session::{SessionKey, now_ms},
    state::WaitedFor,
};

/// How often the blockers work waits for are read on the tracker and the forge.
const CHECK_EVERY: Duration = Duration::from_secs(5 * 60);

/// Who the notice is from, as the agent and the user see it.
const SENDER: &str = "Piton";

impl Daemon {
    /// Session `key`'s workflow tool changes what blocks the entity `of` names in `source`, or reads it. Its own agent knows
    /// what it did; another one's is told when nothing is left.
    pub fn change_blockers(
        self: &Arc<Self>,
        source: &Path,
        of: &WorkflowEntityRef,
        change: Option<&BlockerChange>,
        key: SessionKey,
    ) -> Result<Vec<BlockerView>, RelationError> {
        let changed = lock(&self.state).change_blockers(source, of, change, now_ms())?;
        if let Some(unblocked) = changed.unblocked
            && !unblocked.sessions.contains(&key)
        {
            self.tell_unblocked(&unblocked);
        }
        Ok(changed.blockers)
    }

    /// Something in `source` may have finished what other work there waits for: that work's agents are told. `closed` are the
    /// items the tracker itself has closed.
    pub(super) fn blockers_moved(self: &Arc<Self>, source: &Path, closed: &[TrackerItemId]) {
        let unblocked = lock(&self.state).take_unblocked(source, closed);
        match unblocked {
            Ok(unblocked) => unblocked.iter().for_each(|unblocked| self.tell_unblocked(unblocked)),
            Err(e) => crate::log!("{}: can't read what blocks its work: {e}", source.display()),
        }
    }

    /// Tells the agent on the work, its newest session's that can still run.
    fn tell_unblocked(self: &Arc<Self>, unblocked: &Unblocked) {
        let agent: Option<Recipient> = unblocked
            .sessions
            .iter()
            .filter_map(|key| self.recipient_of(*key))
            .find(|agent| self.takes_messages(*agent));
        let Some(agent) = agent else {
            return crate::log!("{:?} is unblocked, and no agent is left to tell", unblocked.name);
        };
        let message = NewMessage {
            recipient: agent,
            sender: Sender::Piton,
            from: SENDER.into(),
            kind: MessageKind::Unblocked,
            text: notice(unblocked),
        };
        let stored = lock(&self.state).put_message(&message, Delivery::Waiting, now_ms());
        match stored {
            Ok(id) => {
                crate::log!("{:?} is unblocked: told {agent:?}, message {id}", unblocked.name);
                self.messages_changed(agent);
            }
            Err(e) => crate::log!("{:?} is unblocked, and its agent can't be told: {e}", unblocked.name),
        }
    }

    /// Reads the blockers work waits for at the daemon's start, then every [`CHECK_EVERY`].
    pub(super) fn check_blockers(self: &Arc<Self>) {
        let daemon = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some(daemon) = daemon.upgrade() {
                let waited = lock(&daemon.state).waited_for();
                match waited {
                    Ok(waited) => {
                        for waited in waited {
                            daemon.check_waited(waited).await;
                        }
                    }
                    Err(e) => crate::log!("blockers: can't read what work waits for: {e}"),
                }
                drop(daemon);
                tokio::time::sleep(CHECK_EVERY).await;
            }
        });
    }

    /// Reads one project's blockers, keeps what it finds as any live read's, and acts on what finished.
    async fn check_waited(self: &Arc<Self>, waited: WaitedFor) {
        let ids: Vec<TrackerItemId> = waited.items.iter().map(|item| item.id.clone()).collect();
        let pulls: Vec<u64> = waited.pull_requests.iter().map(|(_, number)| *number).collect();
        // A project that isn't at its place waits: nobody else's tracker answers for it.
        let Ok(place) = CheckoutPlace::kept_source(&waited.source) else {
            return;
        };
        let read = self.read_live(&place, &ids, &pulls, None).await;
        let mut closed = Vec::new();
        for (id, state) in read.live.items {
            let Some(item) = waited.items.iter().find(|item| item.id == id) else {
                continue;
            };
            if state.closed && state.status.as_ref().and_then(finished).is_none() {
                closed.push(id);
            }
            let facts = TrackerItem {
                url: state.url.or(item.url.clone()),
                ..item.clone()
            };
            self.tracker_item_read(&waited.source, &facts, state.status, read.last.at);
        }
        if let Some((repository, pulls)) = read.live.pulls {
            let states = pulls
                .into_iter()
                .filter(|pull| waited.pull_requests.contains(&(repository.clone(), pull.number)))
                .map(|pull| (pull.number, pull.state, pull.checks));
            self.pull_requests_read(&repository, states, read.last.at);
        }
        self.blockers_moved(&waited.source, &closed);
        self.relations_changed(&waited.source);
    }
}

/// What the agent reads when nothing blocks its work any more.
fn notice(unblocked: &Unblocked) -> String {
    let name = &unblocked.name;
    let why = match &unblocked.why {
        UnblockedBy::Finished(blockers) => format!("finished: {}", blockers.join(", ")),
        UnblockedBy::Removed => "it isn't blocked by other work now".into(),
    };
    format!(
        "Nothing blocks {name} any more ({why}). Call read_blockers for it, take in what changed on its base, and go on \
         from where the work stopped. This approves nothing: when the work waits for the user, for a plan's approval or an \
         answer, tell them with tell_user that it can go on now, and stop."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notice_names_the_work_and_what_finished() {
        let unblocked = |why| Unblocked {
            name: "#1 A".into(),
            sessions: Vec::new(),
            why,
        };
        let finished = notice(&unblocked(UnblockedBy::Finished(vec!["#2 B".into(), "C".into()])));
        assert!(finished.starts_with("Nothing blocks #1 A any more (finished: #2 B, C)."));
        assert!(!notice(&unblocked(UnblockedBy::Removed)).contains("finished"));
    }
}
