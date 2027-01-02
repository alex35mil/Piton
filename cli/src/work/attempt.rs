//! An attempt: one line of work on an item, with its stage, its branches, and its deliveries. There's normally one. Its
//! rules are here as pure functions; `state/attempts.rs` keeps the attempts and moves their item with them.
//!
//! ```text
//!   Planning ⇄ Implementing ⇄ Ready     live: the item is In Progress
//!        └──────────┼───────────┘
//!           ┌───────┴───────┐
//!           ▼               ▼
//!         Kept           Dropped        ended, until it's reopened
//! ```

use serde::{Deserialize, Serialize};

use super::{
    delivery::{
        Delivery, DeliveryId, DeliveryOutcome, DeliveryState, DropDelivery, Landed, NewDelivery, NewPullRequest,
    },
    item::{ItemId, ItemKind, Mover},
    refusal::ItemRefusal,
};
use crate::project::{
    identity::ProjectId,
    shipped::{Compared, ReadyContent, ShippedContent, StillReady},
};

/// An attempt's row, unique on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AttemptId(pub u64);

/// Where an attempt stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptStage {
    /// Until its plan is approved, or the work starts without one.
    Planning,
    /// Implementation, reviews, fixes, and conflicts.
    Implementing,
    /// Its result is reviewed and reported.
    Ready { content: ReadyContent },
    /// Its work is the item's result.
    Kept { at: u64 },
    /// Given up. What of it merged stays.
    Dropped { at: u64 },
}

/// A stage without its facts, as the history has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StageName {
    Planning,
    Implementing,
    Ready,
    Kept,
    Dropped,
}

/// What moves an attempt's stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptEvent {
    Plan,
    Implement,
    Report(ReadyContent),
    /// Its checkout was looked at: a run that changed ready work puts it back to Implementing.
    Compared {
        when: Compared,
        shipped: ShippedContent,
    },
    Keep {
        at: u64,
    },
    Drop {
        at: u64,
    },
    Reopen(Reopened),
}

/// The stage a reopened attempt goes on in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reopened {
    Planning,
    Implementing,
}

impl AttemptStage {
    pub fn name(&self) -> StageName {
        match self {
            AttemptStage::Planning => StageName::Planning,
            AttemptStage::Implementing => StageName::Implementing,
            AttemptStage::Ready { .. } => StageName::Ready,
            AttemptStage::Kept { .. } => StageName::Kept,
            AttemptStage::Dropped { .. } => StageName::Dropped,
        }
    }

    /// When it ended; none while it's live.
    pub fn ended_at(&self) -> Option<u64> {
        match self {
            AttemptStage::Planning | AttemptStage::Implementing | AttemptStage::Ready { .. } => None,
            AttemptStage::Kept { at } | AttemptStage::Dropped { at } => Some(*at),
        }
    }

    /// The stage after `event`.
    pub fn next(self, event: AttemptEvent) -> Result<AttemptStage, ItemRefusal> {
        use AttemptStage::{Dropped, Implementing, Kept, Planning, Ready};
        match (self, event) {
            (Planning | Implementing | Ready { .. }, AttemptEvent::Plan) => Ok(Planning),
            (Planning | Implementing | Ready { .. }, AttemptEvent::Implement) => Ok(Implementing),
            (Planning | Implementing | Ready { .. }, AttemptEvent::Report(content)) => Ok(Ready { content }),
            (Planning | Implementing | Ready { .. }, AttemptEvent::Keep { at }) => Ok(Kept { at }),
            (Planning | Implementing | Ready { .. }, AttemptEvent::Drop { at }) => Ok(Dropped { at }),
            (Planning | Implementing | Ready { .. }, AttemptEvent::Reopen(_)) => Err(ItemRefusal::AttemptLive),
            (Ready { content }, AttemptEvent::Compared { when, shipped }) => {
                Ok(match content.compared(when, shipped) {
                    StillReady::Yes(content) => Ready { content },
                    StillReady::Changed => Implementing,
                })
            }
            // A later run of ended work changes nothing either.
            (stage @ (Planning | Implementing | Kept { .. } | Dropped { .. }), AttemptEvent::Compared { .. }) => {
                Ok(stage)
            }
            (Kept { .. } | Dropped { .. }, AttemptEvent::Reopen(Reopened::Planning)) => Ok(Planning),
            (Kept { .. } | Dropped { .. }, AttemptEvent::Reopen(Reopened::Implementing)) => Ok(Implementing),
            (
                Kept { .. } | Dropped { .. },
                AttemptEvent::Plan
                | AttemptEvent::Implement
                | AttemptEvent::Report(_)
                | AttemptEvent::Keep { .. }
                | AttemptEvent::Drop { .. },
            ) => Err(ItemRefusal::AttemptEnded),
        }
    }
}

/// One stage an attempt had: only ever added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttemptStageChange {
    pub attempt: AttemptId,
    /// None: it started.
    pub was: Option<StageName>,
    pub became: StageName,
    pub by: Mover,
    pub at: u64,
}

/// The branches an attempt works on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptBranches {
    /// Not named yet.
    Unnamed,
    /// Its own branch, where it starts, and where it ships.
    Own {
        name: String,
        start: String,
        target: String,
    },
    /// For subtasks that ship into its target themselves.
    SubtasksIntoTarget { target: String },
    /// For subtasks that ship into its umbrella branch, which starts from the target and ships there. None until it's
    /// made.
    SubtasksIntoUmbrella { name: Option<String>, target: String },
}

impl AttemptBranches {
    /// The branch that's only this attempt's.
    pub fn name(&self) -> Option<&str> {
        match self {
            AttemptBranches::Unnamed | AttemptBranches::SubtasksIntoTarget { .. } => None,
            AttemptBranches::Own { name, .. } => Some(name),
            AttemptBranches::SubtasksIntoUmbrella { name, .. } => name.as_deref(),
        }
    }

    /// Refuses one with an empty branch name.
    pub fn checked(self) -> Result<Self, ItemRefusal> {
        let names = match &self {
            AttemptBranches::Unnamed => vec![],
            AttemptBranches::Own { name, start, target } => vec![name, start, target],
            AttemptBranches::SubtasksIntoTarget { target } => vec![target],
            AttemptBranches::SubtasksIntoUmbrella { name, target } => name.iter().chain([target]).collect(),
        };
        match names.iter().any(|name| name.trim().is_empty()) {
            true => Err(ItemRefusal::EmptyBranch),
            false => Ok(self),
        }
    }
}

/// How an attempt's work ships.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shipping {
    /// In one delivery, whose merge finishes it.
    Whole,
    /// In several, one after another. Only the user knows which is the last.
    InParts,
}

/// How far an attempt's deliveries are, all together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// One is on its way.
    UnderWay,
    /// None is, and something it meant to ship did. What was discarded and merged anyway doesn't count.
    Shipped,
    NothingShipped,
}

/// What a merge does to its attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Landing {
    /// The whole work shipped.
    Finishes,
    /// Nothing: more parts may come, or it isn't the attempt's work any more.
    Recorded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    pub id: AttemptId,
    pub item: ItemId,
    pub project: ProjectId,
    /// Its number in the item, from 1.
    pub number: u32,
    pub stage: AttemptStage,
    pub branches: AttemptBranches,
    pub shipping: Shipping,
    /// In order.
    pub deliveries: Vec<Delivery>,
    pub started_at: u64,
}

/// A change of one attempt. There's no other way to change one, but reading its pull request.
#[derive(Debug, Clone)]
pub enum AttemptChange {
    Plan,
    Implement,
    /// Its result is reviewed and reported.
    Report(ReadyContent),
    Compared {
        when: Compared,
        shipped: ShippedContent,
    },
    Branches(AttemptBranches),
    /// It ships in parts from now on.
    InParts,
    /// The work is complete, and nothing is left to merge.
    Finish,
    /// The user says it's done, though Piton found no merge.
    FinishUnseen,
    Drop,
    Reopen(Reopened),
    Deliver(NewDelivery),
    Submit(DeliveryId),
    /// Drops one delivery; the attempt goes on.
    DropDelivery {
        delivery: DeliveryId,
        why: DropDelivery,
    },
    /// A delivery landed.
    Land {
        delivery: DeliveryId,
        landed: Landed,
    },
    /// A delivery's pull request, which submits it.
    PullRequest {
        delivery: DeliveryId,
        pull: NewPullRequest,
    },
}

/// How an attempt's work got finished without its merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finish {
    /// Nothing is left to merge.
    Complete,
    /// It's done, though Piton found no merge.
    Unseen,
}

impl Finish {
    /// What moving an item to Done means when `by` does it. The user and the tracker say it's done, whatever Piton knows.
    pub fn of_item_moved(by: Mover) -> Self {
        match by {
            Mover::User | Mover::Tracker => Finish::Unseen,
            Mover::Agent | Mover::Piton => Finish::Complete,
        }
    }
}

/// What an item is for the rules of its attempts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkedItem {
    /// A Task without subtasks: its own deliveries are its result.
    Task,
    /// An Epic, a Task with subtasks, or a review: it can be complete with nothing of its own merged.
    Other,
}

impl WorkedItem {
    pub fn of(kind: ItemKind, has_subtasks: bool) -> Self {
        match (kind, has_subtasks) {
            (ItemKind::Task { .. }, false) => WorkedItem::Task,
            (ItemKind::Task { .. }, true) | (ItemKind::Epic | ItemKind::Review, _) => WorkedItem::Other,
        }
    }
}

impl Attempt {
    pub fn live(&self) -> bool {
        self.stage.ended_at().is_none()
    }

    pub fn delivery(&self, id: DeliveryId) -> Result<&Delivery, ItemRefusal> {
        let found = self.deliveries.iter().find(|delivery| delivery.id == id);
        found.ok_or(ItemRefusal::UnknownDelivery)
    }

    /// How far its deliveries are.
    pub fn progress(&self) -> Progress {
        self.deliveries
            .iter()
            .fold(Progress::NothingShipped, |progress, delivery| {
                match (progress, delivery.state.outcome()) {
                    (Progress::UnderWay, _) | (_, DeliveryOutcome::UnderWay) => Progress::UnderWay,
                    (Progress::Shipped, DeliveryOutcome::Shipped | DeliveryOutcome::Discarded)
                    | (Progress::NothingShipped, DeliveryOutcome::Shipped) => Progress::Shipped,
                    (Progress::NothingShipped, DeliveryOutcome::Discarded) => Progress::NothingShipped,
                }
            })
    }

    /// What it means for this attempt that `delivery`, as it was until now, landed.
    pub fn landing(&self, delivery: &Delivery) -> Landing {
        match (self.shipping, delivery.state.outcome()) {
            (Shipping::Whole, DeliveryOutcome::UnderWay) => Landing::Finishes,
            (Shipping::Whole, DeliveryOutcome::Shipped | DeliveryOutcome::Discarded)
            | (Shipping::InParts, DeliveryOutcome::UnderWay | DeliveryOutcome::Shipped | DeliveryOutcome::Discarded) => {
                Landing::Recorded
            }
        }
    }

    /// Refuses a change of work that ended.
    pub fn check_live(&self) -> Result<(), ItemRefusal> {
        match self.live() {
            true => Ok(()),
            false => Err(ItemRefusal::AttemptEnded),
        }
    }

    /// Whether `by` can finish this attempt at `item` without a merge doing it.
    pub fn check_finish(&self, item: WorkedItem, finish: Finish, by: Mover) -> Result<(), ItemRefusal> {
        self.check_live()?;
        match (finish, self.progress(), item, by) {
            (Finish::Unseen, _, _, Mover::User | Mover::Tracker) => Ok(()),
            (Finish::Unseen, _, _, Mover::Agent | Mover::Piton) => Err(ItemRefusal::OnlyUserFinishes),
            (Finish::Complete, Progress::UnderWay, _, _) => Err(ItemRefusal::NotMerged),
            (Finish::Complete, Progress::Shipped | Progress::NothingShipped, WorkedItem::Other, _) => Ok(()),
            (Finish::Complete, Progress::NothingShipped, WorkedItem::Task, _) => Err(ItemRefusal::NothingMerged),
            (Finish::Complete, Progress::Shipped, WorkedItem::Task, Mover::User | Mover::Tracker) => Ok(()),
            (Finish::Complete, Progress::Shipped, WorkedItem::Task, Mover::Agent | Mover::Piton) => {
                Err(ItemRefusal::OnlyUserFinishes)
            }
        }
    }

    /// Whether this attempt at `item` can be set to ship in parts: before anything of it was submitted.
    pub fn check_in_parts(&self, item: WorkedItem) -> Result<(), ItemRefusal> {
        self.check_live()?;
        match item {
            WorkedItem::Task => {}
            WorkedItem::Other => return Err(ItemRefusal::OnlyTasksHaveParts),
        }
        // Whatever became of it since.
        let submitted = |delivery: &Delivery| match &delivery.state {
            DeliveryState::Submitted | DeliveryState::Merged(_) | DeliveryState::MergedAnyway { .. } => true,
            DeliveryState::Open | DeliveryState::Dropped(_) => delivery.submitted_at.is_some(),
        };
        match self.shipping {
            Shipping::Whole if self.deliveries.iter().any(submitted) => Err(ItemRefusal::AlreadySubmitted),
            Shipping::Whole | Shipping::InParts => Ok(()),
        }
    }

    /// How a reopened attempt at `item` ships: a Task that shipped whole goes on in parts, with what shipped as its first.
    /// One in parts can't go on once its item has subtasks.
    pub fn reopened_shipping(&self, item: WorkedItem) -> Result<Shipping, ItemRefusal> {
        match (self.shipping, item, self.progress()) {
            (Shipping::Whole, WorkedItem::Task, Progress::Shipped) => Ok(Shipping::InParts),
            (Shipping::Whole, WorkedItem::Task, Progress::UnderWay | Progress::NothingShipped)
            | (Shipping::Whole, WorkedItem::Other, _) => Ok(Shipping::Whole),
            (Shipping::InParts, WorkedItem::Task, _) => Ok(Shipping::InParts),
            (Shipping::InParts, WorkedItem::Other, _) => Err(ItemRefusal::PartsAndSubtasks),
        }
    }

    /// Its parts, in order: a delivery dropped before the attempt shipped in parts isn't one, also when it merged anyway.
    pub fn parts(&self) -> impl Iterator<Item = &Delivery> {
        self.deliveries.iter().filter(|delivery| delivery.title.is_some())
    }
}

/// Whether `by` can move `item` to Done while no attempt at it is live. Work that never started here may be done elsewhere,
/// but a Task whose attempts all ended is done only when the user or the tracker says so.
pub fn check_done_without_attempt(item: WorkedItem, started: bool, by: Mover) -> Result<(), ItemRefusal> {
    match (item, started, by) {
        (WorkedItem::Task, true, Mover::Agent | Mover::Piton) => Err(ItemRefusal::OnlyUserFinishes),
        (WorkedItem::Task, true, Mover::User | Mover::Tracker)
        | (WorkedItem::Task, false, _)
        | (WorkedItem::Other, _, _) => Ok(()),
    }
}

impl StageName {
    /// How far live work at this stage is, from 0; none of work that ended.
    pub fn far(self) -> Option<u8> {
        match self {
            StageName::Planning => Some(0),
            StageName::Implementing => Some(1),
            StageName::Ready => Some(2),
            StageName::Kept | StageName::Dropped => None,
        }
    }
}

/// The attempt an item shows, of all it had: the live one that's furthest, and the newest of equals.
pub fn shown(attempts: &[Attempt]) -> Option<&Attempt> {
    attempts
        .iter()
        .filter_map(|attempt| Some(((attempt.stage.name().far()?, attempt.number), attempt)))
        .max_by_key(|(place, _)| *place)
        .map(|(_, attempt)| attempt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shipped(bytes: &str) -> ShippedContent {
        ShippedContent::for_test("p-1", &[("a.rs", bytes)])
    }

    fn ready(bytes: &str) -> AttemptStage {
        AttemptStage::Ready {
            content: ReadyContent::Recorded {
                shipped: shipped(bytes),
            },
        }
    }

    const UNREAD: AttemptStage = AttemptStage::Ready {
        content: ReadyContent::Unread,
    };

    /// Every stage with every event.
    #[test]
    fn live_work_moves_freely_and_ended_work_only_reopens() {
        let live = [AttemptStage::Planning, AttemptStage::Implementing, ready("1"), UNREAD];
        let ended = [AttemptStage::Kept { at: 1 }, AttemptStage::Dropped { at: 1 }];
        let moves = [
            (AttemptEvent::Plan, AttemptStage::Planning),
            (AttemptEvent::Implement, AttemptStage::Implementing),
            (AttemptEvent::Report(ReadyContent::Unread), UNREAD),
            (AttemptEvent::Keep { at: 9 }, AttemptStage::Kept { at: 9 }),
            (AttemptEvent::Drop { at: 9 }, AttemptStage::Dropped { at: 9 }),
        ];
        let reopen = [
            (Reopened::Planning, AttemptStage::Planning),
            (Reopened::Implementing, AttemptStage::Implementing),
        ];
        for (event, after) in moves {
            for stage in &live {
                assert_eq!(stage.clone().next(event.clone()), Ok(after.clone()), "{stage:?}");
            }
            for stage in &ended {
                let refused = stage.clone().next(event.clone());
                assert_eq!(refused, Err(ItemRefusal::AttemptEnded), "{stage:?}");
            }
        }
        for (to, after) in reopen {
            for stage in &live {
                let refused = stage.clone().next(AttemptEvent::Reopen(to));
                assert_eq!(refused, Err(ItemRefusal::AttemptLive), "{stage:?}");
            }
            for stage in &ended {
                assert_eq!(stage.clone().next(AttemptEvent::Reopen(to)), Ok(after.clone()));
            }
        }
        // Looking at the checkout moves only ready work.
        for when in [Compared::Launched, Compared::Settled] {
            for stage in [AttemptStage::Planning, AttemptStage::Implementing]
                .iter()
                .chain(&ended)
            {
                let shipped = shipped("2");
                assert_eq!(
                    stage.clone().next(AttemptEvent::Compared { when, shipped }),
                    Ok(stage.clone())
                );
            }
        }
    }

    /// Today's rule for workflow entities (`relations/stage.rs`), for attempts.
    #[test]
    fn ready_work_goes_back_only_when_a_run_changed_it() {
        let after = |stage: AttemptStage, when, shipped| stage.next(AttemptEvent::Compared { when, shipped }).unwrap();
        assert_eq!(
            after(ready("1"), Compared::Settled, shipped("1")),
            ready("1"),
            "a question"
        );
        assert_eq!(
            after(ready("1"), Compared::Settled, shipped("2")),
            AttemptStage::Implementing,
            "an edit"
        );
        let main = ShippedContent::for_test("main", &[]);
        assert_eq!(after(ready("1"), Compared::Settled, main), ready("1"), "another branch");
        assert_eq!(
            after(ready("1"), Compared::Launched, shipped("2")),
            ready("1"),
            "told at the next settled run"
        );
        for when in [Compared::Launched, Compared::Settled] {
            assert_eq!(after(UNREAD, when, shipped("1")), ready("1"));
        }
    }
}
