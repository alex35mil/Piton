//! The user's work as Piton keeps it, with or without a tracker: items from Backlog to done, their comments, and their
//! order, the attempts at them, what of those landed, and what they wait for. The model and its rules live here;
//! `state/items.rs`, `state/attempts.rs`, `state/reviews.rs`, and `state/item_blockers.rs` keep it in the state database and are the only
//! writers. Every change of an item goes through `State::change_item` and its siblings, which check it against the project's
//! [`ItemRules`], every change of an attempt through `State::change_attempt` and its siblings, and every change of what blocks
//! an item through `State::change_item_blockers`. An item's state and its attempts change together.
//!
//! - [`item`]: an item, its number (`P-12`), kinds, states, and the changes there are.
//! - [`attempt`]: one line of work on an item: its stage, branches, and changes, and who may finish it.
//! - [`delivery`]: one branch on its way into another, its pull requests, and the merge once it landed.
//! - [`blocker`]: what an item waits for, and the end of a wait that its agent is to be told of.
//! - [`review`]: an attempt's reviews: their rounds, their reviewers, and what the agent answered.
//! - [`authorship`]: whose words a text is, kept so it can be signed when it's published, however much later.
//! - [`comment`]: an item's comments, and who may edit one.
//! - [`rank`]: an item's place in the user's order.
//! - [`rules`]: what a project's configuration says about its items (Priorities, label groups), and how items nest.
//! - [`shown`]: an item as the apps show it: its name, a board's card, and what the user can choose and do.
//! - [`page`]: an item's page, in parts.
//! - [`refusal`]: why a change was refused.
//!
//! A tracker's own items are `crate::tracker`'s, and what sessions work on today is `crate::relations`'.

mod attempt;
mod authorship;
mod blocker;
mod comment;
mod delivery;
mod item;
mod page;
mod rank;
mod refusal;
mod review;
mod rules;
mod shown;

#[cfg(test)]
pub(crate) use self::rules::LabelChoice;
#[cfg(test)]
pub(crate) use self::rules::tests::{
    github as github_rules, linear as linear_rules, plain as plain_rules, spaced as spaced_rules, with_odd_priorities,
};
pub use self::{
    attempt::{
        Attempt, AttemptBranches, AttemptChange, AttemptEvent, AttemptId, AttemptStage, AttemptStageChange, Finish,
        Landing, Progress, Reopened, Shipping, StageName, WorkedItem, check_done_without_attempt, shown,
    },
    authorship::{AuthoredText, Revision, WrittenWith},
    blocker::{
        BlockedBy, Blocker, BlockerChange, Blocking, Followed, Hold, NewBlocker, RemoteReading, SeenBlocker, WaitEnd,
        WaitOver, check_waive, held_up, issue_finished, waits,
    },
    comment::{Comment, CommentAuthor, CommentId},
    delivery::{
        AttemptEnd, Delivery, DeliveryEvent, DeliveryId, DeliveryState, DropDelivery, DropReason, ForgeRepository,
        Landed, Merge, MergeWay, NewPullRequest, PullRequest, PullRequestRead, PullRequestReading, ReadingOutcome,
    },
    item::{
        Beside, Edit, Item, ItemChange, ItemId, ItemKind, ItemNumber, ItemState, Mover, NewItem, StateChange, TaskKind,
        title,
    },
    page::{
        Became, Can, PageAttempt, PageBlocker, PageChange, PageComment, PageDelivery, PageDocument, PageFile, PageItem,
        PagePart, PageProblem, PagePullRequest, ShownDelivery,
    },
    rank::Rank,
    refusal::{ItemError, ItemRefusal},
    review::{
        NewReview, ReviewPass, ReviewPhase, ReviewRequest, ReviewResponse, ReviewRound, ReviewRoundId, ReviewRounds,
        Reviewed, ReviewerEnd, ReviewerOutcome, RoundReviewer, StartingReviewer, check_responses,
    },
    rules::{ItemRules, Nested, Priority, nests, same_label},
    shown::{
        BoardHead, BoardPart, Card, Choices, FoundItem, ItemLink, ShownPriority, Subtasks, item_name, moves,
        shown_labels,
    },
};
// What only callers name: new rows, and values they match on.
#[cfg_attr(
    not(test),
    expect(unused_imports, reason = "its callers come with the next Tasks of #1070")
)]
pub use self::{
    authorship::Writer,
    delivery::{DeliveryOutcome, FoundPullRequest, NewDelivery},
    item::KeptState,
    review::{ResponseOutcome, ReviewCycle, RoundOutcome},
};
