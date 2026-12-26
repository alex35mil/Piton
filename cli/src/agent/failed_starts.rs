//! An agent retries a session whose start failed (`session_retry`): one it started or manages, in place, once. The daemon
//! decides (`daemon/failed_starts.rs`); nothing is asked of the user, and what's theirs to settle is refused.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::{
    daemon::{Daemon, RetryRefusal},
    session::SessionKey,
};

/// The request on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRetry {
    /// The session, as its failure's notice names it.
    pub session: SessionKey,
}

/// What the agent gets back, one line.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RetryResponse {
    /// It's starting again: another failure is told to the agent and the user.
    SessionRetried,
    RetryRefused {
        refusal: RetryRefusal,
        /// The refusal in words, for the agent.
        message: String,
    },
}

pub async fn serve(daemon: &Arc<Daemon>, session: SessionKey, request: SessionRetry) -> RetryResponse {
    match daemon.retry_failed_start(session, request.session).await {
        Ok(()) => RetryResponse::SessionRetried,
        Err(refusal) => {
            crate::log!("session {session}: retry of {} refused: {refusal}", request.session);
            RetryResponse::RetryRefused {
                message: refusal.to_string(),
                refusal,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_the_wire() {
        let request: SessionRetry = serde_json::from_value(serde_json::json!({"session": 7})).unwrap();
        assert_eq!(request, SessionRetry { session: 7 });
        // An approval is the user's: an agent has no way to send one.
        assert!(serde_json::from_value::<SessionRetry>(serde_json::json!({"session": 7, "approve": "a"})).is_err());
        let refused = RetryResponse::RetryRefused {
            refusal: RetryRefusal::RetriedAlready { session: 7 },
            message: "m".into(),
        };
        assert_eq!(
            serde_json::to_value(refused).unwrap(),
            serde_json::json!({
                "type": "retry_refused",
                "refusal": {"kind": "retried_already", "session": 7},
                "message": "m"
            })
        );
    }
}
