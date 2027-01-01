//! Restarting a live session: its pi stops and the session resumes on its file, so the conversation stays while its
//! extensions, settings, environment, credentials, and sandbox are read again. The daemon restarts sessions itself
//! (a credential refresh), and the user does (`session.restart`).

use std::sync::Arc;

use serde::Serialize;

use super::Daemon;
use crate::session::{Lifecycle, SessionHandle, SessionKey, StopReason, Unfinished};

/// How long a restarted session may take to be live again: a launch behind fnox reads every secret (seconds), and a
/// session whose launch hangs is reported as failed rather than holding whoever restarted it. Its pi gets
/// `RESUME_LOADS` to load before it's live; one that takes longer is live then, and goes on loading.
const RESTART_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(120).saturating_add(super::route::RESUME_LOADS);

/// Why a session's restart didn't bring it back.
#[derive(Debug, thiserror::Error)]
pub enum RestartError {
    #[error("it isn't running")]
    NotLive,
    #[error("it was stopped or removed while it restarted")]
    Gone,
    #[error("{0}")]
    Failed(String),
    #[error("it didn't come back within {}s", RESTART_TIMEOUT.as_secs())]
    TimedOut,
}

/// What the user's restart came to: `session.restart`'s reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Restarted {
    /// The session is live again.
    Restarted,
    /// Nothing changed: a restart would lose this. Ask the user, then send again with `interrupt`.
    Unfinished(Unfinished),
}

impl Daemon {
    /// Restarts a session the caller found idle: prompts sent meanwhile are refused. A turn or a question that began since
    /// then is waited for, never cut: the session's task says so in the same step that begins the stop. Done once it's
    /// live again, or failed with its launch's error.
    pub(super) async fn restart_session(self: &Arc<Self>, key: SessionKey) -> Result<(), RestartError> {
        loop {
            let handle = self.session(key).ok_or(RestartError::NotLive)?;
            let mut changed = self.list_changed.subscribe();
            let unfinished = match handle.restart(false).await.ok_or(RestartError::NotLive)? {
                Ok(()) => return self.live_again(key, &handle, changed).await,
                Err(unfinished) => unfinished,
            };
            if !unfinished.working && !unfinished.needs_input {
                // Only queued messages, which nothing may ever take.
                handle.stop(StopReason::Restart).await;
                return self.live_again(key, &handle, changed).await;
            }
            // Not every end of what it's doing changes the list.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(1), changed.recv()).await;
        }
    }

    /// The user's restart. Without `interrupt`, a session with something to lose isn't touched.
    pub async fn restart_by_user(
        self: &Arc<Self>,
        key: SessionKey,
        interrupt: bool,
    ) -> Result<Restarted, RestartError> {
        let handle = self.live_handle(key).ok_or(RestartError::NotLive)?;
        let changed = self.list_changed.subscribe();
        match handle.restart(interrupt).await.ok_or(RestartError::NotLive)? {
            Err(unfinished) => Ok(Restarted::Unfinished(unfinished)),
            Ok(()) => {
                crate::log!("session {key}: restarting for the user");
                self.live_again(key, &handle, changed).await?;
                Ok(Restarted::Restarted)
            }
        }
    }

    /// Waits until the session whose pi was `stopped`'s is live on a new one: its end resumes it on its file at once
    /// (`pi_ended`). `changed` was subscribed before the stop.
    async fn live_again(
        &self,
        key: SessionKey,
        stopped: &SessionHandle,
        mut changed: tokio::sync::broadcast::Receiver<()>,
    ) -> Result<(), RestartError> {
        // A stop returns before the ended hook moves the record on: until then the old pi still looks live. Only a
        // handle other than the stopped one counts as the session back.
        let restarted = || {
            self.session(key)
                .is_some_and(|now| !Arc::ptr_eq(&now.shared, &stopped.shared))
        };
        let deadline = tokio::time::Instant::now() + RESTART_TIMEOUT;
        loop {
            let record = self.records.get(key).ok_or(RestartError::Gone)?;
            match record.placement.lifecycle() {
                Some(Lifecycle::Live { .. }) if restarted() => return Ok(()),
                Some(Lifecycle::Failed { error, .. }) => return Err(RestartError::Failed(error.to_string())),
                Some(Lifecycle::Stopped { .. }) | None => return Err(RestartError::Gone),
                Some(Lifecycle::Live { .. } | Lifecycle::Creating { .. }) => {}
            }
            match tokio::time::timeout_at(deadline, changed.recv()).await {
                Ok(Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) | Err(_) => {
                    return Err(RestartError::TimedOut);
                }
            }
        }
    }
}
