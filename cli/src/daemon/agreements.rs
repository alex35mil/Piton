//! What a project's files propose, and what the user said to it (`crate::agreements`): read fresh each time, asked in a
//! session when it starts, answered there or with `piton agreements`. No agent request reaches this.

use std::{
    collections::{BTreeMap, btree_map::Entry},
    path::PathBuf,
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use super::Daemon;
use crate::{
    agent::agreement_question::Asked,
    agreements::{Answer, Standing, Subject, landing, proposed_landing},
    config::tables::shipping::Landing,
    project::{identity::ProjectId, place::CheckoutPlace},
    session::{SessionCmd, SessionKey, lock, now_ms},
    state::StateError,
};

/// The subjects a session shows a question about now, by ID: dropping one withdraws its question.
#[derive(Debug, Default)]
pub(super) struct Asking(BTreeMap<String, oneshot::Sender<()>>);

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
    fn agreement_project(&self, place: &CheckoutPlace) -> Result<ProjectId, AgreementError> {
        let source = place.source();
        lock(&self.state)
            .project_here(source)?
            .map(|project| project.id)
            .ok_or_else(|| AgreementError::NoProject(source.to_path_buf()))
    }

    /// What the user said to exactly `subject` in `place`'s project.
    pub(super) fn standing(&self, place: &CheckoutPlace, subject: &Subject) -> Result<Standing, StateError> {
        let state = lock(&self.state);
        match state.project_here(place.source())? {
            Some(project) => Ok(state.agreement(project.id, subject)?.into()),
            None => Ok(Standing::Undecided),
        }
    }

    fn proposed(&self, place: &CheckoutPlace) -> Result<Proposed, AgreementError> {
        let project = self.agreement_project(place)?;
        let (mut subjects, mut problems) = (Vec::new(), Vec::new());
        let config = self.config();
        let reads = self.tracker_reads();
        match crate::tracker::proposed_services(&self.tracker_context(&config, &reads), place) {
            Ok(services) => {
                for service in services {
                    match service {
                        Ok(service) => subjects.push(Subject::Service(service)),
                        Err(e) => problems.push(e.to_string()),
                    }
                }
            }
            Err(e) => problems.push(e.to_string()),
        }
        let workspace = place.workspace();
        let shipping = self
            .files_trust(&workspace)
            .map_err(|e| e.to_string())
            .and_then(|trust| {
                let runtime = crate::config::SessionRuntime::Host;
                crate::config::resolve(&workspace, &config.paths, runtime, &trust.filter())
                    .and_then(|resolved| resolved.shipping)
                    .map_err(|e| e.to_string())
            });
        let shipping = match shipping {
            Ok(shipping) => {
                match proposed_landing(&shipping, || crate::agreements::remotes::read(place)) {
                    Ok(landing) => subjects.extend(landing),
                    Err(e) => problems.push(e.to_string()),
                }
                Some(shipping)
            }
            Err(e) => {
                problems.push(e);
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
                Subject::Service(_) => {}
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
        crate::log!(
            "agreements of {}: {} {}",
            place.source().display(),
            match answer {
                Answer::Allowed => "allowed",
                Answer::Denied => "denied",
            },
            subject.lines().join(", ")
        );
        // A session that still shows it needn't.
        lock(&self.asking_agreements).0.remove(&subject.id(project));
        match answer {
            Answer::Allowed => {
                self.publish_statuses(place.source(), super::status_publishing::Owed::Any);
            }
            Answer::Denied => {}
        }
        self.context_answered(place.source());
        Ok(())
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
                daemon.ask_agreement(session, &place, proposed.project, subject);
            }
        });
    }

    fn ask_agreement(
        self: &Arc<Self>,
        session: SessionKey,
        place: &CheckoutPlace,
        project: ProjectId,
        subject: Subject,
    ) {
        let Some(handle) = self.session(session) else { return };
        let id = subject.id(project);
        let withdrawn = match lock(&self.asking_agreements).0.entry(id.clone()) {
            Entry::Occupied(_) => return,
            Entry::Vacant(entry) => {
                let (withdraw, withdrawn) = oneshot::channel();
                entry.insert(withdraw);
                withdrawn
            }
        };
        let (reply, answered) = oneshot::channel();
        let asked = Asked {
            subject: subject.clone(),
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
            lock(&daemon.asking_agreements).0.remove(&id);
            if let Some(answer) = answer
                && let Err(e) = daemon.keep_agreement(&place, project, &subject, answer)
            {
                crate::log!("agreements of {}: can't keep the answer: {e}", place.source().display());
            }
        });
    }
}
