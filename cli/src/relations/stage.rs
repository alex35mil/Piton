//! Where a started workflow entity's work stands ([`Stage`]), what moves it ([`StageEvent`]), and the [`Phase`] the user
//! sees. The stage is Piton's own, kept on the entity; the Phase is derived from it and whether the agent runs, and never
//! stored. The tracker knows neither.

use serde::{Deserialize, Serialize};

use crate::{
    project::shipped::{Comparison, ShippedContent},
    session::SessionStatus,
};

/// Where the work stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "snake_case", deny_unknown_fields)]
pub enum Stage {
    /// Until the plan is approved, or the work starts without one.
    Planning,
    /// Implementation, reviews, fixes, and conflicts.
    Working,
    /// The result is reviewed and reported.
    Done { content: DoneContent },
    /// The entity is finished: later runs change nothing.
    Closed { outcome: Outcome },
}

/// What the branch would ship when the work was done, to tell a later change from a question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DoneContent {
    Recorded {
        shipped: ShippedContent,
    },
    /// Not known: a stage that came from a migration, a checkout that couldn't be read, or one with the work's branch not
    /// checked out. Read when the session next launches or its next run settles.
    Unread,
}

/// How an entity finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Done,
    Canceled,
}

/// What moves a stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageEvent {
    /// The entity started, or is planned again.
    Planning,
    /// Its implementation begins or goes on.
    Working,
    /// Its result is reviewed and reported.
    Reported { content: DoneContent },
    /// It shipped, completed, or was canceled.
    Closed { outcome: Outcome },
    /// Its session launched, with what the branch would ship then.
    Launched { shipped: ShippedContent },
    /// A run of its session settled, with what the branch would ship then.
    Settled { shipped: ShippedContent },
}

/// A result can't be reported for an entity that already finished: it's reopened first ([`StageEvent::Working`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the work is finished: set it to working before reporting a result again")]
pub struct Finished;

impl Stage {
    /// The stage after `event`.
    pub fn next(self, event: StageEvent) -> Result<Stage, Finished> {
        match (self, event) {
            (_, StageEvent::Planning) => Ok(Stage::Planning),
            (_, StageEvent::Working) => Ok(Stage::Working),
            (_, StageEvent::Closed { outcome }) => Ok(Stage::Closed { outcome }),
            (Stage::Planning | Stage::Working | Stage::Done { .. }, StageEvent::Reported { content }) => {
                Ok(Stage::Done { content })
            }
            (Stage::Closed { .. }, StageEvent::Reported { .. }) => Err(Finished),
            (
                Stage::Done {
                    content: DoneContent::Unread,
                },
                StageEvent::Launched { shipped } | StageEvent::Settled { shipped },
            ) => Ok(Stage::Done {
                content: DoneContent::Recorded { shipped },
            }),
            (
                Stage::Done {
                    content: DoneContent::Recorded { shipped: recorded },
                },
                StageEvent::Settled { shipped },
            ) => Ok(match recorded.compared_to(&shipped) {
                // Taken as it is now: a clean merge of the target moved the merge base.
                Comparison::Same => Stage::Done {
                    content: DoneContent::Recorded { shipped },
                },
                Comparison::Changed => Stage::Working,
                Comparison::OtherBranch => Stage::Done {
                    content: DoneContent::Recorded { shipped: recorded },
                },
            }),
            (
                stage @ (Stage::Planning
                | Stage::Working
                | Stage::Closed { .. }
                | Stage::Done {
                    content: DoneContent::Recorded { .. },
                }),
                StageEvent::Launched { .. },
            )
            | (stage @ (Stage::Planning | Stage::Working | Stage::Closed { .. }), StageEvent::Settled { .. }) => {
                Ok(stage)
            }
        }
    }
}

/// The state of the agent's work, as the user sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Planning,
    Working,
    Done,
}

impl Phase {
    /// The Phase of work at `stage` whose session is at `status` (none: no pi runs). Canceled work has none.
    pub fn of(stage: &Stage, status: Option<SessionStatus>) -> Option<Phase> {
        match stage {
            Stage::Planning => Some(Phase::Planning),
            Stage::Working => Some(Phase::Working),
            Stage::Done { .. } | Stage::Closed { outcome: Outcome::Done } => Some(match status {
                Some(SessionStatus::Working | SessionStatus::NeedsInput) => Phase::Working,
                Some(SessionStatus::Idle | SessionStatus::Stopping) | None => Phase::Done,
            }),
            Stage::Closed {
                outcome: Outcome::Canceled,
            } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shipped(bytes: &str) -> ShippedContent {
        ShippedContent::for_test("1-x", &[("a.rs", bytes)])
    }

    fn done(bytes: &str) -> Stage {
        Stage::Done {
            content: DoneContent::Recorded {
                shipped: shipped(bytes),
            },
        }
    }

    const UNREAD: Stage = Stage::Done {
        content: DoneContent::Unread,
    };

    #[test]
    fn a_run_after_done_goes_back_to_working_only_when_it_changed_the_work() {
        let settled = |bytes: &str| StageEvent::Settled {
            shipped: shipped(bytes),
        };
        assert_eq!(done("1").next(settled("1")), Ok(done("1")), "a question");
        assert_eq!(done("1").next(settled("2")), Ok(Stage::Working), "an edit");
        let elsewhere = StageEvent::Settled {
            shipped: ShippedContent::for_test("main", &[]),
        };
        assert_eq!(done("1").next(elsewhere), Ok(done("1")), "back on main after a part");
        assert_eq!(Stage::Working.next(settled("1")), Ok(Stage::Working), "until reported");
        assert_eq!(Stage::Planning.next(settled("2")), Ok(Stage::Planning));
        let closed = Stage::Closed { outcome: Outcome::Done };
        assert_eq!(closed.clone().next(settled("2")), Ok(closed));
    }

    #[test]
    fn unread_content_is_read_at_launch_so_the_first_change_shows() {
        let launched = |bytes: &str| StageEvent::Launched {
            shipped: shipped(bytes),
        };
        let read = UNREAD.next(launched("1")).unwrap();
        assert_eq!(read, done("1"));
        assert_eq!(
            read.next(StageEvent::Settled { shipped: shipped("2") }),
            Ok(Stage::Working)
        );
        // Recorded content stays: a change made while no session ran is told at the next settled run.
        assert_eq!(done("1").next(launched("2")), Ok(done("1")));
    }

    #[test]
    fn a_finished_entity_reports_again_only_once_reopened() {
        let report = || StageEvent::Reported {
            content: DoneContent::Unread,
        };
        for outcome in [Outcome::Done, Outcome::Canceled] {
            let closed = Stage::Closed { outcome };
            assert_eq!(closed.clone().next(report()), Err(Finished));
            assert_eq!(closed.next(StageEvent::Working).unwrap().next(report()), Ok(UNREAD));
        }
        for open in [Stage::Planning, Stage::Working, done("1")] {
            assert_eq!(open.next(report()), Ok(UNREAD));
        }
    }

    #[test]
    fn the_phase_shows_done_only_once_the_agent_stopped() {
        use SessionStatus::*;
        let closed = |outcome| Stage::Closed { outcome };
        for stage in [done("1"), closed(Outcome::Done)] {
            assert_eq!(Phase::of(&stage, Some(Working)), Some(Phase::Working));
            assert_eq!(Phase::of(&stage, Some(Idle)), Some(Phase::Done));
            assert_eq!(Phase::of(&stage, None), Some(Phase::Done));
        }
        for status in [Some(Working), Some(Idle), None] {
            assert_eq!(Phase::of(&Stage::Planning, status), Some(Phase::Planning));
            assert_eq!(Phase::of(&Stage::Working, status), Some(Phase::Working));
            assert_eq!(Phase::of(&closed(Outcome::Canceled), status), None);
        }
    }
}
