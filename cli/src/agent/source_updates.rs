//! After shipping, a session's workflow asks for the branch a pull request merged into to be brought up to date in the
//! project's source checkout (`source_update`). The daemon decides which branches count and how they move
//! (`daemon/source_updates.rs`); an update that changes protected files asks the user in the session. The agent never
//! approves: answers come only from clients.

use std::sync::Arc;

use serde::Serialize;
use tokio::sync::oneshot;

use super::answer::denied;
use crate::{
    daemon::{Daemon, SourceUpdateError, SourceUpdated},
    project::update::{Blocked, SourceAnswer},
    session::{
        SessionCmd, SessionKey,
        question::{
            Asker, Choice, Choosable, Class, Detail, Field, Input, Note, Offer, Picked, Question, Subject,
            answer::{Checked, Kind, Unfit},
        },
    },
};

/// The user's answer to an update that changes protected files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceUpdateAnswer {
    /// Write exactly these files from that commit, then update.
    Write,
    /// Leave the checkout as it is; the run goes on.
    Leave,
    /// Denied, with why when the user said: the checkout stays as it is.
    Denied(Option<String>),
}

/// The choice of what happens to the checkout, and its options.
const CHECKOUT: &str = "checkout";
const WRITE: &str = "write";
const LEAVE: &str = "leave";

/// The question in the shipping session, with where its answer goes. Dropping it unanswered closes its reply: nothing
/// is updated.
#[derive(Debug)]
pub struct Asked {
    pub blocked: Blocked,
    pub reply: oneshot::Sender<SourceUpdateAnswer>,
}

impl Asked {
    pub fn question(&self) -> Question {
        let mut write = Choosable::new(WRITE, "Write these files and update it");
        write.reveals.notes = vec![Note::plain(
            "The sandbox can't write them, so Piton writes exactly these files from that commit; the rest of the \
             update, Git hooks included, runs in the sandbox.",
        )];
        Question {
            class: Class::Approval,
            title: "Update the project's checkout?".into(),
            asker: Asker::Agent { reason: None },
            subject: Some(Subject::Text {
                text: format!(
                    "Shipped. Updating {} to {} ({}) changes protected files.",
                    self.blocked.into, self.blocked.upstream, self.blocked.target
                ),
            }),
            notes: Vec::new(),
            details: vec![Detail::approved("Protected files", self.blocked.files.clone())],
            link: None,
            fields: vec![Field {
                id: CHECKOUT.into(),
                label: "The project's checkout".into(),
                input: Input::Choice(Choice {
                    options: vec![write, Choosable::new(LEAVE, "Leave it as it is")],
                    chosen: Some(Picked::Option(WRITE.into())),
                    own: false,
                }),
            }],
            answers: vec![
                Offer::Once { loses_work: false }.labeled("Continue"),
                Offer::Deny { reason: true }.labeled("Deny"),
            ],
        }
    }

    pub fn abandoned(&self) -> bool {
        self.reply.is_closed()
    }

    pub fn answer(self, answer: SourceUpdateAnswer) {
        let _ = self.reply.send(answer);
    }
}

/// A client's answer, in this question's terms.
pub fn read_answer(answer: &Checked) -> Result<SourceUpdateAnswer, Unfit> {
    match answer.answer {
        Kind::Once => match answer.option(CHECKOUT)? {
            WRITE => Ok(SourceUpdateAnswer::Write),
            LEAVE => Ok(SourceUpdateAnswer::Leave),
            _ => Err(Unfit::NotAValue(CHECKOUT.into())),
        },
        Kind::Deny => Ok(SourceUpdateAnswer::Denied(answer.reason.clone())),
        other @ (Kind::UntilSettled
        | Kind::Session
        | Kind::Always
        | Kind::Yes
        | Kind::No
        | Kind::Send
        | Kind::Dismiss) => Err(Unfit::NotOffered(other)),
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
    let left = |why: Option<&str>| SourceUpdateResponse::SourceUpdate {
        outcome: SourceUpdated::Left {
            reason: denied("the user left it as it is: the update changes protected files", why),
        },
    };
    let Some(handle) = daemon.session(session) else {
        return SourceUpdateResponse::Ended;
    };
    let workspace = handle.snapshot().workspace;
    let source = match tokio::task::spawn_blocking(move || crate::project::source_of(&workspace)).await {
        Ok(Ok(source)) => source,
        Ok(Err(refusal)) => return not_updated(refusal.to_string()),
        Err(e) => return not_updated(e.to_string()),
    };
    let mut approval = SourceAnswer::Ask;
    loop {
        // Its own task: the update finishes even when the workflow's connection closes.
        let update = {
            let (daemon, source, branch, approval) = (daemon.clone(), source.clone(), branch.clone(), approval.clone());
            tokio::spawn(async move { daemon.update_source_branch(&source, &branch, approval).await })
        };
        let blocked = match update.await {
            Ok(Ok(outcome)) => return SourceUpdateResponse::SourceUpdate { outcome },
            Ok(Err(SourceUpdateError::Failed { message })) => return not_updated(message),
            // Asked again when the remote moved past the commit the user approved, or it changes other files now.
            Ok(Err(SourceUpdateError::Blocked(blocked))) => *blocked,
            Err(e) => return not_updated(format!("the update failed: {e}")),
        };
        let (target, files) = (blocked.target.clone(), blocked.files.clone());
        let (reply, answer) = oneshot::channel();
        let asked = Asked { blocked, reply };
        if handle.tx.send(SessionCmd::SourceUpdateQuestion { asked }).is_err() {
            return SourceUpdateResponse::Ended;
        }
        // Wakes the session when the asker stops waiting, so it drops the question or closes its dialog at once.
        let _wake = super::socket::WakeOnDrop(handle.tx.clone());
        match answer.await {
            Ok(SourceUpdateAnswer::Write) => approval = SourceAnswer::Approve { target, files },
            Ok(SourceUpdateAnswer::Leave) => return left(None),
            Ok(SourceUpdateAnswer::Denied(reason)) => return left(reason.as_deref()),
            Err(_) => return not_updated("the user didn't answer about its protected files".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        project::update::{Sha, UpdateTarget},
        session::question::rpc,
    };

    fn asked(files: Vec<String>) -> Asked {
        let blocked = Blocked {
            into: UpdateTarget::Source {
                checkout: "/p/r".into(),
            },
            upstream: "origin/main".into(),
            target: Sha::try_from("a".repeat(40)).unwrap(),
            files,
        };
        Asked {
            blocked,
            reply: oneshot::channel().0,
        }
    }

    /// Each answer is what it says: leaving is an answer of its own, apart from a denial.
    #[test]
    fn answers_say_what_happens_to_the_checkout() {
        let question = asked(vec![".piton/config.toml".into()]).question();
        let once = |option: &str| json!({"answer": "once", "fields": {CHECKOUT: {"option": option}}});
        for (answer, expected) in [
            (once(WRITE), SourceUpdateAnswer::Write),
            (once(LEAVE), SourceUpdateAnswer::Leave),
            (json!({"answer": "deny"}), SourceUpdateAnswer::Denied(None)),
            (
                json!({"answer": "deny", "reason": "later"}),
                SourceUpdateAnswer::Denied(Some("later".into())),
            ),
        ] {
            let checked = question.check(serde_json::from_value::<_>(answer).unwrap()).unwrap();
            assert_eq!(read_answer(&checked).unwrap(), expected);
        }
        assert_eq!(rpc::every_option(&question), [Kind::Once, Kind::Deny], "in pi.nvim too");
    }

    /// What a yes writes is listed whole in pi.nvim, however long, with where and from which commit.
    #[test]
    fn every_file_is_shown() {
        let files: Vec<String> = (0..14).map(|n| format!(".piton/file-{n}.toml")).collect();
        let question = asked(files.clone()).question();
        let dialog: Value = rpc::Steps::new(&question).dialog(&question, "d");
        let text = dialog["title"].as_str().unwrap();
        assert!(text.contains("/p/r") && text.contains(&"a".repeat(40)), "{text}");
        for file in &files {
            assert!(text.lines().any(|line| line == format!("- {file}")), "{file} in {text}");
        }
    }
}
