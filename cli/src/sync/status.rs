//! An item's Status on a tracker: the one Piton works out for it, and what one that was set there does to the item.

use crate::{
    relations::{Lifecycle, TrackerItemStatus},
    session::context::PullState,
    work::{Attempt, DeliveryState, ItemState, StageName, shown},
};

/// An item's Status on the tracker; none when it has none there.
pub type Status = Option<TrackerItemStatus>;

/// The Status of an item at `state` with these attempts. Ready work is in review while its newest pull request is open, and
/// one whose state nobody reported yet is. So a stage that changes may leave the Status as it was.
pub fn worked_out(state: ItemState, attempts: &[Attempt]) -> Lifecycle {
    match state {
        ItemState::InProgress => match shown(attempts) {
            Some(attempt) if attempt.stage.name() == StageName::Ready && in_review(attempt) => Lifecycle::InReview,
            Some(_) | None => Lifecycle::InProgress,
        },
        ItemState::Backlog | ItemState::Todo | ItemState::Done | ItemState::Canceled => lifecycle(state),
    }
}

fn in_review(attempt: &Attempt) -> bool {
    let Some(delivery) = attempt.deliveries.last() else {
        return false;
    };
    match delivery.state {
        DeliveryState::Submitted => {
            delivery
                .pull_requests
                .last()
                .is_some_and(|pull| match pull.read.map(|read| read.state) {
                    Some(PullState::Open | PullState::Draft) | None => true,
                    Some(PullState::Merged | PullState::Closed) => false,
                })
        }
        DeliveryState::Open
        | DeliveryState::Merged(_)
        | DeliveryState::MergedAnyway { .. }
        | DeliveryState::Dropped(_) => false,
    }
}

/// The Status of an item at `state` that nobody works on in Piton.
pub fn lifecycle(state: ItemState) -> Lifecycle {
    match state {
        ItemState::Backlog => Lifecycle::Backlog,
        ItemState::Todo => Lifecycle::Todo,
        ItemState::InProgress => Lifecycle::InProgress,
        ItemState::Done => Lifecycle::Done,
        ItemState::Canceled => Lifecycle::Canceled,
    }
}

/// What a Status set on the tracker does to an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taken {
    Moves(ItemState),
    /// It stands on the tracker, and the item stays as it is.
    Stands,
}

/// What `status`, set on the tracker, does to an item that `worked_on` says an attempt at is live.
pub fn taken(status: &Status, worked_on: bool) -> Taken {
    let lifecycle = match status {
        Some(TrackerItemStatus::Lifecycle { lifecycle }) => *lifecycle,
        Some(TrackerItemStatus::Unmapped { .. }) | None => return Taken::Stands,
    };
    match (lifecycle, worked_on) {
        (Lifecycle::Done, _) => Taken::Moves(ItemState::Done),
        (Lifecycle::Canceled, _) => Taken::Moves(ItemState::Canceled),
        (Lifecycle::Backlog | Lifecycle::Todo | Lifecycle::InProgress | Lifecycle::InReview, true) => Taken::Stands,
        (Lifecycle::Backlog, false) => Taken::Moves(ItemState::Backlog),
        (Lifecycle::Todo, false) => Taken::Moves(ItemState::Todo),
        (Lifecycle::InProgress | Lifecycle::InReview, false) => Taken::Moves(ItemState::InProgress),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_status_on_the_tracker_does() {
        use Lifecycle::*;
        let does = |lifecycle, worked_on| taken(&Some(TrackerItemStatus::Lifecycle { lifecycle }), worked_on);
        for (status, state) in [
            (Backlog, ItemState::Backlog),
            (Todo, ItemState::Todo),
            (InProgress, ItemState::InProgress),
            (InReview, ItemState::InProgress),
        ] {
            assert_eq!(does(status, false), Taken::Moves(state));
            assert_eq!(does(status, true), Taken::Stands);
        }
        for worked_on in [false, true] {
            assert_eq!(does(Done, worked_on), Taken::Moves(ItemState::Done));
            assert_eq!(does(Canceled, worked_on), Taken::Moves(ItemState::Canceled));
            let unmapped = TrackerItemStatus::Unmapped { name: "QA".into() };
            assert_eq!(taken(&Some(unmapped), worked_on), Taken::Stands);
            assert_eq!(taken(&None, worked_on), Taken::Stands);
        }
    }
}
