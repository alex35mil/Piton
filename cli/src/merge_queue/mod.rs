//! The merge queue: agents that ship into the same branch take turns, so one takes the target in, checks, and merges
//! while the others wait, and no check runs against a target that's about to move. One [`Queue`] per [`Target`]; an
//! [`Entry`] is a workflow entity in line, with the agent that ships it. At most one entry has the turn, always the
//! first: offered it, or holding it. Every change goes through [`Queue`]'s operations, each of which offers the turn to
//! the next in line when nobody has it. `daemon/merge_queue.rs` runs them, keeps them, and wakes who's offered the turn.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{messages::Recipient, relations::Repository};

/// How long an offered turn waits for its agent to take it, in milliseconds: then it goes to the next.
pub const OFFER_MS: u64 = 10 * 60 * 1000;

/// What a queue is for: a branch of a forge repository that pull requests merge into.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Target {
    pub repository: Repository,
    pub branch: String,
}

/// The workflow entity that ships: its directory under its source checkout's shared folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shipping {
    pub source: PathBuf,
    pub directory: PathBuf,
}

/// The workflow tool that asked for the turn: the one to call again once it's offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskedBy {
    SubmitTask,
    ShipTask,
    PrepareIntegrationMerge,
    TakeMergeTurn,
}

impl AskedBy {
    pub fn tool(self) -> &'static str {
        match self {
            AskedBy::SubmitTask => "submit_task",
            AskedBy::ShipTask => "ship_task",
            AskedBy::PrepareIntegrationMerge => "prepare_integration_merge",
            AskedBy::TakeMergeTurn => "take_merge_turn",
        }
    }
}

/// Where an entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Place {
    Waiting,
    /// Told it's its turn, at this time (Unix ms).
    Offered {
        at: u64,
    },
    /// Its agent took the turn, and its run goes on.
    Holding,
}

/// One entity in line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub shipping: Shipping,
    pub agent: Recipient,
    pub asked_by: AskedBy,
    place: Place,
}

/// What asking for the turn comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Turn {
    Yours,
    /// Not yet: how many are ahead, the one with the turn included, and that one's agent.
    Waiting {
        ahead: usize,
        first: Recipient,
    },
}

/// The entities shipping into one target, in the order they asked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Queue(Vec<Entry>);

impl Queue {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn agents(&self) -> impl Iterator<Item = Recipient> + '_ {
        self.0.iter().map(|entry| entry.agent)
    }

    /// The source at `from` is at `to` now: its entities keep their places. Whether there are any.
    pub fn source_moved(&mut self, from: &Path, to: &Path) -> bool {
        let its = self.0.iter_mut().filter(|entry| entry.shipping.source == from);
        its.map(|entry| entry.shipping.source = to.into()).count() > 0
    }

    /// Whether `entry` is offered the turn now.
    pub fn offers(&self, entry: &Entry) -> bool {
        self.0.first() == Some(entry)
    }

    /// `agent` asks for `shipping`'s turn. It joins the line when it isn't in it, else keeps its place: whoever is
    /// first takes the turn.
    pub fn ask(&mut self, shipping: Shipping, agent: Recipient, asked_by: AskedBy) -> Turn {
        let at = match self.0.iter().position(|entry| entry.shipping == shipping) {
            Some(at) => at,
            None => {
                self.0.push(Entry {
                    shipping,
                    agent,
                    asked_by,
                    place: Place::Waiting,
                });
                self.0.len() - 1
            }
        };
        let first = self.0[0].agent;
        let entry = &mut self.0[at];
        // The entity may be resumed in another session: the newest to ask ships it.
        entry.agent = agent;
        entry.asked_by = asked_by;
        match at {
            0 => {
                entry.place = Place::Holding;
                Turn::Yours
            }
            ahead => Turn::Waiting { ahead, first },
        }
    }

    /// `shipping` merged, or doesn't ship after all. Whether it was in line, and who's offered the turn for it.
    pub fn leave(&mut self, shipping: &Shipping, now: u64) -> (bool, Option<Entry>) {
        let before = self.0.len();
        self.0.retain(|entry| &entry.shipping != shipping);
        (self.0.len() != before, self.advance(now))
    }

    /// `agent`'s run ended: a turn it held passes on. Ending the run is how the others wait.
    pub fn run_ended(&mut self, agent: Recipient, now: u64) -> Option<Entry> {
        self.0.retain(|entry| match entry.place {
            Place::Holding => entry.agent != agent,
            Place::Waiting | Place::Offered { .. } => true,
        });
        self.advance(now)
    }

    /// Drops the entries of agents that can't run again.
    pub fn drop_agents(&mut self, gone: &[Recipient], now: u64) -> Option<Entry> {
        self.0.retain(|entry| !gone.contains(&entry.agent));
        self.advance(now)
    }

    /// An offer nobody took in time passes on.
    pub fn expire(&mut self, now: u64) -> Option<Entry> {
        self.0.retain(|entry| match entry.place {
            Place::Offered { at } => now < at + OFFER_MS,
            Place::Waiting | Place::Holding => true,
        });
        self.advance(now)
    }

    /// The daemon started: whoever had the turn is offered it again, since its run ended with the daemon.
    pub fn restarted(&mut self, now: u64) -> Option<Entry> {
        let first = self.0.first_mut()?;
        first.place = Place::Waiting;
        self.advance(now)
    }

    /// Offers the first in line the turn when it doesn't have it.
    fn advance(&mut self, now: u64) -> Option<Entry> {
        let first = self.0.first_mut()?;
        match first.place {
            Place::Waiting => {
                first.place = Place::Offered { at: now };
                Some(first.clone())
            }
            Place::Offered { .. } | Place::Holding => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(n: u64) -> Shipping {
        Shipping {
            source: "/p".into(),
            directory: format!("tasks/{n}-t").into(),
        }
    }

    fn agent(n: u64) -> Recipient {
        Recipient::Session { session: n }
    }

    fn ask(queue: &mut Queue, n: u64) -> Turn {
        queue.ask(task(n), agent(n), AskedBy::ShipTask)
    }

    fn waiting(ahead: usize, first: u64) -> Turn {
        Turn::Waiting {
            ahead,
            first: agent(first),
        }
    }

    fn offered(entry: Option<Entry>) -> Option<Recipient> {
        entry.map(|entry| entry.agent)
    }

    #[test]
    fn one_at_a_time_in_the_order_they_asked() {
        let mut queue = Queue::default();
        assert_eq!(ask(&mut queue, 1), Turn::Yours);
        for n in 2..=7 {
            assert_eq!(ask(&mut queue, n), waiting(n as usize - 1, 1));
        }
        // Asking again changes nothing.
        assert_eq!(ask(&mut queue, 1), Turn::Yours);
        assert_eq!(ask(&mut queue, 3), waiting(2, 1));
        for n in 1..=6 {
            let (was, next) = queue.leave(&task(n), 0);
            assert!(was);
            assert_eq!(offered(next), Some(agent(n + 1)), "only the next is woken");
            assert_eq!(ask(&mut queue, n + 1), Turn::Yours);
        }
        assert_eq!(queue.leave(&task(7), 0), (true, None));
        assert!(queue.is_empty());
        assert_eq!(queue.leave(&task(7), 0), (false, None));
    }

    #[test]
    fn a_run_s_end_passes_on_only_a_turn_held() {
        let mut queue = Queue::default();
        ask(&mut queue, 1);
        ask(&mut queue, 2);
        ask(&mut queue, 3);
        assert_eq!(queue.run_ended(agent(2), 0), None, "it waits by ending its run");
        assert_eq!(offered(queue.run_ended(agent(1), 0)), Some(agent(2)));
        // The run it was offered the turn in ends before it sees the offer.
        assert_eq!(queue.run_ended(agent(2), 0), None);
        assert_eq!(ask(&mut queue, 1), waiting(2, 2), "it joins again at the end");
        assert_eq!(ask(&mut queue, 2), Turn::Yours);
    }

    #[test]
    fn an_offer_expires_and_a_turn_held_never_does() {
        let mut queue = Queue::default();
        ask(&mut queue, 1);
        ask(&mut queue, 2);
        ask(&mut queue, 3);
        assert_eq!(queue.expire(u64::MAX), None);
        queue.leave(&task(1), 100);
        assert_eq!(queue.expire(100 + OFFER_MS - 1), None);
        assert_eq!(offered(queue.expire(100 + OFFER_MS)), Some(agent(3)));
        assert_eq!(ask(&mut queue, 2), waiting(1, 3));
    }

    #[test]
    fn a_restart_offers_the_turn_again() {
        let mut queue = Queue::default();
        assert_eq!(queue.restarted(0), None);
        ask(&mut queue, 1);
        ask(&mut queue, 2);
        assert_eq!(offered(queue.restarted(5)), Some(agent(1)));
        assert_eq!(
            offered(queue.restarted(6)),
            Some(agent(1)),
            "an offer too: its run may have ended"
        );
        assert_eq!(ask(&mut queue, 1), Turn::Yours);
    }

    #[test]
    fn agents_that_are_gone_leave_the_line() {
        let mut queue = Queue::default();
        for n in 1..=4 {
            ask(&mut queue, n);
        }
        assert_eq!(queue.drop_agents(&[agent(3)], 0), None);
        assert_eq!(offered(queue.drop_agents(&[agent(1), agent(2)], 0)), Some(agent(4)));
    }

    #[test]
    fn a_task_resumed_in_another_session_keeps_its_place() {
        let mut queue = Queue::default();
        ask(&mut queue, 1);
        ask(&mut queue, 2);
        ask(&mut queue, 3);
        assert_eq!(queue.ask(task(2), agent(9), AskedBy::SubmitTask), waiting(1, 1));
        let next = queue.leave(&task(1), 0).1.unwrap();
        assert_eq!((next.agent, next.asked_by), (agent(9), AskedBy::SubmitTask));
    }
}
