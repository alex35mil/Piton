//! The session's agent, or its workflow, says why it stops for the user (`user_request`), or that it goes on after all.
//! Nothing is asked and nothing waits: the user hears it when the run settles (`session/user_request.rs`).

use serde::{Deserialize, Serialize};

use crate::{
    daemon::Daemon,
    session::{SessionCmd, SessionKey, user_request::UserRequest},
};

/// What's asked.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UserRequestOp {
    /// The run ends needing the user, replacing what it said before.
    Open { request: UserRequest },
    /// The work goes on: it no longer needs the user.
    Withdraw {},
}

/// What's answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UserRequestResponse {
    Noted,
    /// The session ended.
    Ended,
}

pub fn serve(daemon: &Daemon, session: SessionKey, op: UserRequestOp) -> UserRequestResponse {
    let request = match op {
        UserRequestOp::Open { request } => Some(request),
        UserRequestOp::Withdraw {} => None,
    };
    let sent = daemon
        .session(session)
        .is_some_and(|handle| handle.tx.send(SessionCmd::UserRequest(request)).is_ok());
    match sent {
        true => UserRequestResponse::Noted,
        false => UserRequestResponse::Ended,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::user_request::UserRequestReason;

    #[test]
    fn ops_parse_strictly() {
        let parse = |v: serde_json::Value| serde_json::from_value::<UserRequestOp>(v);
        assert_eq!(
            parse(serde_json::json!({"kind": "open", "request": {"reason": "blocked", "headline": "No key"}})).unwrap(),
            UserRequestOp::Open {
                request: UserRequest {
                    reason: UserRequestReason::Blocked,
                    headline: "No key".into(),
                    context: None
                }
            }
        );
        assert_eq!(
            parse(serde_json::json!({"kind": "withdraw"})).unwrap(),
            UserRequestOp::Withdraw {}
        );
        assert!(parse(serde_json::json!({"kind": "open", "request": {"reason": "bored", "headline": "x"}})).is_err());
    }
}
