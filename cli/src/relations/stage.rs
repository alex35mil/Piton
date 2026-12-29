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
    Implementing,
    /// The result is reviewed and reported.
    Ready { content: ReadyContent },
    /// The entity is finished: later runs change nothing.
    Closed { outcome: Outcome },
}

/// What the branch would ship when the work was reported as ready, to tell a later change from a question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReadyContent {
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
    Implementing,
    /// Its result is reviewed and reported.
    Reported { content: ReadyContent },
    /// It shipped, completed, or was canceled.
    Closed { outcome: Outcome },
    /// Its session launched, with what the branch would ship then.
    Launched { shipped: ShippedContent },
    /// A run of its session settled, with what the branch would ship then.
    Settled { shipped: ShippedContent },
}

/// A result can't be reported for an entity that already finished: it's reopened first ([`StageEvent::Implementing`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the work is finished: set it to implementing before reporting a result again")]
pub struct Finished;

impl Stage {
    /// The stage after `event`.
    pub fn next(self, event: StageEvent) -> Result<Stage, Finished> {
        match (self, event) {
            (_, StageEvent::Planning) => Ok(Stage::Planning),
            (_, StageEvent::Implementing) => Ok(Stage::Implementing),
            (_, StageEvent::Closed { outcome }) => Ok(Stage::Closed { outcome }),
            (Stage::Planning | Stage::Implementing | Stage::Ready { .. }, StageEvent::Reported { content }) => {
                Ok(Stage::Ready { content })
            }
            (Stage::Closed { .. }, StageEvent::Reported { .. }) => Err(Finished),
            (
                Stage::Ready {
                    content: ReadyContent::Unread,
                },
                StageEvent::Launched { shipped } | StageEvent::Settled { shipped },
            ) => Ok(Stage::Ready {
                content: ReadyContent::Recorded { shipped },
            }),
            (
                Stage::Ready {
                    content: ReadyContent::Recorded { shipped: recorded },
                },
                StageEvent::Settled { shipped },
            ) => Ok(match recorded.compared_to(&shipped) {
                // Taken as it is now: a clean merge of the target moved the merge base.
                Comparison::Same => Stage::Ready {
                    content: ReadyContent::Recorded { shipped },
                },
                Comparison::Changed => Stage::Implementing,
                Comparison::OtherBranch => Stage::Ready {
                    content: ReadyContent::Recorded { shipped: recorded },
                },
            }),
            (
                stage @ (Stage::Planning
                | Stage::Implementing
                | Stage::Closed { .. }
                | Stage::Ready {
                    content: ReadyContent::Recorded { .. },
                }),
                StageEvent::Launched { .. },
            )
            | (stage @ (Stage::Planning | Stage::Implementing | Stage::Closed { .. }), StageEvent::Settled { .. }) => {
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
    Implementing,
    /// The result is reported, not shipped yet.
    Ready,
    /// Merged, or a parent completed.
    Shipped,
}

impl Phase {
    /// The Phase of work at `stage` whose session is at `status` (none: no pi runs). Canceled work has none. Neither
    /// has finished work while the agent runs: whether the run changes it is known once it settles.
    pub fn of(stage: &Stage, status: Option<SessionStatus>) -> Option<Phase> {
        let finished = |phase| match status {
            Some(SessionStatus::Working | SessionStatus::NeedsInput) => None,
            Some(SessionStatus::Idle | SessionStatus::Stopping) | None => Some(phase),
        };
        match stage {
            Stage::Planning => Some(Phase::Planning),
            Stage::Implementing => Some(Phase::Implementing),
            Stage::Ready { .. } => finished(Phase::Ready),
            Stage::Closed { outcome: Outcome::Done } => finished(Phase::Shipped),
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

    fn ready(bytes: &str) -> Stage {
        Stage::Ready {
            content: ReadyContent::Recorded {
                shipped: shipped(bytes),
            },
        }
    }

    const UNREAD: Stage = Stage::Ready {
        content: ReadyContent::Unread,
    };

    #[test]
    fn a_run_after_ready_goes_back_to_implementing_only_when_it_changed_the_work() {
        let settled = |bytes: &str| StageEvent::Settled {
            shipped: shipped(bytes),
        };
        assert_eq!(ready("1").next(settled("1")), Ok(ready("1")), "a question");
        assert_eq!(ready("1").next(settled("2")), Ok(Stage::Implementing), "an edit");
        let elsewhere = StageEvent::Settled {
            shipped: ShippedContent::for_test("main", &[]),
        };
        assert_eq!(ready("1").next(elsewhere), Ok(ready("1")), "back on main after a part");
        assert_eq!(
            Stage::Implementing.next(settled("1")),
            Ok(Stage::Implementing),
            "until reported"
        );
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
        assert_eq!(read, ready("1"));
        assert_eq!(
            read.next(StageEvent::Settled { shipped: shipped("2") }),
            Ok(Stage::Implementing)
        );
        // Recorded content stays: a change made while no session ran is told at the next settled run.
        assert_eq!(ready("1").next(launched("2")), Ok(ready("1")));
    }

    #[test]
    fn a_finished_entity_reports_again_only_once_reopened() {
        let report = || StageEvent::Reported {
            content: ReadyContent::Unread,
        };
        for outcome in [Outcome::Done, Outcome::Canceled] {
            let closed = Stage::Closed { outcome };
            assert_eq!(closed.clone().next(report()), Err(Finished));
            assert_eq!(
                closed.next(StageEvent::Implementing).unwrap().next(report()),
                Ok(UNREAD)
            );
        }
        for open in [Stage::Planning, Stage::Implementing, ready("1")] {
            assert_eq!(open.next(report()), Ok(UNREAD));
        }
    }

    #[test]
    fn finished_work_shows_ready_or_shipped_only_once_the_agent_stopped() {
        use SessionStatus::*;
        let closed = |outcome| Stage::Closed { outcome };
        for (stage, phase) in [(ready("1"), Phase::Ready), (closed(Outcome::Done), Phase::Shipped)] {
            assert_eq!(Phase::of(&stage, Some(Working)), None);
            assert_eq!(Phase::of(&stage, Some(Idle)), Some(phase));
            assert_eq!(Phase::of(&stage, None), Some(phase));
        }
        for status in [Some(Working), Some(Idle), None] {
            assert_eq!(Phase::of(&Stage::Planning, status), Some(Phase::Planning));
            assert_eq!(Phase::of(&Stage::Implementing, status), Some(Phase::Implementing));
            assert_eq!(Phase::of(&closed(Outcome::Canceled), status), None);
        }
    }
}
