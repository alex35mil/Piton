//! What an item waits for: another item, of any project, or an issue on a tracker that Piton only knows about. The rules
//! are here as pure functions; `state/item_blockers.rs` keeps the relations and what an attempt's agent is still to be told.
//!
//! A relation stays when its blocker finishes. Whether it holds the item up is worked out from the blocker each time
//! ([`Hold`]), so a blocker that's reopened blocks again.

use serde::{Deserialize, Serialize};

use super::{
    attempt::{AttemptId, StageName},
    item::{ItemId, Mover},
    refusal::ItemRefusal,
};
use crate::{
    project::identity::ProjectId,
    relations::{
        TrackerItemId, TrackerItemStatus,
        blocker::{Standing, finished},
    },
    tracker::connection::Period,
};

/// What blocks an item, by its number or ID.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockedBy {
    Item(ItemId),
    /// A tracker's issue that isn't an item: a teammate's, say.
    Issue(TrackerItemId),
}

/// What blocks an item, as known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocking {
    /// An item, with its project, which can be another one than the blocked item's.
    Item {
        item: ItemId,
        project: ProjectId,
    },
    Issue {
        issue: TrackerItemId,
        followed: Followed,
    },
}

/// Whether Piton still hears of an issue it waits for. One it doesn't stays as far as it was when last read: guessing that
/// it's finished could start work too early. So an open one holds the item up until the user says to go on, or it's removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Followed {
    /// On the tracker its project is connected to.
    Read,
    /// Deleted there, or no longer readable.
    Gone,
    /// It was last followed through a tracker that isn't connected now. Connecting that one again follows it again, and so
    /// does adding it again through the connected one.
    Disconnected,
}

/// What a read of the tracker says of an issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteReading {
    Standing(Standing),
    /// It isn't there, or can't be read any more.
    Gone,
}

impl Blocking {
    pub fn named(&self) -> BlockedBy {
        match self {
            Blocking::Item { item, .. } => BlockedBy::Item(*item),
            Blocking::Issue { issue, .. } => BlockedBy::Issue(issue.clone()),
        }
    }

    /// What the agents of `project` see of it. The one place that decides it.
    pub fn seen_in(&self, project: ProjectId) -> SeenBlocker {
        match self {
            Blocking::Item { project: its, .. } if *its != project => SeenBlocker::Elsewhere,
            Blocking::Item { .. } | Blocking::Issue { .. } => SeenBlocker::Named(self.named()),
        }
    }
}

/// A blocker as the agents of the blocked item's project see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeenBlocker {
    /// Their own project's, or an issue on a tracker.
    Named(BlockedBy),
    /// An item of another project. How it stands is all they learn.
    Elsewhere,
}

/// What a blocker does to the item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Hold {
    /// The item waits for it.
    Waits,
    /// It's open, and the user said to go on without waiting.
    Waived,
    /// It's done or canceled.
    Finished,
}

impl Hold {
    /// A waiver ends when its blocker finishes, so there's none of a finished one.
    pub fn of(finished: bool, waived: bool) -> Self {
        match (finished, waived) {
            (true, _) => Hold::Finished,
            (false, true) => Hold::Waived,
            (false, false) => Hold::Waits,
        }
    }
}

/// One blocker of an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocker {
    pub by: Blocking,
    pub hold: Hold,
}

/// Whether an item with these blockers waits.
pub fn waits(blockers: &[Blocker]) -> bool {
    blockers.iter().any(|blocker| match blocker.hold {
        Hold::Waits => true,
        Hold::Waived | Hold::Finished => false,
    })
}

/// A blocker to add. An issue comes with how far it is, as just read on the tracker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewBlocker {
    Item(ItemId),
    Issue {
        issue: TrackerItemId,
        /// The connection it was read through.
        through: Period,
        standing: Standing,
        at: u64,
    },
}

/// A change of what blocks an item. There's no other way to change that, but a blocker's own state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockerChange {
    Add(NewBlocker),
    Remove {
        blocker: BlockedBy,
        /// The attempt whose own agent removes it: that one knows, and isn't told.
        by_attempt: Option<AttemptId>,
    },
    /// The user said to go on despite the ones open now. One added later blocks again.
    Waive,
}

/// Only the user says to go on without waiting, also when an agent passes on their word.
pub fn check_waive(by: Mover) -> Result<(), ItemRefusal> {
    match by {
        Mover::User => Ok(()),
        Mover::Agent | Mover::Tracker | Mover::Piton => Err(ItemRefusal::OnlyUserWaives),
    }
}

/// Whether a tracker's issue is finished: by its Status, else by whether the tracker has it closed.
pub fn issue_finished(standing: Standing) -> bool {
    match standing {
        Standing::Status { lifecycle } => finished(&TrackerItemStatus::Lifecycle { lifecycle }).unwrap_or(false),
        Standing::Open => false,
        Standing::Closed => true,
    }
}

/// How an item's wait ended, as its agent may hear it. Kept as JSON until the agent was told.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitEnd {
    /// The last blocker finished.
    Finished(SeenBlocker),
    /// The last relation was removed.
    Removed(SeenBlocker),
}

/// A wait that's over, and the agent of this attempt hasn't been told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitOver {
    pub attempt: AttemptId,
    pub item: ItemId,
    pub end: WaitEnd,
}

/// Whether an attempt at this stage still has work to do that a blocker holds up.
pub fn held_up(stage: StageName) -> bool {
    match stage {
        StageName::Planning | StageName::Implementing => true,
        StageName::Ready | StageName::Kept | StageName::Dropped => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relations::Lifecycle;

    #[test]
    fn only_the_user_says_to_go_on() {
        assert_eq!(check_waive(Mover::User), Ok(()));
        for by in [Mover::Agent, Mover::Tracker, Mover::Piton] {
            assert_eq!(check_waive(by), Err(ItemRefusal::OnlyUserWaives), "{by:?}");
        }
    }

    #[test]
    fn another_projects_item_has_no_name() {
        let (own, other) = (ProjectId(1), ProjectId(2));
        let item = |project| Blocking::Item {
            item: ItemId(7),
            project,
        };
        assert_eq!(item(own).seen_in(own), SeenBlocker::Named(BlockedBy::Item(ItemId(7))));
        let end = WaitEnd::Finished(item(other).seen_in(own));
        assert_eq!(serde_json::to_string(&end).unwrap(), r#"{"finished":"elsewhere"}"#);
        let issue = TrackerItemId::parse("github:acme/app#3").unwrap();
        let followed = Blocking::Issue {
            issue: issue.clone(),
            followed: Followed::Gone,
        };
        assert_eq!(followed.seen_in(own), SeenBlocker::Named(BlockedBy::Issue(issue)));
    }

    #[test]
    fn an_issue_is_finished_by_its_status_else_when_its_closed() {
        for (lifecycle, is) in [
            (Lifecycle::Backlog, false),
            (Lifecycle::Todo, false),
            (Lifecycle::InProgress, false),
            (Lifecycle::InReview, false),
            (Lifecycle::Done, true),
            (Lifecycle::Canceled, true),
        ] {
            assert_eq!(issue_finished(Standing::Status { lifecycle }), is, "{lifecycle:?}");
        }
        assert!(!issue_finished(Standing::Open));
        assert!(issue_finished(Standing::Closed));
    }
}
