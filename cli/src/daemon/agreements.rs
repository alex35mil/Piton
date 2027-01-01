//! What a project's files propose, and what the user said to it (`crate::agreements`): read fresh each time, asked in a
//! session when it starts, answered there or with `piton agreements`. No agent request reaches this.

use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use super::{Daemon, tracker_connections::ToConnect};
use crate::{
    agent::agreement_question::{Asked, Asks, Decided},
    agreements::{Answer, Standing, Subject, landing},
    config::tables::shipping::Landing,
    launch::LaunchError,
    project::{identity::ProjectId, place::CheckoutPlace},
    session::{SessionCmd, SessionKey, lock, now_ms},
    state::{Declined, StateError},
    tracker::TrackerError,
};

/// The questions sessions show now, each by [`question_of`]: there's one at a time of each.
#[derive(Debug, Default)]
pub(super) struct Asking {
    open: BTreeMap<String, OpenQuestion>,
    /// How many were asked.
    asked: u64,
}

/// A question a session shows: dropping it withdraws it.
#[derive(Debug)]
struct OpenQuestion {
    nth: u64,
    /// What names what it shows.
    shown: String,
    _withdraw: oneshot::Sender<()>,
}

impl Asking {
    /// Takes the place of `question` for one that shows `shown`: its number, and what resolves when it's withdrawn. An older
    /// one that shows something else by now is withdrawn. None when a session shows exactly this.
    fn open(&mut self, question: &str, shown: &str) -> Option<(u64, oneshot::Receiver<()>)> {
        if self.open.get(question).is_some_and(|open| open.shown == shown) {
            return None;
        }
        self.asked += 1;
        let (_withdraw, withdrawn) = oneshot::channel();
        let question_open = OpenQuestion {
            nth: self.asked,
            shown: shown.into(),
            _withdraw,
        };
        self.open.insert(question.into(), question_open);
        Some((self.asked, withdrawn))
    }

    /// The question with this number is over.
    fn close(&mut self, question: &str, nth: u64) {
        if self.open.get(question).is_some_and(|open| open.nth == nth) {
            self.open.remove(question);
        }
    }
}

/// What makes two questions one: the subject, and for a tracker the project, which has one connection.
pub(super) fn question_of(project: ProjectId, subject: &Subject) -> String {
    match subject {
        Subject::Service(_) | Subject::Landing { .. } => subject.id(project),
        Subject::Connection(_) => format!("tracker of {project}"),
    }
}

/// A project's subjects, for the command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agreements {
    pub source: PathBuf,
    pub subjects: Vec<Stated>,
    /// How work lands now, when it can be told.
    pub lands_by: Option<Landing>,
    /// What can't be told, and why.
    pub problems: Vec<String>,
}

/// A subject as it's shown, with where it stands. Its ID is of exactly these facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stated {
    pub id: String,
    pub title: String,
    pub lines: Vec<String>,
    pub standing: Standing,
}

#[derive(Debug, thiserror::Error)]
pub enum AgreementError {
    #[error(transparent)]
    Place(#[from] crate::project::place::PlaceRefusal),
    #[error(transparent)]
    State(#[from] StateError),
    #[error("{} isn't a project", .0.display())]
    NoProject(PathBuf),
    #[error(
        "nothing in this project has the ID {0} now: what it was for has changed, or was never asked. See `piton agreements \
         status`"
    )]
    Changed(String),
}

/// What the files propose now.
struct Proposed {
    project: ProjectId,
    subjects: Vec<Subject>,
    shipping: Option<crate::config::tables::shipping::Shipping>,
    problems: Vec<String>,
}

impl Daemon {
    /// The project of the very repository `place` was found with: an answer is never another one's at its path.
    pub(super) fn agreement_project(&self, place: &CheckoutPlace) -> Result<ProjectId, AgreementError> {
        self.project_of(place)?
            .project
            .ok_or_else(|| AgreementError::NoProject(place.source().to_path_buf()))
    }

    /// What the user said to exactly `subject` in `place`'s project.
    pub(super) fn standing(&self, place: &CheckoutPlace, subject: &Subject) -> Result<Standing, TrackerError> {
        match self.project_of(place).map_err(LaunchError::from)?.project {
            Some(project) => Ok(lock(&self.state).agreement(project, subject)?.into()),
            None => Ok(Standing::Undecided),
        }
    }

    fn proposed(&self, place: &CheckoutPlace) -> Result<Proposed, AgreementError> {
        let project = self.agreement_project(place)?;
        let (mut subjects, mut problems) = (Vec::new(), Vec::new());
        let config = self.config();
        let reads = self.tracker_reads();
        let shipping = match crate::tracker::proposals(&self.tracker_context(&config, &reads), place) {
            Ok(proposals) => {
                for service in proposals.services {
                    match service {
                        Ok(service) => subjects.push(Subject::Service(service)),
                        Err(e) => problems.push(e),
                    }
                }
                match proposals.landing {
                    Ok(landing) => subjects.extend(landing),
                    Err(e) => problems.push(e.to_string()),
                }
                proposals.shipping.map_err(|e| problems.push(e.to_string())).ok()
            }
            Err(e) => {
                problems.push(e.to_string());
                None
            }
        };
        problems.dedup();
        Ok(Proposed {
            project,
            subjects,
            shipping,
            problems,
        })
    }

    /// What `place`'s files propose, and what the user said to it.
    pub fn agreements(&self, place: &CheckoutPlace) -> Result<Agreements, AgreementError> {
        let proposed = self.proposed(place)?;
        let mut subjects = Vec::new();
        let mut lands = Standing::Undecided;
        for subject in &proposed.subjects {
            let standing: Standing = lock(&self.state).agreement(proposed.project, subject)?.into();
            match subject {
                Subject::Landing { .. } => lands = standing,
                Subject::Service(_) | Subject::Connection(_) => {}
            }
            subjects.push(Stated {
                id: subject.id(proposed.project),
                title: subject.title(),
                lines: subject.lines(),
                standing,
            });
        }
        Ok(Agreements {
            source: place.source().to_path_buf(),
            subjects,
            lands_by: proposed.shipping.as_ref().map(|shipping| landing(shipping, lands)),
            problems: proposed.problems,
        })
    }

    /// Records the user's answer to the subject `id` names, as `place`'s files have it now.
    pub fn answer_agreement(
        self: &Arc<Self>,
        place: &CheckoutPlace,
        id: &str,
        answer: Answer,
    ) -> Result<Agreements, AgreementError> {
        let proposed = self.proposed(place)?;
        let subject = proposed
            .subjects
            .iter()
            .find(|subject| subject.id(proposed.project) == id)
            .ok_or_else(|| AgreementError::Changed(id.to_string()))?;
        self.keep_agreement(place, proposed.project, subject, answer)?;
        self.agreements(place)
    }

    /// Forgets every answer of the project's: it's asked again.
    pub fn reset_agreements(&self, place: &CheckoutPlace) -> Result<Agreements, AgreementError> {
        let project = self.agreement_project(place)?;
        let forgotten = lock(&self.state).forget_agreements(project)?;
        self.tokens.forget();
        crate::log!("agreements of {}: {forgotten} forgotten", place.source().display());
        self.agreements(place)
    }

    fn keep_agreement(
        self: &Arc<Self>,
        place: &CheckoutPlace,
        project: ProjectId,
        subject: &Subject,
        answer: Answer,
    ) -> Result<(), StateError> {
        lock(&self.state).keep_agreement(project, subject, answer, now_ms())?;
        self.tokens.forget();
        crate::log!(
            "agreements of {}: {} {}",
            place.source().display(),
            match answer {
                Answer::Allowed => "allowed",
                Answer::Denied => "denied",
            },
            subject.lines().join(", ")
        );
        self.stop_asking(&question_of(project, subject));
        match answer {
            Answer::Allowed => {
                self.publish_statuses(place.source(), super::status_publishing::Owed::Any);
            }
            Answer::Denied => {}
        }
        self.context_answered(place.source());
        Ok(())
    }

    /// The user decided: a session that still shows `question` ([`question_of`]) needn't.
    pub(super) fn stop_asking(&self, question: &str) {
        lock(&self.asking_agreements).open.remove(question);
    }

    /// Asks in `session`, which just started at `place`, what the user hasn't answered yet and no other session asks.
    pub(super) fn ask_agreements(self: &Arc<Self>, session: SessionKey, place: &CheckoutPlace) {
        let (daemon, place) = (self.clone(), place.clone());
        let runtime = tokio::runtime::Handle::current();
        // Reads files and runs Git.
        tokio::task::spawn_blocking(move || {
            let proposed = match daemon.proposed(&place) {
                Ok(proposed) => proposed,
                Err(AgreementError::NoProject(_)) => return,
                Err(e) => return crate::log!("agreements of {}: can't ask: {e}", place.source().display()),
            };
            let _runtime = runtime.enter();
            for subject in proposed.subjects {
                match lock(&daemon.state).agreement(proposed.project, &subject) {
                    Ok(None) => {}
                    Ok(Some(_)) => continue,
                    Err(e) => {
                        crate::log!("agreements of {}: can't ask: {e}", place.source().display());
                        continue;
                    }
                }
                daemon.ask_agreement(session, &place, proposed.project, subject, Asks::Allow);
            }
            match daemon.tracker_to_ask(&place) {
                Ok(Some(ToConnect {
                    project,
                    subject,
                    shown,
                    over,
                })) => daemon.ask_agreement(session, &place, project, subject, Asks::Connect { shown, over }),
                Ok(None) => {}
                Err(e) => crate::log!("tracker of {}: can't ask: {e}", place.source().display()),
            }
        });
    }

    fn ask_agreement(
        self: &Arc<Self>,
        session: SessionKey,
        place: &CheckoutPlace,
        project: ProjectId,
        subject: Subject,
        asks: Asks,
    ) {
        let Some(handle) = self.session(session) else { return };
        let question = question_of(project, &subject);
        let shown = match &asks {
            Asks::Allow => question.clone(),
            Asks::Connect { shown, .. } => shown.clone(),
        };
        let Some((nth, withdrawn)) = lock(&self.asking_agreements).open(&question, &shown) else {
            return;
        };
        let (reply, answered) = oneshot::channel();
        let asked = Asked {
            subject: subject.clone(),
            asks: asks.clone(),
            project: place.source().to_path_buf(),
            reply,
        };
        let sent = handle.tx.send(SessionCmd::AgreementQuestion { asked }).is_ok();
        let (daemon, place) = (self.clone(), place.clone());
        tokio::spawn(async move {
            // Closed without an answer when the session ends, or the user says "not now".
            let answer = match sent {
                true => tokio::select! {
                    answer = answered => answer.ok(),
                    _ = withdrawn => None,
                },
                false => None,
            };
            // Wakes the session, so a withdrawn question goes at once.
            let _ = handle.tx.send(SessionCmd::Settle);
            lock(&daemon.asking_agreements).close(&question, nth);
            let told = match (answer, asks) {
                (None, _) => None,
                (Some(Decided::Answer(answer)), Asks::Allow) => daemon
                    .keep_agreement(&place, project, &subject, answer)
                    .err()
                    .map(|e| format!("Piton can't keep your answer: {e}")),
                (Some(Decided::Answer(_)), Asks::Connect { over, .. }) => match &subject {
                    Subject::Connection(proposal) => {
                        match daemon.decline_tracker(&place, project, proposal, over.as_deref()) {
                            Ok(Declined::Kept | Declined::Disconnected) => None,
                            Ok(Declined::Outdated) => Some(
                                "The project was connected to its tracker after this was asked, and stays so. `piton tracker \
                                 disconnect` ends it"
                                    .into(),
                            ),
                            Err(e) => Some(format!("Piton can't keep your answer: {e}")),
                        }
                    }
                    Subject::Service(_) | Subject::Landing { .. } => None,
                },
                // Only a question about a tracker offers it.
                (Some(Decided::Connect(_)), Asks::Allow) => None,
                // Writes a file and asks Git.
                (Some(Decided::Connect(exchange)), Asks::Connect { shown, .. }) => {
                    let (connecting, at) = (daemon.clone(), place.clone());
                    let connected =
                        tokio::task::spawn_blocking(move || connecting.connect_tracker(&at, &shown, exchange)).await;
                    match connected {
                        Ok(Ok((_, added))) => added.map(|added| added.to_string()),
                        Ok(Err(e)) => Some(format!("The project isn't connected to its tracker: {e}")),
                        Err(e) => Some(format!("The project isn't connected to its tracker: {e}")),
                    }
                }
            };
            if let Some(told) = told {
                crate::log!("agreements of {}: {told}", place.source().display());
                let _ = handle.tx.send(SessionCmd::Notice(told));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One question at a time of each, and the end of an older one doesn't take the newer one away.
    #[test]
    fn a_question_that_shows_something_else_takes_the_older_ones_place() {
        let mut asking = Asking::default();
        let (first, mut withdrawn) = asking.open("tracker of 1", "a").unwrap();
        assert!(
            asking.open("tracker of 1", "a").is_none(),
            "a session shows exactly this"
        );
        assert!(asking.open("tracker of 2", "a").is_some(), "another project's");
        assert!(
            withdrawn
                .try_recv()
                .is_err_and(|e| e == oneshot::error::TryRecvError::Empty)
        );
        let (second, mut newer) = asking.open("tracker of 1", "b").unwrap();
        assert!(
            withdrawn
                .try_recv()
                .is_err_and(|e| e == oneshot::error::TryRecvError::Closed)
        );
        asking.close("tracker of 1", first);
        assert!(
            newer
                .try_recv()
                .is_err_and(|e| e == oneshot::error::TryRecvError::Empty)
        );
        asking.close("tracker of 1", second);
        assert!(asking.open("tracker of 1", "b").is_some(), "asked again once it's over");
    }
}
