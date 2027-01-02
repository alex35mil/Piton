//! The reviews of attempts (`crate::work::ReviewRound`) in the state database: `review_rounds` and `review_reports`. The only
//! writer of them. Each operation is one transaction, as for the items (`items.rs`): a round starts with all its reviewers and
//! their subagents, or not at all.
//!
//! Nothing here asks who calls: whoever passes on an agent's request checks that the attempt is its session's.

use rusqlite::params;

use super::{
    db::State,
    items::{Items, Result},
};
use crate::{
    review_report::ReviewReport,
    session::{
        SessionKey,
        subagent::{SubagentEnd, SubagentKind, SubagentState},
    },
    work::{
        Attempt, AttemptId, DeliveryId, ItemRefusal, NewReview, ReviewPass, ReviewPhase, ReviewRequest, ReviewResponse,
        ReviewRound, ReviewRoundId, ReviewRounds, Reviewed, ReviewerEnd, ReviewerOutcome, RoundReviewer,
        StartingReviewer, check_responses,
    },
};

impl State {
    /// Starts the round that `request` asks for, for `session`. Which pass it is follows from the rounds before it, and
    /// which part it's about from the attempt. A round runs one reviewer until #39, as `pi::models::Reviewers` has one.
    pub fn start_review(
        &self,
        attempt: AttemptId,
        request: ReviewRequest,
        session: SessionKey,
        reviewers: [StartingReviewer; 1],
        at: u64,
    ) -> Result<ReviewRound> {
        self.change_items(|items| items.start_review(attempt, request, session, &reviewers, at))
    }

    /// Records how a running reviewer ended, also after its attempt did.
    pub fn end_reviewer(&self, round: ReviewRoundId, position: u32, end: ReviewerEnd, at: u64) -> Result<ReviewRound> {
        self.change_items(|items| items.end_reviewer(round, position, end, at))
    }

    /// Records what the agent says to the findings of one reviewer that it doesn't simply fix, in place of what it said
    /// before.
    pub fn answer_review(
        &self,
        round: ReviewRoundId,
        position: u32,
        responses: Vec<ReviewResponse>,
    ) -> Result<ReviewRound> {
        self.change_items(|items| items.answer_review(round, position, &responses))
    }

    /// Every round of `attempt`, in the order they started.
    pub fn reviews(&self, attempt: AttemptId) -> Result<Vec<ReviewRound>> {
        self.items().review_rounds("attempt = ?1", attempt.0)
    }

    /// The rounds that count for a review of `attempt` in `phase` now: the cycle they form, and whether they're a reason to
    /// ask the user.
    pub fn counting_reviews(&self, attempt: AttemptId, phase: ReviewPhase) -> Result<ReviewRounds> {
        self.items().counting_reviews(attempt, phase).map(|(_, rounds)| rounds)
    }
}

/// A `review_rounds` row as stored.
struct RoundRow {
    id: i64,
    attempt: i64,
    delivery: Option<i64>,
    phase: String,
    number: i64,
    verifies: Option<i64>,
    new_review: Option<String>,
    at: i64,
}

impl Items<'_> {
    // ───── Reading ─────

    fn review_rounds(&self, filter: &str, id: u64) -> Result<Vec<ReviewRound>> {
        self.rows(
            &format!(
                "SELECT id, attempt, delivery, phase, number, verifies, new_review, at FROM review_rounds \
                 WHERE {filter} ORDER BY id"
            ),
            params![id as i64],
            |row| {
                Ok(RoundRow {
                    id: row.get(0)?,
                    attempt: row.get(1)?,
                    delivery: row.get(2)?,
                    phase: row.get(3)?,
                    number: row.get(4)?,
                    verifies: row.get(5)?,
                    new_review: row.get(6)?,
                    at: row.get(7)?,
                })
            },
        )?
        .into_iter()
        .map(|row| self.read_round(row))
        .collect()
    }

    fn read_round(&self, row: RoundRow) -> Result<ReviewRound> {
        let wrong = |what: &str| self.corrupt(format!("review round {}: {what}", row.id));
        let new_review = row.new_review.as_deref().map(NewReview::new).transpose();
        Ok(ReviewRound {
            id: ReviewRoundId(row.id as u64),
            attempt: AttemptId(row.attempt as u64),
            reviewed: match row.delivery {
                None => Reviewed::Attempt,
                Some(delivery) => Reviewed::Part(DeliveryId(delivery as u64)),
            },
            phase: phase_named(&row.phase).ok_or_else(|| wrong("its phase"))?,
            number: u32::try_from(row.number).map_err(|_| wrong("its number"))?,
            pass: match (row.verifies, new_review.map_err(|_| wrong("why it's another review"))?) {
                (None, new_review) => ReviewPass::Review { new_review },
                (Some(of), None) => ReviewPass::Verification {
                    of: ReviewRoundId(of as u64),
                },
                (Some(_), Some(_)) => return Err(wrong("what it does")),
            },
            at: row.at as u64,
            reviewers: self.reviewers(row.id)?,
        })
    }

    fn reviewers(&self, round: i64) -> Result<Vec<RoundReviewer>> {
        let rows = self.rows(
            "SELECT position, reviewer, subagent, report, responses FROM review_reports WHERE round = ?1 ORDER BY position",
            [round],
            |row| {
                Ok((
                    row.get::<_, u32>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<String>>(3)?.zip(row.get::<_, Option<String>>(4)?),
                ))
            },
        )?;
        rows.into_iter()
            .map(|(position, model, subagent, reported)| {
                let wrong = |what: &str| self.corrupt(format!("review round {round}, reviewer {position}: {what}"));
                let subagent = subagent.map(|id| self.subagent(id)).transpose()?;
                // None as its end: it runs.
                let ran = subagent.as_ref().map(|subagent| match subagent.state {
                    SubagentState::Running => None,
                    SubagentState::Ended { end, .. } => Some(end),
                });
                let outcome = match (subagent, ran, reported) {
                    (subagent, None | Some(Some(SubagentEnd::Done)), Some((report, responses))) => {
                        ReviewerOutcome::Reported {
                            subagent,
                            report: serde_json::from_str(&report).map_err(|e| wrong(&format!("its report: {e}")))?,
                            responses: serde_json::from_str(&responses)
                                .map_err(|e| wrong(&format!("the responses to it: {e}")))?,
                        }
                    }
                    (subagent, None | Some(Some(SubagentEnd::Failed)), None) => ReviewerOutcome::Failed { subagent },
                    (Some(subagent), Some(None), None) => ReviewerOutcome::Running { subagent },
                    (Some(subagent), Some(Some(SubagentEnd::Stopped)), None) => ReviewerOutcome::Stopped { subagent },
                    (_, Some(_), _) => return Err(wrong("whether it reported")),
                };
                Ok(RoundReviewer {
                    position,
                    model,
                    outcome,
                })
            })
            .collect()
    }

    fn known_round(&self, round: ReviewRoundId) -> Result<ReviewRound> {
        let found = self.review_rounds("id = ?1", round.0)?.into_iter().next();
        found.ok_or_else(|| ItemRefusal::UnknownRound.into())
    }

    fn counting_reviews(&self, attempt: AttemptId, phase: ReviewPhase) -> Result<(Reviewed, ReviewRounds)> {
        let reviewed = self.known_attempt(attempt)?.reviewed(phase)?;
        let all = self.review_rounds("attempt = ?1", attempt.0)?;
        Ok((reviewed, ReviewRounds::of(reviewed, phase, all)))
    }

    // ───── Writing ─────

    /// An attempt that ships in parts may just have got its first one: whatever was reviewed until then but the plan is that
    /// part's. `was` is the attempt before.
    pub(super) fn first_part_takes_reviews(&self, was: &Attempt) -> Result<()> {
        let now = self.known_attempt(was.id)?;
        match (was.parts().next(), now.parts().next()) {
            (None, Some(first)) => self
                .write(
                    "UPDATE review_rounds SET delivery = ?2 WHERE attempt = ?1 AND delivery IS NULL AND phase <> 'plan'",
                    params![was.id.0 as i64, first.id.0 as i64],
                )
                .map(drop),
            (Some(_), _) | (None, None) => Ok(()),
        }
    }

    fn start_review(
        &self,
        attempt: AttemptId,
        request: ReviewRequest,
        session: SessionKey,
        reviewers: &[StartingReviewer],
        at: u64,
    ) -> Result<ReviewRound> {
        self.known_attempt(attempt)?.check_live()?;
        let phase = request.phase();
        let (reviewed, rounds) = self.counting_reviews(attempt, phase)?;
        let (verifies, new_review) = match rounds.next_pass(request)? {
            ReviewPass::Review { new_review } => (None, new_review),
            ReviewPass::Verification { of } => (Some(of.0 as i64), None),
        };
        let delivery = match reviewed {
            Reviewed::Attempt => None,
            Reviewed::Part(delivery) => Some(delivery.0 as i64),
        };
        self.write(
            "INSERT INTO review_rounds (attempt, delivery, phase, number, verifies, new_review, at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                attempt.0 as i64,
                delivery,
                phase.as_str(),
                rounds.next_number(),
                verifies,
                new_review.as_ref().map(NewReview::as_str),
                at as i64
            ],
        )?;
        let round = self.conn.last_insert_rowid();
        for (index, reviewer) in reviewers.iter().enumerate() {
            let (model, subagent) = match reviewer {
                StartingReviewer::Runs(runs_on) => {
                    let subagent = self.start_subagent(session, SubagentKind::Review, runs_on, at)?;
                    (runs_on.model.pattern(), Some(subagent.0 as i64))
                }
                StartingReviewer::Unavailable { asked } => (asked.clone(), None),
            };
            self.write(
                "INSERT INTO review_reports (round, position, reviewer, subagent) VALUES (?1, ?2, ?3, ?4)",
                params![round, index as i64 + 1, model, subagent],
            )?;
        }
        self.known_round(ReviewRoundId(round as u64))
    }

    fn end_reviewer(&self, round: ReviewRoundId, position: u32, end: ReviewerEnd, at: u64) -> Result<ReviewRound> {
        let was = self.known_round(round)?;
        let reviewer = reviewer(&was, position)?;
        let running = match &reviewer.outcome {
            ReviewerOutcome::Running { subagent } => subagent.id,
            ReviewerOutcome::Reported { .. } | ReviewerOutcome::Failed { .. } | ReviewerOutcome::Stopped { .. } => {
                return Err(ItemRefusal::ReviewerEnded.into());
            }
        };
        let end = match end {
            ReviewerEnd::Failed => SubagentEnd::Failed,
            ReviewerEnd::Reported(report) => {
                self.write(
                    "UPDATE review_reports SET report = ?3, responses = '[]' WHERE round = ?1 AND position = ?2",
                    params![round.0 as i64, position, self.report_json(&report)?],
                )?;
                SubagentEnd::Done
            }
        };
        self.end_subagent(running, end, at)?;
        self.known_round(round)
    }

    fn answer_review(&self, round: ReviewRoundId, position: u32, responses: &[ReviewResponse]) -> Result<ReviewRound> {
        let was = self.known_round(round)?;
        match &reviewer(&was, position)?.outcome {
            ReviewerOutcome::Reported { report, .. } => check_responses(report, responses)?,
            ReviewerOutcome::Running { .. } | ReviewerOutcome::Failed { .. } | ReviewerOutcome::Stopped { .. } => {
                return Err(ItemRefusal::NoReport.into());
            }
        }
        let responses = serde_json::to_string(responses).map_err(|e| self.corrupt(e.to_string()))?;
        self.write(
            "UPDATE review_reports SET responses = ?3 WHERE round = ?1 AND position = ?2",
            params![round.0 as i64, position, responses],
        )?;
        self.known_round(round)
    }

    fn report_json(&self, report: &ReviewReport) -> Result<String> {
        serde_json::to_string(report).map_err(|e| self.corrupt(e.to_string()))
    }
}

fn reviewer(round: &ReviewRound, position: u32) -> Result<&RoundReviewer> {
    let found = round.reviewers.iter().find(|reviewer| reviewer.position == position);
    found.ok_or_else(|| ItemRefusal::UnknownReviewer { position }.into())
}

fn phase_named(name: &str) -> Option<ReviewPhase> {
    use ReviewPhase::*;
    [Plan, Interim, Final, ConflictPlan, ConflictMerge]
        .into_iter()
        .find(|phase| phase.as_str() == name)
}

#[cfg(test)]
mod tests;
