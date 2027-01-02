//! Why a change of an item was refused ([`ItemRefusal`]), with what the caller needs to tell the user, and the one error
//! the items' operations return ([`ItemError`]).

use std::path::PathBuf;

use super::item::ItemKind;
use crate::{project::identity::ProjectId, review_report::Signoff};

/// A change that breaks the items' rules. Nothing changed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ItemRefusal {
    #[error("no project {project}")]
    UnknownProject { project: ProjectId },
    #[error("no such item")]
    UnknownItem,
    #[error("no such comment")]
    UnknownComment,
    #[error("a title can't be empty")]
    EmptyTitle,
    #[error("a title is one line")]
    TitleNotOneLine,
    #[error("a comment can't be empty")]
    EmptyComment,
    /// The rules given are from the configuration of another project than the item's, whose source is at `rules`.
    #[error("those are the rules of {}, and the item is in another project", rules.display())]
    AnotherProjectsRules { rules: PathBuf },
    /// The words an edit was written from aren't there any more. `now` is what is, and `refused` what the edit would have
    /// put there, so the caller can merge the two or show them.
    #[error("it changed since you read it; it's now: {now}")]
    Changed { now: String, refused: String },
    #[error("only a Task has a kind such as feature or bugfix")]
    NotATask,
    /// `names`: the project's Priorities, the most urgent first.
    #[error("there's no Priority {place}: this project has {}", names.join(", "))]
    UnknownPriority { place: u32, names: Vec<String> },
    /// The two items are in different projects.
    #[error("that item is in another project")]
    AnotherProject,
    #[error("{} has no parent", match kind {
        ItemKind::Epic => "an Epic",
        ItemKind::Review => "a review",
        ItemKind::Task { .. } => "this Task",
    })]
    TakesNoParent { kind: ItemKind },
    #[error("a review has no subtasks")]
    ReviewAsParent,
    #[error("an item can't be its own parent")]
    OwnParent,
    /// A subtask has no subtasks: an Epic has Tasks, and a Task has subtasks.
    #[error("subtasks can't have subtasks of their own")]
    TooDeep,
    #[error("a label is one line that isn't empty")]
    NotALabel,
    /// The label belongs to a group that isn't for this type of item.
    #[error("the label {name:?} isn't for this type of item")]
    LabelNotForItem { name: String },
    #[error("the label {name:?} follows the item's kind; change the kind instead")]
    KindLabel { name: String },
    /// Several of a group that allows one.
    #[error("an item has only one of these labels: {}", names.join(", "))]
    OnlyOneLabel { names: Vec<String> },
    #[error("an item can't be moved beside itself")]
    BesideItself,
    #[error("an agent can't edit the user's comment")]
    UsersComment,
    #[error("only {name} can edit this comment, on the tracker")]
    PersonsComment { name: String },

    // Attempts and deliveries.
    #[error("no such attempt")]
    UnknownAttempt,
    #[error("this attempt has no such delivery")]
    UnknownDelivery,
    /// Backlog or Todo, while an attempt is live.
    #[error("it's being worked on: finish or drop that first")]
    WorkedOn,
    #[error("it's done or canceled: reopen it first")]
    ItemClosed,
    /// The item has a kept attempt, which goes on instead of a new one.
    #[error("it has a finished attempt: reopen that one")]
    HasKept,
    #[error("only its last attempt can be reopened")]
    NotLastAttempt,
    #[error("an item with subtasks has one attempt at a time")]
    OneAttemptWithSubtasks,
    #[error("it has several attempts under way, so it can't have subtasks")]
    SeveralAttempts,
    #[error("work that ships in parts can't have subtasks")]
    PartsAndSubtasks,
    #[error("this attempt ended: reopen it first")]
    AttemptEnded,
    #[error("this attempt hasn't ended")]
    AttemptLive,
    #[error("a branch needs a name")]
    EmptyBranch,
    #[error("another attempt works on the branch {branch}")]
    BranchTaken { branch: String },
    #[error("its branches can't change once it has a delivery")]
    BranchesFixed,
    #[error("only a Task without subtasks ships in parts")]
    OnlyTasksHaveParts,
    #[error("it was submitted as a whole, so it can't ship in parts")]
    AlreadySubmitted,
    #[error("another delivery of it is under way")]
    DeliveryUnderWay,
    #[error("a part needs a title that says what it does")]
    PartWithoutTitle,
    #[error("only a part has a title of its own")]
    WholeWithTitle,
    #[error("this delivery has merged")]
    DeliveryMerged,
    #[error("this delivery was dropped")]
    DeliveryDropped,
    /// Finishing work whose delivery is under way.
    #[error("its delivery hasn't merged")]
    NotMerged,
    #[error("nothing of it has merged")]
    NothingMerged,
    #[error("only the user can say that it's done")]
    OnlyUserFinishes,
    #[error("{repository}#{number} is another delivery's pull request")]
    PullRequestTaken { repository: String, number: u64 },

    // Reviews.
    #[error("no such review round")]
    UnknownRound,
    #[error("that round has no reviewer {position}")]
    UnknownReviewer { position: u32 },
    #[error("that reviewer isn't running any more")]
    ReviewerEnded,
    #[error("that reviewer has no report to answer")]
    NoReport,
    #[error("say what changed since the last review")]
    NewReviewWithoutReason,
    #[error("{round} blocked, so the next one verifies its fixes: a new review is possible only after that")]
    FixesNotVerified { round: String },
    #[error("these reviews are finished ({round}, {}): another one needs what changed since", match signoff {
        Signoff::Approved => "approved",
        Signoff::Blocked => "blocked",
    })]
    ReviewFinished { round: String, signoff: Signoff },
    /// An attempt in parts has no branch to review before the next part starts.
    #[error("no part of it is under way: start the next one first")]
    BetweenParts,
    #[error("the review has no finding {id}")]
    UnknownFinding { id: String },
    #[error("finding {id} has more than one response")]
    AnsweredTwice { id: String },
    #[error("the response to finding {id} doesn't say why")]
    ResponseWithoutWhy { id: String },

    // Blockers.
    #[error("an item can't block itself")]
    BlocksItself,
    /// Its title and reference have to be kept before something can wait for it.
    #[error("Piton doesn't know that issue")]
    UnknownIssue,
    /// An issue is known through its project's connection.
    #[error("this project isn't connected to a tracker: see `piton tracker status`")]
    NoTracker,
    /// The issue was read before its tracker was disconnected, or another one connected.
    #[error("this project's connection to its tracker changed since that issue was read: read it again")]
    ConnectionChanged,
    #[error("that issue isn't on the tracker this project is connected to")]
    NotOnTracker,
    #[error("that issue is another item already")]
    IssueTaken,
    #[error("this item's link to that issue is through a tracker that isn't connected now")]
    LinkSetAside,
    #[error("this item has an issue on the tracker already")]
    HasCopy,
    #[error("only the user can say to go on without waiting")]
    OnlyUserWaives,

    // Its copy on a tracker.
    #[error("no issue for this item is in doubt")]
    NothingUnsure,
    #[error("that question was answered already, or its tracker isn't connected")]
    UnknownQuestion,
    /// Piton's side isn't what the user saw when they answered.
    #[error("the item changed since you were asked: look at it again")]
    QuestionChanged,
    #[error("only a title or a text can be written anew")]
    NotWords,
}

#[derive(Debug, thiserror::Error)]
pub enum ItemError {
    #[error(transparent)]
    Refused(#[from] ItemRefusal),
    #[error(transparent)]
    State(#[from] crate::state::StateError),
}
