//! Where a started workflow entity's work stands ([`Stage`]), what moves it ([`StageEvent`]), when the user sees it
//! ([`ShownStage`]), and the tracker's Status worked out from it ([`Stage::lifecycle`]). The stage is Piton's own, kept on
//! the entity; the rest is derived and never stored.

use serde::{Deserialize, Serialize};

use crate::{
    project::shipped::{Comparison, ShippedContent},
    relations::Lifecycle,
    session::{SessionStatus, context::PullState},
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
    /// Merged, or a parent completed: later runs change nothing.
    Shipped,
    /// Given up: later runs change nothing.
    Canceled,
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

/// What moves a stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageEvent {
    /// The entity started, or is planned again.
    Planning,
    /// Its implementation begins or goes on.
    Implementing,
    /// Its result is reviewed and reported.
    Reported {
        content: ReadyContent,
    },
    /// It shipped, or completed.
    Shipped,
    Canceled,
    /// Its session launched, with what the branch would ship then.
    Launched {
        shipped: ShippedContent,
    },
    /// A run of its session settled, with what the branch would ship then.
    Settled {
        shipped: ShippedContent,
    },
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
            (_, StageEvent::Shipped) => Ok(Stage::Shipped),
            (_, StageEvent::Canceled) => Ok(Stage::Canceled),
            (Stage::Planning | Stage::Implementing | Stage::Ready { .. }, StageEvent::Reported { content }) => {
                Ok(Stage::Ready { content })
            }
            (Stage::Shipped | Stage::Canceled, StageEvent::Reported { .. }) => Err(Finished),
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
                | Stage::Shipped
                | Stage::Canceled
                | Stage::Ready {
                    content: ReadyContent::Recorded { .. },
                }),
                StageEvent::Launched { .. },
            )
            | (
                stage @ (Stage::Planning | Stage::Implementing | Stage::Shipped | Stage::Canceled),
                StageEvent::Settled { .. },
            ) => Ok(stage),
        }
    }

    /// What the tracker's Status should say of work at this stage, whose latest pull request is in `pull`'s state (none:
    /// it has none). Ready work is in review while its pull request is open.
    pub fn lifecycle(&self, pull: Option<PullState>) -> Lifecycle {
        match self {
            Stage::Planning | Stage::Implementing => Lifecycle::InProgress,
            Stage::Ready { .. } => match pull {
                Some(PullState::Open | PullState::Draft) => Lifecycle::InReview,
                Some(PullState::Merged | PullState::Closed) | None => Lifecycle::InProgress,
            },
            Stage::Shipped => Lifecycle::Done,
            Stage::Canceled => Lifecycle::Canceled,
        }
    }

    /// The stage the user sees while the session on it is at `status` (none: no pi runs). Ready, Shipped, and Canceled work
    /// shows none while the agent runs: whether the run changes it is known once it settles.
    pub fn shown(&self, status: Option<SessionStatus>) -> Option<ShownStage> {
        let stopped = |stage| match status {
            Some(SessionStatus::Working | SessionStatus::NeedsInput) => None,
            Some(SessionStatus::Idle | SessionStatus::Stopping) | None => Some(stage),
        };
        match self {
            Stage::Planning => Some(ShownStage::Planning),
            Stage::Implementing => Some(ShownStage::Implementing),
            Stage::Ready { .. } => stopped(ShownStage::Ready),
            Stage::Shipped => stopped(ShownStage::Shipped),
            Stage::Canceled => stopped(ShownStage::Canceled),
        }
    }
}

/// The work a session is on: its stage, and whether it waits for other work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionWork {
    pub stage: Stage,
    /// An open blocker is left that the user didn't waive (`relations/blocker.rs`).
    pub blocked: bool,
}

impl SessionWork {
    /// What the user sees of it while its session is at `status` (none: no pi runs): its stage, or Blocked once the agent
    /// stopped, for work that isn't done yet.
    pub fn shown(&self, status: Option<SessionStatus>) -> Option<ShownStage> {
        let shown = self.stage.shown(status);
        match (shown, status) {
            (
                Some(ShownStage::Planning | ShownStage::Implementing),
                Some(SessionStatus::Idle | SessionStatus::Stopping) | None,
            ) if self.blocked => Some(ShownStage::Blocked),
            (
                Some(
                    ShownStage::Starting
                    | ShownStage::Planning
                    | ShownStage::Implementing
                    | ShownStage::Blocked
                    | ShownStage::Ready
                    | ShownStage::Shipped
                    | ShownStage::Canceled,
                )
                | None,
                _,
            ) => shown,
        }
    }
}

/// What the user sees of a session's work: its stage, that it's on its way to one, or that it waits for other work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShownStage {
    /// A new session for a tracker item, in its first run, before its workflow started. Never an entity's stage.
    Starting,
    Planning,
    Implementing,
    /// Planned or half done, and its agent stopped: other work has to finish first. Never an entity's stage.
    Blocked,
    /// The result is reported, not shipped yet.
    Ready,
    /// Merged, or a parent completed.
    Shipped,
    /// Given up.
    Canceled,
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
        assert_eq!(Stage::Shipped.next(settled("2")), Ok(Stage::Shipped));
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
        for finished in [Stage::Shipped, Stage::Canceled] {
            assert_eq!(finished.clone().next(report()), Err(Finished));
            assert_eq!(
                finished.next(StageEvent::Implementing).unwrap().next(report()),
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
        for (stage, shown) in [
            (ready("1"), ShownStage::Ready),
            (Stage::Shipped, ShownStage::Shipped),
            (Stage::Canceled, ShownStage::Canceled),
        ] {
            assert_eq!(stage.shown(Some(Working)), None);
            assert_eq!(stage.shown(Some(Idle)), Some(shown));
            assert_eq!(stage.shown(None), Some(shown));
        }
        for status in [Some(Working), Some(Idle), None] {
            assert_eq!(Stage::Planning.shown(status), Some(ShownStage::Planning));
            assert_eq!(Stage::Implementing.shown(status), Some(ShownStage::Implementing));
        }
    }

    #[test]
    fn work_that_waits_says_blocked_once_the_agent_stopped_until_it_s_ready() {
        use SessionStatus::*;
        let shown = |stage, status| SessionWork { stage, blocked: true }.shown(status);
        for (stage, own) in [
            (Stage::Planning, ShownStage::Planning),
            (Stage::Implementing, ShownStage::Implementing),
        ] {
            for stopped in [Some(Idle), Some(Stopping), None] {
                assert_eq!(shown(stage.clone(), stopped), Some(ShownStage::Blocked));
            }
            assert_eq!(shown(stage.clone(), Some(Working)), Some(own));
            let free = SessionWork { stage, blocked: false };
            assert_eq!(free.shown(Some(Idle)), Some(own));
        }
        assert_eq!(shown(ready("1"), Some(Idle)), Some(ShownStage::Ready));
        assert_eq!(shown(Stage::Shipped, None), Some(ShownStage::Shipped));
        assert_eq!(shown(Stage::Canceled, None), Some(ShownStage::Canceled));
    }

    #[test]
    fn the_status_follows_the_stage_and_only_ready_work_the_pull_request() {
        use PullState::*;
        for pull in [None, Some(Open), Some(Draft), Some(Merged), Some(Closed)] {
            assert_eq!(Stage::Planning.lifecycle(pull), Lifecycle::InProgress);
            assert_eq!(Stage::Implementing.lifecycle(pull), Lifecycle::InProgress);
            assert_eq!(Stage::Shipped.lifecycle(pull), Lifecycle::Done);
            assert_eq!(Stage::Canceled.lifecycle(pull), Lifecycle::Canceled);
        }
        for pull in [Open, Draft] {
            assert_eq!(ready("1").lifecycle(Some(pull)), Lifecycle::InReview);
        }
        for pull in [None, Some(Merged), Some(Closed)] {
            assert_eq!(ready("1").lifecycle(pull), Lifecycle::InProgress);
        }
    }
}
