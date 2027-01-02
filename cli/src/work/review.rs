//! Reviews of an attempt: rounds, the reviewers in each, and what the agent answered. The rules are here as pure functions;
//! `state/reviews.rs` keeps the rounds.
//!
//! A phase's rounds form cycles. One is a review and, when that blocked, one verification of its fixes:
//!
//! ```text
//!   none ──▶ review ─┬─ approved ───────────────────────▶ finished ──▶ another review (plan and final: with a reason)
//!                    └─ blocked ──▶ one verification ───▶
//! ```
//!
//! A round without a report is no pass: the next one runs the same pass again. Two that failed in a row are a reason to
//! ask the user.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::{
    attempt::{Attempt, AttemptId, Shipping},
    delivery::{Delivery, DeliveryId, DeliveryOutcome},
    refusal::ItemRefusal,
};
use crate::{
    review_report::{ReviewReport, Signoff},
    session::subagent::{Subagent, SubagentModel},
    work_files::SCRATCH,
};

/// A round's row, unique on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ReviewRoundId(pub u64);

/// What is reviewed. Each phase has rounds and cycles of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewPhase {
    Plan,
    /// Work that isn't finished.
    Interim,
    /// The result, before it ships.
    Final,
    /// How a conflict with the target is to be resolved.
    ConflictPlan,
    /// The merge that resolved it.
    ConflictMerge,
}

impl ReviewPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            ReviewPhase::Plan => "plan",
            ReviewPhase::Interim => "interim",
            ReviewPhase::Final => "final",
            ReviewPhase::ConflictPlan => "conflict-plan",
            ReviewPhase::ConflictMerge => "conflict-merge",
        }
    }
}

/// Why a finished cycle is opened again: what changed since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewReview(String);

impl NewReview {
    pub fn new(reason: &str) -> Result<Self, ItemRefusal> {
        match reason.trim().is_empty() {
            true => Err(ItemRefusal::NewReviewWithoutReason),
            false => Ok(Self(reason.into())),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The review that's asked for. Only a plan's and a final one need a reason to be repeated: each of the others has a new
/// subject.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewRequest {
    Plan { new_review: Option<NewReview> },
    Interim,
    Final { new_review: Option<NewReview> },
    ConflictPlan,
    ConflictMerge,
}

impl ReviewRequest {
    pub fn phase(&self) -> ReviewPhase {
        match self {
            ReviewRequest::Plan { .. } => ReviewPhase::Plan,
            ReviewRequest::Interim => ReviewPhase::Interim,
            ReviewRequest::Final { .. } => ReviewPhase::Final,
            ReviewRequest::ConflictPlan => ReviewPhase::ConflictPlan,
            ReviewRequest::ConflictMerge => ReviewPhase::ConflictMerge,
        }
    }
}

/// What a round does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewPass {
    Review {
        /// Why, after a finished cycle.
        new_review: Option<NewReview>,
    },
    /// Checks only the fixes of a round that blocked.
    Verification { of: ReviewRoundId },
}

/// Whose work a round looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reviewed {
    /// The whole attempt's.
    Attempt,
    /// One part's.
    Part(DeliveryId),
}

/// A reviewer a round starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartingReviewer {
    Runs(SubagentModel),
    /// The model that was asked for can't be used, so nothing runs. The round still counts as a failed one.
    Unavailable {
        asked: String,
    },
}

/// How a running reviewer ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewerEnd {
    Reported(ReviewReport),
    /// It failed, was stopped by the user, or answered with no valid report.
    Failed,
}

/// Where a reviewer stands, with the subagent it runs as. One that never ran has none, and neither has one from before Piton
/// kept them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewerOutcome {
    Running {
        subagent: Subagent,
    },
    Reported {
        subagent: Option<Subagent>,
        report: ReviewReport,
        /// A finding without a response was accepted.
        responses: Vec<ReviewResponse>,
    },
    Failed {
        subagent: Option<Subagent>,
    },
    /// Its session's pi ended first. It counts neither as a pass nor as a failure.
    Stopped {
        subagent: Subagent,
    },
}

/// A reviewer in a round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoundReviewer {
    /// Its place among the round's, from 1.
    pub position: u32,
    /// Its model, as shown.
    pub model: String,
    pub outcome: ReviewerOutcome,
}

/// What the agent says to a finding it doesn't simply fix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewResponse {
    /// The finding's, such as `F1`.
    pub id: String,
    pub outcome: ResponseOutcome,
    pub explanation: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResponseOutcome {
    /// It's wrong, or not worth acting on.
    Rejected,
    /// Only the user can settle it.
    NeedsDecision,
}

/// Refuses responses that don't each answer a finding of `report` of their own.
pub fn check_responses(report: &ReviewReport, responses: &[ReviewResponse]) -> Result<(), ItemRefusal> {
    for (index, response) in responses.iter().enumerate() {
        let id = response.id.clone();
        if !report.findings().iter().any(|finding| finding.id == id) {
            return Err(ItemRefusal::UnknownFinding { id });
        }
        if responses[..index].iter().any(|other| other.id == id) {
            return Err(ItemRefusal::AnsweredTwice { id });
        }
        if response.explanation.trim().is_empty() {
            return Err(ItemRefusal::ResponseWithoutWhy { id });
        }
    }
    Ok(())
}

/// One round of an attempt's reviews.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewRound {
    pub id: ReviewRoundId,
    pub attempt: AttemptId,
    pub reviewed: Reviewed,
    pub phase: ReviewPhase,
    /// In its phase, from 1; each part counts anew.
    pub number: u32,
    pub pass: ReviewPass,
    pub at: u64,
    /// In the user's order, from the round's start.
    pub reviewers: Vec<RoundReviewer>,
}

/// What became of a round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoundOutcome {
    Running,
    Signed(Signoff),
    Failed,
    Stopped,
}

impl ReviewRound {
    /// As agents and the user know it: `final-003`.
    pub fn name(&self) -> String {
        format!("{}-{:03}", self.phase.as_str(), self.number)
    }

    /// Where its logs and what its reviewers were given are, in the attempt's work folder: under what Piton doesn't save.
    /// Named for the row, since two parts can each have a `final-001`, and it stays when a round becomes the first part's.
    pub fn log_folder(&self) -> PathBuf {
        PathBuf::from(SCRATCH)
            .join("reviews")
            .join(format!("{}-{}", self.id.0, self.phase.as_str()))
    }

    /// It has a signoff once every reviewer reported, and blocks when one of them does.
    pub fn outcome(&self) -> RoundOutcome {
        use RoundOutcome::{Failed, Running, Signed, Stopped};
        let of = |reviewer: &RoundReviewer| match &reviewer.outcome {
            ReviewerOutcome::Running { .. } => Running,
            ReviewerOutcome::Reported { report, .. } => Signed(report.signoff()),
            ReviewerOutcome::Failed { .. } => Failed,
            ReviewerOutcome::Stopped { .. } => Stopped,
        };
        self.reviewers
            .iter()
            .map(of)
            .reduce(|round, reviewer| match (round, reviewer) {
                (Running, _) | (_, Running) => Running,
                (Failed, _) | (_, Failed) => Failed,
                (Stopped, _) | (_, Stopped) => Stopped,
                (Signed(Signoff::Blocked), Signed(_)) | (Signed(_), Signed(Signoff::Blocked)) => {
                    Signed(Signoff::Blocked)
                }
                (Signed(Signoff::Approved), Signed(Signoff::Approved)) => Signed(Signoff::Approved),
            })
            // A round always has a reviewer.
            .unwrap_or(Failed)
    }
}

/// Where a phase's reviews stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewCycle<'a> {
    /// No round had a report.
    None,
    /// It blocked, and its fixes aren't verified.
    AwaitingVerification {
        review: &'a ReviewRound,
    },
    Finished {
        last: &'a ReviewRound,
        signoff: Signoff,
    },
}

/// The rounds of one phase that count together now, the oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewRounds(Vec<ReviewRound>);

/// This many failed rounds in a row are a reason to ask the user.
const PAUSE_AFTER: usize = 2;

impl ReviewRounds {
    /// The ones of `all`, an attempt's rounds, that count for a review of `reviewed` in `phase`.
    pub fn of(reviewed: Reviewed, phase: ReviewPhase, all: Vec<ReviewRound>) -> Self {
        let mut rounds: Vec<ReviewRound> = all
            .into_iter()
            .filter(|round| round.phase == phase && round.reviewed == reviewed)
            .collect();
        rounds.sort_by_key(|round| round.number);
        Self(rounds)
    }

    pub fn rounds(&self) -> &[ReviewRound] {
        &self.0
    }

    pub fn next_number(&self) -> u32 {
        self.0.last().map_or(1, |last| last.number + 1)
    }

    pub fn cycle(&self) -> ReviewCycle<'_> {
        let signed = self.0.iter().rev().find_map(|round| match round.outcome() {
            RoundOutcome::Signed(signoff) => Some((round, signoff)),
            RoundOutcome::Running | RoundOutcome::Failed | RoundOutcome::Stopped => None,
        });
        match signed {
            None => ReviewCycle::None,
            Some((round, signoff)) => match (&round.pass, signoff) {
                (ReviewPass::Review { .. }, Signoff::Blocked) => ReviewCycle::AwaitingVerification { review: round },
                (ReviewPass::Review { .. }, Signoff::Approved) | (ReviewPass::Verification { .. }, _) => {
                    ReviewCycle::Finished { last: round, signoff }
                }
            },
        }
    }

    /// The pass that `request` starts now.
    pub fn next_pass(&self, request: ReviewRequest) -> Result<ReviewPass, ItemRefusal> {
        let again = match request {
            ReviewRequest::Plan { new_review } | ReviewRequest::Final { new_review } => Again::WithReason(new_review),
            ReviewRequest::Interim | ReviewRequest::ConflictPlan | ReviewRequest::ConflictMerge => Again::Freely,
        };
        match (self.cycle(), again) {
            // There's nothing it would be new after.
            (ReviewCycle::None, _) | (ReviewCycle::Finished { .. }, Again::Freely) => {
                Ok(ReviewPass::Review { new_review: None })
            }
            (ReviewCycle::AwaitingVerification { review }, Again::Freely | Again::WithReason(None)) => {
                Ok(ReviewPass::Verification { of: review.id })
            }
            (ReviewCycle::AwaitingVerification { review }, Again::WithReason(Some(_))) => {
                Err(ItemRefusal::FixesNotVerified { round: review.name() })
            }
            (ReviewCycle::Finished { .. }, Again::WithReason(Some(reason))) => Ok(ReviewPass::Review {
                new_review: Some(reason),
            }),
            (ReviewCycle::Finished { last, signoff }, Again::WithReason(None)) => Err(ItemRefusal::ReviewFinished {
                round: last.name(),
                signoff,
            }),
        }
    }

    /// The rounds that failed one after another until now, when they're enough to ask the user before the next one. What
    /// was cut off, or still runs, doesn't count either way.
    pub fn pause(&self) -> Option<Vec<u32>> {
        let mut failed = Vec::new();
        for round in &self.0 {
            match round.outcome() {
                RoundOutcome::Failed => failed.push(round.number),
                RoundOutcome::Signed(_) => failed.clear(),
                RoundOutcome::Running | RoundOutcome::Stopped => {}
            }
        }
        (failed.len() >= PAUSE_AFTER).then_some(failed)
    }
}

/// Whether a finished cycle can be followed by another.
enum Again {
    Freely,
    WithReason(Option<NewReview>),
}

impl Attempt {
    /// Whose work a review in `phase` looks at now. The plan is the whole attempt's. Of one in parts, everything else is the
    /// part's that's under way; between parts there's no branch to review, only a subject somebody names.
    pub fn reviewed(&self, phase: ReviewPhase) -> Result<Reviewed, ItemRefusal> {
        let under_way = |part: &&Delivery| match part.state.outcome() {
            DeliveryOutcome::UnderWay => true,
            DeliveryOutcome::Shipped | DeliveryOutcome::Discarded => false,
        };
        match (self.shipping, phase) {
            (Shipping::Whole, _) | (Shipping::InParts, ReviewPhase::Plan) => Ok(Reviewed::Attempt),
            (
                Shipping::InParts,
                ReviewPhase::Interim | ReviewPhase::Final | ReviewPhase::ConflictPlan | ReviewPhase::ConflictMerge,
            ) => match (self.parts().find(under_way), phase) {
                (Some(part), _) => Ok(Reviewed::Part(part.id)),
                (None, ReviewPhase::Plan | ReviewPhase::Interim) => Ok(Reviewed::Attempt),
                (None, ReviewPhase::Final | ReviewPhase::ConflictPlan | ReviewPhase::ConflictMerge) => {
                    Err(ItemRefusal::BetweenParts)
                }
            },
        }
    }
}
