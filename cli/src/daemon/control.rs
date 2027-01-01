//! Control requests: one request and one response per connection (`piton ls`, `start`, `stop`, `worker`, `logging`).

use std::sync::Arc;

use super::{
    Daemon,
    protocol::{ControlRequest, ControlResponse},
};
use crate::{
    project::place::CheckoutPlace,
    session::{StopReason, lock},
};

fn agreements(result: Result<super::Agreements, super::agreements::AgreementError>) -> ControlResponse {
    match result {
        Ok(agreements) => ControlResponse::Agreements { agreements },
        Err(e) => ControlResponse::Error { message: e.to_string() },
    }
}

fn tracker(result: Result<super::TrackerStatus, super::tracker_connections::ConnectError>) -> ControlResponse {
    match result {
        Ok(tracker) => ControlResponse::Tracker {
            tracker: Box::new(tracker),
            note: None,
        },
        Err(e) => ControlResponse::Error { message: e.to_string() },
    }
}

impl Daemon {
    pub(super) async fn control(self: &Arc<Self>, request: ControlRequest) -> ControlResponse {
        match request {
            ControlRequest::List => {
                let sessions = lock(&self.sessions).values().map(|s| s.snapshot().info()).collect();
                ControlResponse::Sessions { sessions }
            }
            ControlRequest::Create(request) => match self.create_session(request, super::Caller::Cli).await {
                Ok(super::Created::Session(session)) => ControlResponse::Created { session },
                Ok(super::Created::Chat(chat)) => ControlResponse::StartedInChat { chat },
                Ok(super::Created::TrustNeeded(needed)) => ControlResponse::TrustNeeded { needed },
                Err(e) => ControlResponse::Error { message: e.to_string() },
            },
            ControlRequest::Draft { target, text } => match self.new_draft(
                target,
                crate::session::message_text::MessageText::read(&text),
                super::Caller::Cli,
            ) {
                Ok(draft) => ControlResponse::Drafted { draft },
                Err(e) => ControlResponse::Error { message: e.to_string() },
            },
            ControlRequest::TrustStatus { workspace, about } => {
                trust_response(self.trust_status(&super::TrustTarget::of(about, workspace)))
            }
            ControlRequest::TrustDecide {
                workspace,
                about,
                decision,
                grants,
            } => trust_response(self.decide_trust(&super::TrustTarget::of(about, workspace), decision.into(), &grants)),
            ControlRequest::TrustReset { workspace, about } => {
                trust_response(self.reset_trust(&super::TrustTarget::of(about, workspace)))
            }
            ControlRequest::TrustLocalFiles { workspace } => trust_response(self.claim_local_files(&workspace)),
            ControlRequest::AgreementsStatus { workspace } => {
                agreements(Self::agreement_place(&workspace).and_then(|place| self.agreements(&place)))
            }
            ControlRequest::AgreementsAnswer { workspace, id, answer } => agreements(
                Self::agreement_place(&workspace).and_then(|place| self.answer_agreement(&place, &id, answer)),
            ),
            ControlRequest::AgreementsReset { workspace } => {
                agreements(Self::agreement_place(&workspace).and_then(|place| self.reset_agreements(&place)))
            }
            ControlRequest::TrackerStatus { workspace } => tracker(
                Self::agreement_place(&workspace)
                    .map_err(Into::into)
                    .and_then(|place| self.tracker_status(&place)),
            ),
            ControlRequest::TrackerConnect {
                workspace,
                id,
                exchange,
            } => match Self::agreement_place(&workspace)
                .map_err(Into::into)
                .and_then(|place| self.connect_tracker(&place, &id, exchange))
            {
                Ok((status, added)) => ControlResponse::Tracker {
                    tracker: Box::new(status),
                    note: added.map(|added| added.to_string()),
                },
                Err(e) => tracker(Err(e)),
            },
            ControlRequest::TrackerDisconnect { workspace } => tracker(
                Self::agreement_place(&workspace)
                    .map_err(Into::into)
                    .and_then(|place| self.disconnect_tracker(&place)),
            ),
            ControlRequest::Stop { session } => {
                let Some(handle) = self.find(&session) else {
                    return ControlResponse::Error {
                        message: format!("no live session matches {session}"),
                    };
                };
                crate::log!("session {}: stop requested ({session})", handle.key);
                let forced = handle
                    .stop(StopReason::Requested)
                    .await
                    .is_some_and(|outcome| outcome.forced);
                ControlResponse::Stopped { forced }
            }
            // The CLI waits for the worker, however long its remote takes: nobody follows the phases.
            ControlRequest::WorkerCreate(request) => {
                let made = match CheckoutPlace::containing(&request.source) {
                    Ok(place) => {
                        let phase = tokio::sync::watch::Sender::new(crate::project::WorkerPhase::Waiting);
                        self.create_worker(&place, request, phase).await
                    }
                    Err(refusal) => Err(refusal.into()),
                };
                match made {
                    Ok(worker) => ControlResponse::Worker { worker },
                    Err(refusal) => ControlResponse::WorkerRefused { refusal },
                }
            }
            ControlRequest::WorkerList { source } => {
                let listed = async {
                    let place = CheckoutPlace::containing(&source)?;
                    Ok((self.list_workers(&place).await?, self.not_cleared(place.source())))
                };
                match listed.await {
                    Ok((workers, not_removed)) => ControlResponse::Workers { workers, not_removed },
                    Err(refusal) => ControlResponse::WorkerRefused { refusal },
                }
            }
            ControlRequest::WorkerDelete {
                path,
                force,
                with_children,
            } => {
                let consent = super::DeleteConsent::Leftovers {
                    folder: super::AskedFolder::Any,
                    force,
                    with_children,
                };
                match self.delete_worker(path, consent).await {
                    Ok(super::Deleted { stopped }) => ControlResponse::WorkerDeleted { stopped },
                    Err(refusal) => ControlResponse::WorkerRefused { refusal },
                }
            }
            ControlRequest::Logging => ControlResponse::Logging {
                logging: crate::logging::current_policy(),
            },
            ControlRequest::SetLogging { policy } => {
                self.set_logging(policy);
                ControlResponse::Logging {
                    logging: crate::logging::current_policy(),
                }
            }
        }
    }
}

impl Daemon {
    /// The project a command names by a folder in it.
    fn agreement_place(workspace: &std::path::Path) -> Result<CheckoutPlace, super::agreements::AgreementError> {
        Ok(CheckoutPlace::containing(workspace)?.of_its_project()?)
    }
}

fn trust_response(result: Result<crate::trust::Decided, super::TrustError>) -> ControlResponse {
    match result {
        Ok(decided) => ControlResponse::Trust {
            source: decided.inputs.source,
            trust: decided.state,
        },
        Err(super::TrustError::Decide(crate::trust::DecideError::Changed { checkout, state })) => {
            ControlResponse::TrustChanged {
                source: checkout,
                trust: *state,
            }
        }
        Err(e @ (super::TrustError::Workspace(_) | super::TrustError::Decide(crate::trust::DecideError::State(_)))) => {
            ControlResponse::Error { message: e.to_string() }
        }
    }
}
