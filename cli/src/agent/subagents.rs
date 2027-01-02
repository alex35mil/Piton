//! What code in pi's process says about a subagent it runs for the session, such as a reviewer (`subagent`): that it started,
//! what its responses used, and how it ended. The daemon keeps it (`daemon/subagents.rs`), and nobody is asked. A session
//! reaches only its own subagents.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    daemon::{Daemon, SubagentError},
    pi::models::{ModelRef, ThinkingLevel},
    session::{
        SessionKey,
        subagent::{SubagentEnd, SubagentId, SubagentKind, SubagentModel},
    },
};

/// The request on the wire.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubagentOp {
    Started {
        works_as: SubagentKind,
        model: ModelRef,
        /// None: the model's own default.
        thinking: Option<ThinkingLevel>,
    },
    /// Its pi reported that something was used: the record without any content, and when that pi's run started (Unix ms).
    Reported {
        subagent: SubagentId,
        run_started: u64,
        record: Map<String, Value>,
    },
    /// Whether it gave an answer its session can use.
    Ended { subagent: SubagentId, answered: bool },
}

/// What's answered, one line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::enum_variant_names, reason = "the names on the wire")]
pub enum SubagentResponse {
    SubagentStarted { subagent: SubagentId },
    SubagentNoted,
    SubagentRefused { message: String },
}

/// Blocking: the state database.
pub fn serve(daemon: &Daemon, session: SessionKey, op: SubagentOp) -> SubagentResponse {
    let noted = |done: Result<(), SubagentError>| done.map(|()| SubagentResponse::SubagentNoted);
    let answer = match op {
        SubagentOp::Started {
            works_as,
            model,
            thinking,
        } => daemon
            .subagent_started(session, works_as, &SubagentModel { model, thinking })
            .map(|subagent| SubagentResponse::SubagentStarted { subagent }),
        SubagentOp::Reported {
            subagent,
            run_started,
            record,
        } => noted(daemon.subagent_reported(session, subagent, run_started, &record)),
        SubagentOp::Ended { subagent, answered } => {
            let end = match answered {
                true => SubagentEnd::Done,
                false => SubagentEnd::Failed,
            };
            noted(daemon.subagent_ended(session, subagent, end))
        }
    };
    answer.unwrap_or_else(|e| SubagentResponse::SubagentRefused { message: e.to_string() })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn requests_parse_strictly() {
        let parse = |v: Value| serde_json::from_value::<SubagentOp>(v);
        let started = json!({"kind": "started", "works_as": "review", "model": {"provider": "faux", "id": "faux-1"}});
        assert_eq!(
            parse(started.clone()).unwrap(),
            SubagentOp::Started {
                works_as: SubagentKind::Review,
                model: ModelRef::new("faux", "faux-1"),
                thinking: None
            }
        );
        let mut of_another = started;
        of_another["session"] = json!(4);
        assert!(parse(of_another).is_err(), "the session is the caller's");
        assert!(parse(json!({"kind": "reported", "subagent": 3, "record": {}})).is_err());
        assert_eq!(
            parse(json!({"kind": "ended", "subagent": 3, "answered": true})).unwrap(),
            SubagentOp::Ended {
                subagent: SubagentId(3),
                answered: true
            }
        );
    }
}
