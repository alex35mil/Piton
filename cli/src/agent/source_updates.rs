//! After shipping, a session's workflow asks for the branch a pull request merged into to be brought up to date in the
//! project's source checkout (`source_update`). The daemon decides which branches count and how they move
//! (`daemon/source_updates.rs`); an update that changes protected files asks the user in the session. The agent never
//! approves: answers come only from clients.

use std::sync::Arc;

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::block::CHOOSE_BELOW;
use crate::{
    daemon::{Daemon, SourceUpdateError, SourceUpdated},
    project::update::{Blocked, ProtectedFilesAnswer},
    session::{SessionCmd, SessionKey},
};

/// The user's answer to an update that changes protected files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceUpdateAnswer {
    /// Write exactly these files from that commit, then update.
    Write,
    /// Leave the checkout as it is.
    Leave,
}

const WRITE: &str = "Write these files and update";
const LEAVE: &str = "Leave the checkout as it is";

/// The question in the shipping session, with where its answer goes. Dropping it unanswered closes its reply: nothing
/// is updated.
#[derive(Debug)]
pub struct Asked {
    pub blocked: Blocked,
    pub reply: oneshot::Sender<SourceUpdateAnswer>,
}

impl Asked {
    /// The question as pi's dialog record. The first option decides nothing, as in every Piton question.
    pub fn dialog(&self, id: &str) -> Value {
        let files: Vec<String> = self.blocked.files.iter().map(|f| format!("- {f}")).collect();
        let title = format!(
            "Shipped. Updating {} to {} ({}) changes protected files:\n{}\n\nThe sandbox can't write them, so Piton \
             writes exactly these files from that commit; the rest of the update, Git hooks included, runs in the \
             sandbox.",
            self.blocked.into,
            self.blocked.upstream,
            self.blocked.target,
            files.join("\n")
        );
        json!({
            "type": "extension_ui_request",
            "id": id,
            "method": "select",
            "title": title,
            "options": [CHOOSE_BELOW, WRITE, LEAVE],
        })
    }

    pub fn abandoned(&self) -> bool {
        self.reply.is_closed()
    }

    /// A client's `extension_ui_response`: sends the answer, or returns the question to show again. A dismissal or an
    /// unknown option leaves the checkout.
    pub fn answer(self, answer: &serde_json::Map<String, Value>) -> Option<Asked> {
        let answer = match answer.get("value").and_then(Value::as_str) {
            Some(CHOOSE_BELOW) => return Some(self),
            Some(WRITE) => SourceUpdateAnswer::Write,
            Some(_) | None => SourceUpdateAnswer::Leave,
        };
        let _ = self.reply.send(answer);
        None
    }
}

/// What the workflow gets back, one line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SourceUpdateResponse {
    SourceUpdate {
        outcome: SourceUpdated,
    },
    /// The branch isn't updated, and why: the merge stands either way.
    SourceNotUpdated {
        reason: String,
    },
    /// The session ended.
    Ended,
}

/// Brings `branch` up to date in `session`'s source checkout. Dropping the future (the workflow stopped waiting)
/// withdraws a question; an update that's running finishes on its own.
pub async fn serve(daemon: Arc<Daemon>, session: SessionKey, branch: String) -> SourceUpdateResponse {
    let not_updated = |reason: String| SourceUpdateResponse::SourceNotUpdated { reason };
    let Some(handle) = daemon.session(session) else {
        return SourceUpdateResponse::Ended;
    };
    let workspace = handle.snapshot().workspace;
    let source = match tokio::task::spawn_blocking(move || crate::project::source_of(&workspace)).await {
        Ok(Ok(source)) => source,
        Ok(Err(refusal)) => return not_updated(refusal.to_string()),
        Err(e) => return not_updated(e.to_string()),
    };
    let mut approval = ProtectedFilesAnswer::Ask;
    loop {
        // Its own task: the update finishes even when the workflow's connection closes.
        let update = {
            let (daemon, source, branch, approval) = (daemon.clone(), source.clone(), branch.clone(), approval.clone());
            tokio::spawn(async move { daemon.update_source_branch(&source, &branch, approval).await })
        };
        let blocked = match update.await {
            Ok(Ok(outcome)) => return SourceUpdateResponse::SourceUpdate { outcome },
            Ok(Err(SourceUpdateError::Failed { message })) => return not_updated(message),
            // Asked again when the remote moved past the commit the user approved.
            Ok(Err(SourceUpdateError::Blocked(blocked))) => *blocked,
            Err(e) => return not_updated(format!("the update failed: {e}")),
        };
        let target = blocked.target.clone();
        let (reply, answer) = oneshot::channel();
        let asked = Asked { blocked, reply };
        if handle.tx.send(SessionCmd::SourceUpdateQuestion { asked }).is_err() {
            return SourceUpdateResponse::Ended;
        }
        // Wakes the session when the asker stops waiting, so it drops the question or closes its dialog at once.
        let _wake = super::socket::WakeOnDrop(handle.tx.clone());
        match answer.await {
            Ok(SourceUpdateAnswer::Write) => approval = ProtectedFilesAnswer::Approve { target },
            Ok(SourceUpdateAnswer::Leave) => {
                return SourceUpdateResponse::SourceUpdate {
                    outcome: SourceUpdated::Left {
                        reason: "the user left it as it is: the update changes protected files".into(),
                    },
                };
            }
            Err(_) => return not_updated("the user didn't answer about its protected files".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::update::{Sha, UpdateTarget};

    fn asked() -> (Asked, oneshot::Receiver<SourceUpdateAnswer>) {
        let (reply, rx) = oneshot::channel();
        let blocked = Blocked {
            into: UpdateTarget::Source {
                checkout: "/p/r".into(),
            },
            upstream: "origin/main".into(),
            target: Sha::try_from("a".repeat(40)).unwrap(),
            files: vec![".piton/config.toml".into()],
        };
        (Asked { blocked, reply }, rx)
    }

    /// Each option answers what it says; the first asks again; a dismissal changes nothing.
    #[test]
    fn options_answer_what_they_say() {
        let value = |v: &str| json!({ "value": v }).as_object().unwrap().clone();
        let dialog = asked().0.dialog("piton:source_update:1");
        let title = dialog["title"].as_str().unwrap();
        assert!(
            title.contains("/p/r") && title.contains("- .piton/config.toml"),
            "{title}"
        );
        let options = dialog["options"].as_array().unwrap();
        for (option, expected) in
            options
                .iter()
                .zip([None, Some(SourceUpdateAnswer::Write), Some(SourceUpdateAnswer::Leave)])
        {
            let (asked, mut rx) = asked();
            let again = asked.answer(&value(option.as_str().unwrap()));
            assert_eq!(again.is_some(), expected.is_none(), "{option}");
            assert_eq!(rx.try_recv().ok(), expected, "{option}");
        }
        let (asked, mut rx) = asked();
        assert!(
            asked
                .answer(&json!({"cancelled": true}).as_object().unwrap().clone())
                .is_none()
        );
        assert_eq!(rx.try_recv().unwrap(), SourceUpdateAnswer::Leave);
    }
}
