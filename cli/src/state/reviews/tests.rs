//! Reviews in a real database file: today's rules by the cases shared with the workflow tools, each way a reviewer ends, parts,
//! refusals that change nothing, and what the database refuses by itself.

use serde::Deserialize;

use super::*;
use crate::{
    pi::models::{ModelRef, ThinkingLevel},
    project::place::CheckoutPlace,
    review_report::{
        Signoff,
        tests::{finding, report},
    },
    session::{
        Lifecycle, Placement,
        subagent::{Subagent, SubagentModel},
    },
    work::{
        AttemptBranches, AttemptChange, DropDelivery, ItemError, ItemKind, ItemState, Landed, MergeWay, Mover,
        NewDelivery, NewItem, Reopened, ResponseOutcome, ReviewCycle, RoundOutcome, Writer, plain_rules,
    },
};

const SESSION: SessionKey = 7;

struct Db {
    dir: tempfile::TempDir,
    state: State,
    attempt: AttemptId,
}

fn db() -> Db {
    let dir = tempfile::tempdir().unwrap();
    let state = State::open(&dir.path().join("piton.db")).unwrap();
    let attempt = attempt(&dir, &state);
    Db { dir, state, attempt }
}

fn attempt(dir: &tempfile::TempDir, state: &State) -> AttemptId {
    let path = dir.path().join("app");
    std::fs::create_dir_all(&path).unwrap();
    let source = CheckoutPlace::at(&path).unwrap().source().to_path_buf();
    let new = NewItem {
        project: state.project_at(&source).unwrap().unwrap().id,
        kind: ItemKind::Task { kind: None },
        title: "Fix login".into(),
        text: String::new(),
        writer: Writer::User,
        state: ItemState::Todo,
        by: Mover::User,
        priority: None,
        parent: None,
        labels: Vec::new(),
    };
    let item = state.add_item(new, &plain_rules(&source), 1).unwrap().id;
    let attempt = state.start_attempt(item, AttemptBranches::Unnamed, Mover::Agent, 2);
    attempt.unwrap().id
}

fn reviewer() -> StartingReviewer {
    StartingReviewer::Runs(SubagentModel {
        model: ModelRef::new("openai", "gpt-6.3-astra"),
        thinking: Some(ThinkingLevel::High),
    })
}

fn response(id: &str) -> ReviewResponse {
    ReviewResponse {
        id: id.into(),
        outcome: ResponseOutcome::Rejected,
        explanation: "The check runs before.".into(),
    }
}

fn refused<T: std::fmt::Debug>(result: Result<T>) -> ItemRefusal {
    match result {
        Err(ItemError::Refused(refusal)) => refusal,
        Err(ItemError::State(e)) => panic!("{e}"),
        Ok(done) => panic!("not refused: {done:?}"),
    }
}

/// What a reviewer ran as.
fn subagent(reviewer: &RoundReviewer) -> &Subagent {
    match &reviewer.outcome {
        ReviewerOutcome::Running { subagent } | ReviewerOutcome::Stopped { subagent } => subagent,
        ReviewerOutcome::Reported { subagent, .. } | ReviewerOutcome::Failed { subagent } => subagent.as_ref().unwrap(),
    }
}

const FINAL: ReviewRequest = ReviewRequest::Final { new_review: None };

impl Db {
    fn reopened(self) -> Db {
        let Db { dir, state, attempt } = self;
        drop(state);
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        Db { dir, state, attempt }
    }

    fn start(&self, request: ReviewRequest) -> Result<ReviewRound> {
        self.state
            .start_review(self.attempt, request, SESSION, [reviewer()], 10)
    }

    fn end(&self, round: &ReviewRound, end: ReviewerEnd) -> Result<ReviewRound> {
        self.state.end_reviewer(round.id, 1, end, 20)
    }

    fn reviewed(&self, request: ReviewRequest, signoff: Signoff) -> ReviewRound {
        let round = self.start(request).unwrap();
        self.end(&round, ReviewerEnd::Reported(report(signoff))).unwrap()
    }

    fn counting(&self, phase: ReviewPhase) -> ReviewRounds {
        self.state.counting_reviews(self.attempt, phase).unwrap()
    }

    fn all(&self) -> Vec<ReviewRound> {
        self.state.reviews(self.attempt).unwrap()
    }

    fn change(&self, change: AttemptChange) -> crate::work::Attempt {
        self.state
            .change_attempt(self.attempt, change, Mover::User, 30)
            .unwrap()
    }

    /// Starts a part; its delivery.
    fn part(&self, title: &str) -> DeliveryId {
        let delivery = NewDelivery {
            title: Some(title.into()),
            branch: title.into(),
            target: "main".into(),
        };
        self.change(AttemptChange::Deliver(delivery))
            .deliveries
            .last()
            .unwrap()
            .id
    }

    fn land(&self, delivery: DeliveryId) {
        let landed = Landed {
            target: "main".into(),
            commit: "c1".into(),
            how: MergeWay::Local,
            at: 40,
        };
        self.change(AttemptChange::Land { delivery, landed });
    }

    fn discard(&self, delivery: DeliveryId) {
        let why = DropDelivery::GivenUp;
        self.change(AttemptChange::DropDelivery { delivery, why });
    }
}

// ───── The rules, by the shared cases ─────

#[derive(Deserialize)]
struct Shared {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    name: String,
    phase: String,
    rounds: Vec<SavedRound>,
    new_review: Option<String>,
    cycle: String,
    next: String,
    of: Option<u32>,
    #[serde(default)]
    keeps_reason: bool,
    pause: Option<Vec<u32>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedRound {
    of: Option<u32>,
    new_review: Option<String>,
    ended: String,
}

/// The request with these words. None when it can't be said: only a plan's and a final review take a reason, and a real one.
fn request(phase: &str, new_review: Option<&str>) -> Option<ReviewRequest> {
    let reason = new_review.map(NewReview::new).transpose().ok()?;
    match (phase_named(phase).unwrap(), reason) {
        (ReviewPhase::Plan, new_review) => Some(ReviewRequest::Plan { new_review }),
        (ReviewPhase::Final, new_review) => Some(ReviewRequest::Final { new_review }),
        (ReviewPhase::Interim, None) => Some(ReviewRequest::Interim),
        (ReviewPhase::ConflictPlan, None) => Some(ReviewRequest::ConflictPlan),
        (ReviewPhase::ConflictMerge, None) => Some(ReviewRequest::ConflictMerge),
        (ReviewPhase::Interim | ReviewPhase::ConflictPlan | ReviewPhase::ConflictMerge, Some(_)) => None,
    }
}

/// `pi/tests/workflow-review.test.ts` runs the same cases through the workflow tools.
#[test]
fn the_rules_are_the_workflow_tools() {
    let shared: Shared =
        serde_json::from_str(include_str!("../../../../pi/tests/fixtures/review-cycles.json")).unwrap();
    assert!(!shared.cases.is_empty());
    for case in shared.cases {
        let name = &case.name;
        let db = db();
        let mut ids = Vec::new();
        for (index, saved) in case.rounds.iter().enumerate() {
            let asked = request(&case.phase, saved.new_review.as_deref()).unwrap();
            let round = db
                .start(asked)
                .unwrap_or_else(|e| panic!("{name}: round {}: {e}", index + 1));
            assert_eq!(round.number as usize, index + 1, "{name}");
            match (&round.pass, saved.of) {
                (ReviewPass::Verification { of }, Some(number)) => {
                    assert_eq!(*of, ids[number as usize - 1], "{name}");
                }
                (ReviewPass::Review { .. }, None) => {}
                (pass, of) => panic!("{name}: {pass:?}, and the case has {of:?}"),
            }
            ids.push(round.id);
            match saved.ended.as_str() {
                "approved" => drop(
                    db.end(&round, ReviewerEnd::Reported(report(Signoff::Approved)))
                        .unwrap(),
                ),
                "blocked" => drop(db.end(&round, ReviewerEnd::Reported(report(Signoff::Blocked))).unwrap()),
                "failed" => drop(db.end(&round, ReviewerEnd::Failed).unwrap()),
                "cut_off" => db.state.stop_subagents_of(SESSION, 20).unwrap(),
                other => panic!("{name}: {other}"),
            }
        }
        let db = db.reopened();
        let phase = phase_named(&case.phase).unwrap();
        let rounds = db.counting(phase);
        let cycle = match rounds.cycle() {
            ReviewCycle::None => "none",
            ReviewCycle::AwaitingVerification { .. } => "awaitingVerification",
            ReviewCycle::Finished { .. } => "finished",
        };
        assert_eq!(cycle, case.cycle, "{name}");
        assert_eq!(rounds.pause(), case.pause, "{name}");
        let next = request(&case.phase, case.new_review.as_deref()).map(|request| db.start(request));
        match (next, case.next.as_str()) {
            (None, "refused") => {}
            (Some(next), "refused") => {
                refused(next);
                assert_eq!(db.counting(phase), rounds, "{name}: a refusal uses up no number");
            }
            (Some(next), expected) => {
                let round = next.unwrap_or_else(|e| panic!("{name}: {e}"));
                let (did, of, reason) = match &round.pass {
                    ReviewPass::Review { new_review } => ("review", None, new_review.as_ref()),
                    ReviewPass::Verification { of } => ("verification", ids.iter().position(|id| id == of), None),
                };
                assert_eq!(did, expected, "{name}");
                assert_eq!(of.map(|index| index as u32 + 1), case.of, "{name}");
                let kept = case.keeps_reason.then(|| case.new_review.as_deref().unwrap());
                assert_eq!(reason.map(NewReview::as_str), kept, "{name}");
            }
            (None, expected) => panic!("{name}: can't be asked, and the case says {expected}"),
        }
    }
}

// ───── A round's life ─────

#[test]
fn a_reviewer_is_known_from_the_start_and_answers_once() {
    let db = db();
    let started = db.start(FINAL).unwrap();
    let db = db.reopened();
    assert_eq!(db.all(), std::slice::from_ref(&started));
    assert_eq!(started.name(), "final-001");
    assert_eq!(started.outcome(), RoundOutcome::Running);
    let [running] = started.reviewers.as_slice() else {
        panic!()
    };
    assert_eq!((running.position, running.model.as_str()), (1, "openai/gpt-6.3-astra"));
    let runs = subagent(running);
    assert_eq!((runs.session, runs.state), (SESSION, SubagentState::Running));
    assert_eq!(runs.runs_on.thinking, Some(ThinkingLevel::High));

    let nothing_to_answer = db.state.answer_review(started.id, 1, vec![response("F1")]);
    assert_eq!(refused(nothing_to_answer), ItemRefusal::NoReport);
    let ended = db
        .end(&started, ReviewerEnd::Reported(report(Signoff::Blocked)))
        .unwrap();
    assert_eq!(ended.outcome(), RoundOutcome::Signed(Signoff::Blocked));
    let done = SubagentState::Ended {
        end: SubagentEnd::Done,
        at: 20,
    };
    assert_eq!(subagent(&ended.reviewers[0]).state, done);
    for again in [ReviewerEnd::Failed, ReviewerEnd::Reported(report(Signoff::Approved))] {
        assert_eq!(refused(db.end(&started, again)), ItemRefusal::ReviewerEnded);
    }
    let db = db.reopened();
    assert_eq!(db.all(), [ended]);
}

#[test]
fn responses_answer_findings_and_replace_what_was_said() {
    let db = db();
    let round = db.start(FINAL).unwrap();
    let findings = ["F1", "F2"].map(|id| finding(id, crate::review_report::Severity::Blocking));
    let report = ReviewReport::new(findings.into(), Signoff::Blocked).unwrap();
    db.end(&round, ReviewerEnd::Reported(report.clone())).unwrap();
    let answer = |responses: Vec<ReviewResponse>| db.state.answer_review(round.id, 1, responses);
    let first = answer(vec![response("F1")]).unwrap();
    let unknown = |id: &str| ItemRefusal::UnknownFinding { id: id.into() };
    assert_eq!(refused(answer(vec![response("F2"), response("F3")])), unknown("F3"));
    let twice = answer(vec![response("F2"), response("F2")]);
    assert_eq!(refused(twice), ItemRefusal::AnsweredTwice { id: "F2".into() });
    let silent = ReviewResponse {
        explanation: " ".into(),
        ..response("F2")
    };
    let without = ItemRefusal::ResponseWithoutWhy { id: "F2".into() };
    assert_eq!(refused(answer(vec![silent])), without);
    assert_eq!(db.all(), [first], "a refusal changes nothing");
    let decision = ReviewResponse {
        outcome: ResponseOutcome::NeedsDecision,
        ..response("F2")
    };
    let second = answer(vec![decision.clone()]).unwrap();
    let db = db.reopened();
    assert_eq!(db.all(), std::slice::from_ref(&second), "kept over a restart");
    let responses = vec![decision];
    assert_eq!(
        second.reviewers[0].outcome,
        ReviewerOutcome::Reported {
            subagent: Some(subagent(&second.reviewers[0]).clone()),
            report,
            responses
        }
    );
    let missing = ItemRefusal::UnknownReviewer { position: 2 };
    assert_eq!(refused(db.state.answer_review(round.id, 2, vec![])), missing);
    let no_round = db.state.answer_review(ReviewRoundId(99), 1, vec![]);
    assert_eq!(refused(no_round), ItemRefusal::UnknownRound);
}

/// Its model can't be used: a failed round that still says who was asked, as today's tools count it.
#[test]
fn a_reviewer_that_couldnt_start_failed() {
    let db = db();
    let start = || {
        let asked = "openai/gone".to_string();
        let reviewers = [StartingReviewer::Unavailable { asked }];
        db.state
            .start_review(db.attempt, FINAL, SESSION, reviewers, 10)
            .unwrap()
    };
    let round = start();
    assert_eq!(round.outcome(), RoundOutcome::Failed);
    assert_eq!(round.reviewers[0].model, "openai/gone");
    assert_eq!(refused(db.end(&round, ReviewerEnd::Failed)), ItemRefusal::ReviewerEnded);
    start();
    assert_eq!(db.counting(ReviewPhase::Final).pause(), Some(vec![1, 2]));
}

/// A session's own end stops its reviewer only, and the daemon's start every one that's left.
#[test]
fn a_reviewer_whose_session_ended_is_stopped() {
    let db = db();
    let ours = db.start(FINAL).unwrap();
    let theirs = db
        .state
        .start_review(db.attempt, ReviewRequest::Interim, 8, [reviewer()], 10)
        .unwrap();
    let outcomes = |db: &Db| -> Vec<RoundOutcome> { db.all().iter().map(ReviewRound::outcome).collect() };
    db.state.stop_subagents_of(SESSION, 15).unwrap();
    assert_eq!(outcomes(&db), [RoundOutcome::Stopped, RoundOutcome::Running]);
    let late = db.end(&ours, ReviewerEnd::Reported(report(Signoff::Approved)));
    assert_eq!(refused(late), ItemRefusal::ReviewerEnded);
    db.state.stop_all_subagents(25).unwrap();
    assert_eq!(outcomes(&db), [RoundOutcome::Stopped, RoundOutcome::Stopped]);
    let ended = |round: usize| subagent(&db.all()[round].reviewers[0]).state;
    let stopped = |at| SubagentState::Ended {
        end: SubagentEnd::Stopped,
        at,
    };
    assert_eq!(
        (ended(0), ended(1)),
        (stopped(15), stopped(25)),
        "one that stopped keeps when"
    );
    assert_eq!(theirs.phase, ReviewPhase::Interim);
}

#[test]
fn a_deleted_sessions_reviews_stay() {
    let db = db();
    let lifecycle = Lifecycle::Stopped {
        file: "/s/a.jsonl".into(),
    };
    let session = crate::state::sessions::tests::record(SESSION, Placement::Source { lifecycle });
    db.state.put_session(&session).unwrap();
    let round = db.reviewed(FINAL, Signoff::Approved);
    db.state.delete_session(SESSION).unwrap();
    assert_eq!(db.all(), [round]);
}

/// A finished attempt takes no new review, and one that ran then can still report.
#[test]
fn ended_work_isnt_reviewed_anew() {
    let db = db();
    let running = db.start(FINAL).unwrap();
    db.change(AttemptChange::Drop);
    assert_eq!(refused(db.start(ReviewRequest::Interim)), ItemRefusal::AttemptEnded);
    assert_eq!(db.all().len(), 1);
    let ended = db
        .end(&running, ReviewerEnd::Reported(report(Signoff::Approved)))
        .unwrap();
    assert_eq!(ended.outcome(), RoundOutcome::Signed(Signoff::Approved));
    let unknown = db.state.start_review(AttemptId(99), FINAL, SESSION, [reviewer()], 10);
    assert_eq!(refused(unknown), ItemRefusal::UnknownAttempt);
}

/// Several reviewers, as #39 will have them: one blocks the round, and it's done once all are.
#[test]
fn a_round_is_what_all_its_reviewers_say() {
    let db = db();
    let round = db.start(FINAL).unwrap();
    let running = round.reviewers[0].outcome.clone();
    let ended = |end| Subagent {
        state: SubagentState::Ended { end, at: 20 },
        ..subagent(&round.reviewers[0]).clone()
    };
    let failed = ReviewerOutcome::Failed {
        subagent: Some(ended(SubagentEnd::Failed)),
    };
    let stopped = ReviewerOutcome::Stopped {
        subagent: ended(SubagentEnd::Stopped),
    };
    let said = |signoff| ReviewerOutcome::Reported {
        subagent: Some(ended(SubagentEnd::Done)),
        report: report(signoff),
        responses: vec![],
    };
    let (yes, no) = (said(Signoff::Approved), said(Signoff::Blocked));
    for (outcomes, expected) in [
        (vec![&yes, &yes], RoundOutcome::Signed(Signoff::Approved)),
        (vec![&yes, &no], RoundOutcome::Signed(Signoff::Blocked)),
        (vec![&no, &yes], RoundOutcome::Signed(Signoff::Blocked)),
        (vec![&no, &running], RoundOutcome::Running),
        (vec![&failed, &running], RoundOutcome::Running),
        (vec![&yes, &failed], RoundOutcome::Failed),
        (vec![&stopped, &failed], RoundOutcome::Failed),
        (vec![&stopped, &no], RoundOutcome::Stopped),
    ] {
        let reviewers = outcomes.iter().zip(1..).map(|(outcome, position)| RoundReviewer {
            position,
            model: "m".into(),
            outcome: (*outcome).clone(),
        });
        let round = ReviewRound {
            reviewers: reviewers.collect(),
            ..round.clone()
        };
        assert_eq!(round.outcome(), expected, "{outcomes:?}");
    }
}

// ───── Parts ─────

#[test]
fn each_part_has_its_own_reviews_and_the_plans_are_the_attempts() {
    let db = db();
    let plan = ReviewRequest::Plan { new_review: None };
    db.reviewed(plan, Signoff::Approved);
    db.change(AttemptChange::InParts);
    let first = db.part("parser");
    let reviewed = db.reviewed(FINAL, Signoff::Approved);
    db.land(first);

    // Between parts there's no branch to review, and somebody can still name a subject.
    for request in [FINAL, ReviewRequest::ConflictPlan, ReviewRequest::ConflictMerge] {
        assert_eq!(refused(db.start(request)), ItemRefusal::BetweenParts);
    }
    db.reviewed(ReviewRequest::Interim, Signoff::Blocked);

    // The next part starts anew, and doesn't verify what was said between them.
    let second = db.part("cli");
    assert_eq!(db.counting(ReviewPhase::Final).cycle(), ReviewCycle::None);
    let interim = db.start(ReviewRequest::Interim).unwrap();
    assert_eq!(interim.pass, ReviewPass::Review { new_review: None });
    let final_round = db.start(FINAL).unwrap();
    assert_eq!((final_round.number, final_round.reviewed), (1, Reviewed::Part(second)));
    // Both are `final-001`, and their logs are apart.
    assert_eq!(reviewed.name(), final_round.name());
    assert_ne!(reviewed.log_folder(), final_round.log_folder());
    assert_eq!(db.counting(ReviewPhase::Plan).rounds().len(), 1);
    assert_eq!(db.all().len(), 5, "all of them can be read");
}

/// Today the next part finds the reviews of a discarded one.
#[test]
fn a_part_doesnt_start_with_a_discarded_ones_reviews() {
    let db = db();
    db.change(AttemptChange::InParts);
    let first = db.part("risky");
    let round = db.reviewed(FINAL, Signoff::Approved);
    db.discard(first);
    db.part("safe");
    assert_eq!(db.counting(ReviewPhase::Final).cycle(), ReviewCycle::None);
    assert_eq!(db.start(FINAL).unwrap().number, 1);
    assert_eq!(db.all()[0], round);
}

#[test]
fn reviews_from_before_an_attempt_shipped_in_parts_are_its_first_parts() {
    let db = db();
    let blocked = db.reviewed(FINAL, Signoff::Blocked);
    db.change(AttemptChange::InParts);
    let first = db.part("parser");
    let verification = db.reviewed(FINAL, Signoff::Approved);
    assert_eq!(verification.pass, ReviewPass::Verification { of: blocked.id });
    assert_eq!(verification.number, 2);
    let logs = db.all()[0].log_folder();
    assert_eq!(logs, blocked.log_folder(), "its logs stay where they are");
    db.land(first);
    db.part("cli");
    assert_eq!(db.counting(ReviewPhase::Final).cycle(), ReviewCycle::None);
}

/// What was blocked before the split was the first part's to fix: a review between parts has a new subject.
#[test]
fn a_review_between_parts_doesnt_verify_one_from_before_them() {
    let db = db();
    db.reviewed(ReviewRequest::Plan { new_review: None }, Signoff::Approved);
    db.reviewed(ReviewRequest::Interim, Signoff::Blocked);
    db.change(AttemptChange::InParts);
    let first = db.part("parser");
    let verification = db.reviewed(ReviewRequest::Interim, Signoff::Blocked);
    assert_eq!(verification.number, 2);
    db.land(first);
    // Said again, it changes nothing.
    db.change(AttemptChange::InParts);
    let between = db.reviewed(ReviewRequest::Interim, Signoff::Blocked);
    assert_eq!(between.pass, ReviewPass::Review { new_review: None });
    assert_eq!((between.number, between.reviewed), (1, Reviewed::Attempt));
    db.change(AttemptChange::InParts);
    assert_eq!(db.all()[3], between, "only the first part takes reviews over");
    assert_eq!(db.counting(ReviewPhase::Plan).rounds().len(), 1);
}

/// Shipped whole and reopened: what shipped is the first part, with its reviews.
#[test]
fn a_reopened_tasks_reviews_are_its_first_parts() {
    let db = db();
    let whole = NewDelivery {
        title: None,
        branch: "fix".into(),
        target: "main".into(),
    };
    let first = db.change(AttemptChange::Deliver(whole)).deliveries[0].id;
    db.reviewed(FINAL, Signoff::Approved);
    db.land(first);
    db.change(AttemptChange::Reopen(Reopened::Implementing));
    assert_eq!(db.all()[0].reviewed, Reviewed::Part(first));
    db.part("more");
    assert_eq!(db.counting(ReviewPhase::Final).cycle(), ReviewCycle::None);
}

// ───── The database by itself ─────

#[test]
fn the_database_refuses_what_doesnt_fit_together() {
    let db = db();
    let round = db.reviewed(FINAL, Signoff::Blocked);
    let other = attempt(&db.dir, &db.state);
    let (own, other, round) = (db.attempt.0, other.0, round.id.0);
    let refuses = |statement: String| assert!(db.state.conn().execute(&statement, []).is_err(), "{statement}");
    let add =
        |columns: &str, values: String| refuses(format!("INSERT INTO review_rounds ({columns}) VALUES ({values})"));
    add("attempt, phase, number, at", format!("{own}, 'final', 1, 1"));
    add("attempt, phase, number, at", format!("{own}, 'later', 1, 1"));
    add(
        "attempt, phase, number, at, verifies",
        format!("{other}, 'final', 1, 1, {round}"),
    );
    add(
        "attempt, phase, number, at, new_review",
        format!("{own}, 'interim', 1, 1, 'more'"),
    );
    let verifies = "attempt, phase, number, at, verifies, new_review";
    add(verifies, format!("{own}, 'final', 2, 1, {round}, 'more'"));
    refuses(format!("UPDATE review_reports SET report = NULL WHERE round = {round}"));
    refuses(format!(
        "INSERT INTO review_reports (round, position, reviewer, subagent) VALUES ({round}, 2, 'm', 1)"
    ));
    refuses("UPDATE subagents SET state = 'running'".into());
}
