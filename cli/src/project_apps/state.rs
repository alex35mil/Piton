//! Where a project app is: one state, and the one function that moves it on. Only the run's own task (`driver.rs`) applies
//! events; everyone else reads the state.

use serde::Serialize;

/// What a run does with one of its definition's commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Prepare,
    Seed,
    Start,
    Reload,
    Reset,
}

impl std::fmt::Display for Step {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Step::Prepare => "prepare",
            Step::Seed => "seed",
            Step::Start => "start",
            Step::Reload => "reload",
            Step::Reset => "reset",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum State {
    Preparing,
    Seeding,
    /// Its `start` runs, and it isn't ready yet.
    Starting,
    Ready,
    Reloading,
    Resetting,
    Stopping,
    Stopped,
    /// Nothing of it runs any more.
    Failed {
        step: Step,
        reason: String,
    },
}

/// What happens to a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The step it's in is done.
    Done,
    /// A reset without a command of its own stopped the app: it's seeded and started again.
    StartOver,
    Reload,
    Reset,
    Stop,
    /// Everything it started ended.
    Ended,
    /// A step failed, or the app ended by itself, and what it started ended too.
    Failed {
        step: Step,
        reason: String,
    },
}

/// An event that can't happen in a state.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{event:?} can't happen to a project app that's {state:?}")]
pub struct Invalid {
    pub state: State,
    pub event: Event,
}

/// Where a state is in a run's life, for whoever waits for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Something is under way: it gets ready or ends.
    Busy,
    Ready,
    /// It ended, for good.
    Over,
}

impl State {
    pub fn next(&self, event: Event) -> Result<State, Invalid> {
        let next = match (self, &event) {
            (State::Preparing, Event::Done) => State::Seeding,
            (State::Seeding, Event::Done) => State::Starting,
            (State::Starting | State::Reloading | State::Resetting, Event::Done) => State::Ready,
            (State::Resetting, Event::StartOver) => State::Seeding,
            (State::Ready, Event::Reload) => State::Reloading,
            (State::Ready, Event::Reset) => State::Resetting,
            (State::Stopping, Event::Ended) => State::Stopped,
            (
                State::Preparing
                | State::Seeding
                | State::Starting
                | State::Ready
                | State::Reloading
                | State::Resetting,
                Event::Stop,
            ) => State::Stopping,
            (
                State::Preparing
                | State::Seeding
                | State::Starting
                | State::Ready
                | State::Reloading
                | State::Resetting,
                Event::Failed { step, reason },
            ) => State::Failed {
                step: *step,
                reason: reason.clone(),
            },
            (State::Ready | State::Stopping | State::Stopped | State::Failed { .. }, Event::Done)
            | (
                State::Preparing
                | State::Seeding
                | State::Starting
                | State::Ready
                | State::Reloading
                | State::Stopping
                | State::Stopped
                | State::Failed { .. },
                Event::StartOver,
            )
            | (
                State::Preparing
                | State::Seeding
                | State::Starting
                | State::Reloading
                | State::Resetting
                | State::Stopping
                | State::Stopped
                | State::Failed { .. },
                Event::Reload | Event::Reset,
            )
            | (
                State::Preparing
                | State::Seeding
                | State::Starting
                | State::Ready
                | State::Reloading
                | State::Resetting
                | State::Stopped
                | State::Failed { .. },
                Event::Ended,
            )
            | (State::Stopping | State::Stopped | State::Failed { .. }, Event::Stop | Event::Failed { .. }) => {
                return Err(Invalid {
                    state: self.clone(),
                    event,
                });
            }
        };
        Ok(next)
    }

    pub fn phase(&self) -> Phase {
        match self {
            State::Preparing
            | State::Seeding
            | State::Starting
            | State::Reloading
            | State::Resetting
            | State::Stopping => Phase::Busy,
            State::Ready => Phase::Ready,
            State::Stopped | State::Failed { .. } => Phase::Over,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed() -> State {
        State::Failed {
            step: Step::Start,
            reason: "x".into(),
        }
    }

    /// Every state with every event: what each leads to, and nothing else is possible.
    #[test]
    fn every_transition() {
        let failure = || Event::Failed {
            step: Step::Start,
            reason: "x".into(),
        };
        let events = || {
            [
                Event::Done,
                Event::StartOver,
                Event::Reload,
                Event::Reset,
                Event::Stop,
                Event::Ended,
                failure(),
            ]
        };
        let (no, stop, fail) = (None, Some(State::Stopping), Some(failed()));
        let table = [
            (
                State::Preparing,
                [
                    Some(State::Seeding),
                    no.clone(),
                    no.clone(),
                    no.clone(),
                    stop.clone(),
                    no.clone(),
                    fail.clone(),
                ],
            ),
            (
                State::Seeding,
                [
                    Some(State::Starting),
                    no.clone(),
                    no.clone(),
                    no.clone(),
                    stop.clone(),
                    no.clone(),
                    fail.clone(),
                ],
            ),
            (
                State::Starting,
                [
                    Some(State::Ready),
                    no.clone(),
                    no.clone(),
                    no.clone(),
                    stop.clone(),
                    no.clone(),
                    fail.clone(),
                ],
            ),
            (
                State::Ready,
                [
                    no.clone(),
                    no.clone(),
                    Some(State::Reloading),
                    Some(State::Resetting),
                    stop.clone(),
                    no.clone(),
                    fail.clone(),
                ],
            ),
            (
                State::Reloading,
                [
                    Some(State::Ready),
                    no.clone(),
                    no.clone(),
                    no.clone(),
                    stop.clone(),
                    no.clone(),
                    fail.clone(),
                ],
            ),
            (
                State::Resetting,
                [
                    Some(State::Ready),
                    Some(State::Seeding),
                    no.clone(),
                    no.clone(),
                    stop,
                    no.clone(),
                    fail,
                ],
            ),
            (
                State::Stopping,
                [
                    no.clone(),
                    no.clone(),
                    no.clone(),
                    no.clone(),
                    no.clone(),
                    Some(State::Stopped),
                    no.clone(),
                ],
            ),
            (State::Stopped, std::array::from_fn(|_| None)),
            (failed(), std::array::from_fn(|_| None)),
        ];
        for (state, expected) in table {
            for (event, expected) in events().into_iter().zip(expected) {
                assert_eq!(state.next(event.clone()).ok(), expected, "{state:?} + {event:?}");
            }
        }
    }
}
