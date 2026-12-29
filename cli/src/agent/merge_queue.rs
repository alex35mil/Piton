//! A session's workflow asks for its turn to merge into a branch, or leaves the line (`merge_turn`). The queue is
//! `crate::merge_queue`; the daemon runs it (`daemon/merge_queue.rs`). Nothing is asked of the user: a turn approves no
//! merge, it only says when to check and merge.

use std::{path::PathBuf, sync::Arc};

use serde::{Deserialize, Serialize};

use super::relations::Checkouts;
use crate::{
    daemon::{Daemon, MergeTurn},
    merge_queue::{AskedBy, Shipping, Target},
    relations::Repository,
    session::SessionKey,
};

/// The request on the wire: `directory` is the workflow entity's, absolute.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MergeTurnOp {
    /// Joins the line for `target`, or keeps its place in it.
    Ask {
        directory: PathBuf,
        repository: Repository,
        target: String,
        asked_by: AskedBy,
    },
    /// It merged, or doesn't ship after all.
    Leave { directory: PathBuf },
}

/// What the workflow gets back, one line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MergeTurnResponse {
    MergeTurnYours,
    /// How many are ahead, and who has the turn.
    MergeTurnWaiting {
        ahead: usize,
        first: String,
    },
    /// Whether it was in line.
    MergeQueueLeft {
        was: bool,
    },
    MergeTurnFailed {
        message: String,
    },
    /// The session ended.
    Ended,
}

/// Blocking: the state database.
pub fn serve(daemon: &Arc<Daemon>, session: SessionKey, op: MergeTurnOp) -> MergeTurnResponse {
    let Some(handle) = daemon.session(session) else {
        return MergeTurnResponse::Ended;
    };
    let checkouts = Checkouts::of(&handle.facts.workspace);
    let failed = |e: String| MergeTurnResponse::MergeTurnFailed { message: e };
    let shipping = |directory: PathBuf| {
        checkouts
            .workflow_entity_directory(&directory)
            .map(|directory| Shipping {
                source: checkouts.source.clone(),
                directory,
            })
            .map_err(|refusal| refusal.to_string())
    };
    match op {
        MergeTurnOp::Ask {
            directory,
            repository,
            target,
            asked_by,
        } => {
            let shipping = match shipping(directory) {
                Ok(shipping) => shipping,
                Err(e) => return failed(e),
            };
            let target = Target {
                repository,
                branch: target,
            };
            match daemon.ask_merge_turn(session, &target, shipping, asked_by) {
                Ok(MergeTurn::Yours) => MergeTurnResponse::MergeTurnYours,
                Ok(MergeTurn::Waiting { ahead, first }) => MergeTurnResponse::MergeTurnWaiting { ahead, first },
                Err(e) => failed(e.to_string()),
            }
        }
        MergeTurnOp::Leave { directory } => {
            let shipping = match shipping(directory) {
                Ok(shipping) => shipping,
                Err(e) => return failed(e),
            };
            match daemon.leave_merge_queue(&shipping) {
                Ok(was) => MergeTurnResponse::MergeQueueLeft { was },
                Err(e) => failed(e.to_string()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn on_the_wire() {
        let parse = |v: serde_json::Value| serde_json::from_value::<MergeTurnOp>(v);
        let ask =
            json!({"kind": "ask", "directory": "/d", "repository": "O/r", "target": "main", "asked_by": "ship_task"});
        assert_eq!(
            parse(ask.clone()).unwrap(),
            MergeTurnOp::Ask {
                directory: "/d".into(),
                repository: "o/r".to_string().try_into().unwrap(),
                target: "main".into(),
                asked_by: AskedBy::ShipTask,
            }
        );
        for asked_by in [
            AskedBy::SubmitTask,
            AskedBy::ShipTask,
            AskedBy::PrepareIntegrationMerge,
            AskedBy::TakeMergeTurn,
        ] {
            assert_eq!(serde_json::to_value(asked_by).unwrap(), asked_by.tool());
        }
        let mut stray = ask;
        stray["first"] = json!(true);
        assert!(parse(stray).is_err());
        assert!(parse(json!({"kind": "leave", "directory": "/d"})).is_ok());
        assert_eq!(
            serde_json::to_value(MergeTurnResponse::MergeTurnWaiting {
                ahead: 2,
                first: "#1 A".into()
            })
            .unwrap(),
            json!({"type": "merge_turn_waiting", "ahead": 2, "first": "#1 A"})
        );
    }
}
