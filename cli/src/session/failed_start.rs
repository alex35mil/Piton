//! A session's start that failed: who handles it, and what's kept about it until the session runs. The agent that started
//! it may retry it once in place; everything else is the user's, who is also told when the agent hasn't retried it within
//! [`AGENT_WAIT`]. So a failed start always reaches someone. See "Failed starts" in docs/design.md.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{
    StartedBy,
    lifecycle::{LaunchCause, StepError},
};
use crate::project::WorkerRefusal;

/// How long the agent has to retry a failed start before the user is told. It covers every way it may not: it's
/// busy, stopped, never ran, or decided to leave it.
pub const AGENT_WAIT: Duration = Duration::from_secs(5 * 60);

/// What a failure needs before the session can start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Remedy {
    /// It may pass when it's tried again.
    Retry,
    /// Only the user can settle it: their decision, or a setting. No agent answers it.
    User,
    /// Nothing: the user stopped the start themselves.
    Nothing,
}

impl Remedy {
    pub fn of(error: &StepError) -> Remedy {
        match error {
            StepError::Stopped => Remedy::Nothing,
            StepError::TrustNeeded { .. } => Remedy::User,
            StepError::Title { cause, .. } | StepError::Launch { cause, .. } => match cause {
                LaunchCause::Settings => Remedy::User,
                LaunchCause::Other => Remedy::Retry,
            },
            StepError::Worker { refusal } => match refusal {
                WorkerRefusal::ProtectedFilesUpdate(_)
                | WorkerRefusal::UpdateDenied { .. }
                | WorkerRefusal::InvalidConfiguration { .. }
                | WorkerRefusal::IntegrationUnavailable { .. }
                | WorkerRefusal::BadWorkersDir { .. }
                | WorkerRefusal::NotCleared { .. }
                | WorkerRefusal::UnknownDefault { .. } => Remedy::User,
                WorkerRefusal::NotARepository { .. }
                | WorkerRefusal::InvalidName { .. }
                | WorkerRefusal::Exists { .. }
                | WorkerRefusal::BeingDeleted { .. }
                | WorkerRefusal::NotAWorker { .. }
                | WorkerRefusal::Leftovers { .. }
                | WorkerRefusal::HasChildren { .. }
                | WorkerRefusal::Changed { .. }
                | WorkerRefusal::OutsideProject { .. }
                | WorkerRefusal::Fetch { .. }
                | WorkerRefusal::Failed { .. } => Remedy::Retry,
            },
            StepError::Prompt { .. }
            | StepError::TimedOut { .. }
            | StepError::Interrupted { .. }
            | StepError::FileInUse { .. } => Remedy::Retry,
        }
    }
}

/// Why a start failed, as a notification tells the user. The two questions the apps ask have terminal texts of their own,
/// which name commands and commits.
pub fn told_as(error: &StepError) -> String {
    match error {
        StepError::TrustNeeded { .. } => "the project needs your trust first".into(),
        StepError::Worker {
            refusal: WorkerRefusal::ProtectedFilesUpdate(blocked),
        } => format!(
            "its new worker changes protected files, which you approve: {}",
            blocked.files.join(", ")
        ),
        StepError::Worker { .. }
        | StepError::Title { .. }
        | StepError::Launch { .. }
        | StepError::Prompt { .. }
        | StepError::TimedOut { .. }
        | StepError::Stopped
        | StepError::Interrupted { .. }
        | StepError::FileInUse { .. } => error.to_string(),
    }
}

/// Who handles a failed start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum Handling {
    /// The agent that may retry it, once (`Daemon::retrying_agent`).
    Agent,
    /// The user, told at once.
    User { why: WhyUser },
}

/// Why a failed start is the user's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhyUser {
    /// It was retried, by the agent or the user, and failed again.
    RetriedAlready,
    /// Only they can settle it ([`Remedy::User`]).
    Decides,
    /// No agent is there to retry it.
    NoAgent,
    /// They started it themselves.
    StartedIt,
}

impl Handling {
    /// Who handles a failure that needs `remedy`, of a session with `kept` from its earlier failures; none for one that's
    /// nothing to report.
    pub fn of(kept: Option<FailedStart>, remedy: Remedy, started_by: StartedBy, has_agent: bool) -> Option<Handling> {
        let user = |why| Some(Handling::User { why });
        match remedy {
            Remedy::Nothing => return None,
            Remedy::Retry | Remedy::User => {}
        }
        match kept {
            Some(FailedStart::Retried) => return user(WhyUser::RetriedAlready),
            Some(FailedStart::WithAgent { .. } | FailedStart::WithUser) | None => {}
        }
        match (remedy, has_agent, started_by) {
            (Remedy::User, _, _) => user(WhyUser::Decides),
            (Remedy::Retry | Remedy::Nothing, false, _) => user(WhyUser::NoAgent),
            (Remedy::Retry | Remedy::Nothing, true, StartedBy::User) => user(WhyUser::StartedIt),
            (Remedy::Retry | Remedy::Nothing, true, StartedBy::Chat { .. } | StartedBy::Session { .. }) => {
                Some(Handling::Agent)
            }
        }
    }
}

/// What an agent told of a failed start may do about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NextStep {
    /// Retry it, once.
    Retry,
    /// Nothing: the agent that started it may retry it.
    StarterRetries,
    /// Nothing: it's the user's.
    User { why: WhyUser },
}

impl NextStep {
    /// For an agent that `may_retry` the start `handling` is about, or is only told of it.
    pub fn of(handling: Handling, may_retry: bool) -> NextStep {
        match (handling, may_retry) {
            (Handling::Agent, true) => NextStep::Retry,
            (Handling::Agent, false) => NextStep::StarterRetries,
            (Handling::User { why }, true | false) => NextStep::User { why },
        }
    }
}

/// What's kept about a session's failed start, until the session runs or is discarded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum FailedStart {
    /// An agent may retry it; the user is told at `tell_at` (Unix ms) unless it's retried by then.
    WithAgent { tell_at: u64 },
    /// The user was told. The agent may still retry it, when a retry can help.
    WithUser,
    /// Retried, by the agent or the user: another failure is the user's.
    Retried,
}

/// Why the agent can't retry a failed start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoRetry {
    RetriedAlready,
    /// It isn't an agent's to answer ([`Remedy::User`]), or the user stopped it.
    TheUsers,
}

impl FailedStart {
    /// What's kept once a failure at `now` (Unix ms) went to `handling`.
    pub fn handled(handling: Handling, now: u64) -> FailedStart {
        match handling {
            Handling::Agent => FailedStart::WithAgent {
                tell_at: now + AGENT_WAIT.as_millis() as u64,
            },
            Handling::User { why } => match why {
                WhyUser::RetriedAlready => FailedStart::Retried,
                WhyUser::Decides | WhyUser::NoAgent | WhyUser::StartedIt => FailedStart::WithUser,
            },
        }
    }

    /// Whether its agent may retry a start that failed with `error`, `kept` being what's kept about it.
    pub fn agent_may_retry(kept: Option<FailedStart>, error: &StepError) -> Result<(), NoRetry> {
        match (Remedy::of(error), kept) {
            (Remedy::User | Remedy::Nothing, _) => Err(NoRetry::TheUsers),
            (Remedy::Retry, Some(FailedStart::Retried)) => Err(NoRetry::RetriedAlready),
            (Remedy::Retry, Some(FailedStart::WithAgent { .. } | FailedStart::WithUser) | None) => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Step;

    const AGENT: StartedBy = StartedBy::Chat { chat: 1 };

    fn worker(refusal: WorkerRefusal) -> StepError {
        StepError::Worker { refusal }
    }

    #[test]
    fn a_setting_or_a_decision_is_the_user_s_and_the_rest_may_pass() {
        let message = || "x".to_string();
        for (error, remedy) in [
            (StepError::Stopped, Remedy::Nothing),
            (
                StepError::Launch {
                    message: message(),
                    cause: LaunchCause::Settings,
                },
                Remedy::User,
            ),
            (
                StepError::Title {
                    message: message(),
                    cause: LaunchCause::Settings,
                },
                Remedy::User,
            ),
            (
                worker(WorkerRefusal::InvalidConfiguration { message: message() }),
                Remedy::User,
            ),
            (StepError::launch("x"), Remedy::Retry),
            (StepError::title("x"), Remedy::Retry),
            (
                worker(WorkerRefusal::Fetch {
                    checkout: "/w".into(),
                    message: message(),
                }),
                Remedy::Retry,
            ),
            (StepError::Interrupted { step: Step::Worker }, Remedy::Retry),
        ] {
            assert_eq!(Remedy::of(&error), remedy, "{error:?}");
        }
    }

    #[test]
    fn what_an_agent_started_is_an_agent_s_to_retry_once() {
        let user = |why| Some(Handling::User { why });
        for (kept, remedy, started_by, has_agent, handling) in [
            (None, Remedy::Retry, AGENT, true, Some(Handling::Agent)),
            (None, Remedy::Retry, AGENT, false, user(WhyUser::NoAgent)),
            (None, Remedy::Retry, StartedBy::User, true, user(WhyUser::StartedIt)),
            (None, Remedy::User, AGENT, true, user(WhyUser::Decides)),
            (
                Some(FailedStart::Retried),
                Remedy::Retry,
                AGENT,
                true,
                user(WhyUser::RetriedAlready),
            ),
            (None, Remedy::Nothing, AGENT, true, None),
            (Some(FailedStart::Retried), Remedy::Nothing, AGENT, true, None),
        ] {
            assert_eq!(
                Handling::of(kept, remedy, started_by, has_agent),
                handling,
                "{kept:?} {remedy:?} {started_by:?} {has_agent}"
            );
        }
    }

    #[test]
    fn a_retry_is_used_up_whoever_made_it() {
        let error = StepError::launch("x");
        let with_agent = FailedStart::handled(Handling::Agent, 1_000);
        assert_eq!(with_agent, FailedStart::WithAgent { tell_at: 301_000 });
        for kept in [None, Some(with_agent), Some(FailedStart::WithUser)] {
            assert_eq!(FailedStart::agent_may_retry(kept, &error), Ok(()), "{kept:?}");
        }
        assert_eq!(
            FailedStart::agent_may_retry(Some(FailedStart::Retried), &error),
            Err(NoRetry::RetriedAlready)
        );
        let again = Handling::User {
            why: WhyUser::RetriedAlready,
        };
        assert_eq!(FailedStart::handled(again, 0), FailedStart::Retried, "still used up");
        assert_eq!(
            FailedStart::agent_may_retry(None, &StepError::Stopped),
            Err(NoRetry::TheUsers)
        );
    }
}
