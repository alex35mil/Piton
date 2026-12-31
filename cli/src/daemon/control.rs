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
            ControlRequest::TrustStatus { workspace } => {
                let found = CheckoutPlace::containing(&workspace)
                    .and_then(CheckoutPlace::of_its_project)
                    .map_err(|e| e.to_string());
                match found.and_then(|place| {
                    self.trust_state(&place.workspace())
                        .map(|trust| (place.source().to_path_buf(), trust))
                        .map_err(|e| e.to_string())
                }) {
                    Ok((source, trust)) => ControlResponse::Trust { source, trust },
                    Err(message) => ControlResponse::Error { message },
                }
            }
            ControlRequest::TrustDecide {
                workspace,
                decision,
                grants,
            } => self.trust_response(&workspace, self.decide_trust(&workspace, decision.into(), &grants)),
            ControlRequest::TrustReset { workspace } => self.trust_response(&workspace, self.reset_trust(&workspace)),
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
                match self
                    .delete_worker(path, super::DeleteConsent::Leftovers { force, with_children })
                    .await
                {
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

    fn trust_response(
        &self,
        workspace: &std::path::Path,
        result: Result<crate::trust::TrustState, super::TrustError>,
    ) -> ControlResponse {
        let source = CheckoutPlace::containing(workspace)
            .and_then(CheckoutPlace::of_its_project)
            .map(|place| place.source().to_path_buf());
        match (result, source) {
            (Ok(trust), Ok(source)) => ControlResponse::Trust { source, trust },
            (Err(super::TrustError::Decide(crate::trust::DecideError::Changed { checkout, state })), _) => {
                ControlResponse::TrustChanged {
                    source: checkout,
                    trust: *state,
                }
            }
            (
                Err(
                    e @ (super::TrustError::Workspace(_)
                    | super::TrustError::Decide(crate::trust::DecideError::State(_))),
                ),
                _,
            ) => ControlResponse::Error { message: e.to_string() },
            (Ok(_), Err(e)) => ControlResponse::Error { message: e.to_string() },
        }
    }
}
