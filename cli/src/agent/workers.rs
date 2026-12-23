//! Worker operations a session's agent asks for (`list_workers`, `delete_worker`): the daemon decides a delete from
//! `[sessions.permissions] delete_worker`, asks the user when it says `"ask"`, then runs the shared operation
//! (`daemon/workers.rs`). The agent never approves: answers come only from clients. An agent gets a new worker only by
//! starting a session (`session_starts.rs`).
//!
//! A session works only on its own project: its source checkout and that source's workers. Only the wait for the
//! user's first answer is tied to the agent's connection; once approved, the delete (and the follow-up questions it
//! needs: leftovers, a protected-files update) runs as its own task to the end, so a session that deletes the worker it
//! runs in, which stops its own pi, still gets the worker deleted.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{
    answer::{Offer, Once},
    block::{CHOOSE_BELOW, PersistScope},
};
use crate::{
    config::{PermissionMode, SessionPermission},
    daemon::{Daemon, Deleted, WorkerEntry},
    project::{
        WorkerInfo, WorkerRefusal,
        update::{Blocked, DeleteUpdate, UpdateTarget},
    },
    session::{SessionCmd, SessionKey},
};

/// What a session's agent asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerRequest {
    List,
    Delete { path: PathBuf },
}

/// For the rest of this session; nothing saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForSession;

impl Offer for ForSession {
    const OFFERED: bool = true;
}

/// The user's answer to a delete: once (one delete the daemon bounds), for this session, always (saves `delete_worker =
/// "allow"` in the chosen file's `[sessions.permissions]`), or deny.
pub type WorkerAnswer = super::answer::Answer<Once<()>, ForSession, PersistScope, ()>;

/// Approve or not: a follow-up that has no broader answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    Approved,
    Denied,
}

/// The answer to a source update that changes protected files after a delete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteUpdateAnswer {
    Approve,
    /// Delete, and leave the source as it is.
    Skip,
    Deny,
}

/// A question the session asks for a worker operation, with where its answer goes. Dropping it unanswered closes its
/// reply: the operation doesn't happen.
#[derive(Debug)]
pub enum Asked {
    /// May the agent delete this worker?
    Delete {
        lines: Vec<String>,
        reply: oneshot::Sender<WorkerAnswer>,
    },
    /// Deleting fast-forwards the worker's base branch checked out in the source, which changes protected files.
    DeleteUpdate {
        blocked: Blocked,
        reply: oneshot::Sender<DeleteUpdateAnswer>,
    },
    /// The worker has uncommitted changes or unpushed commits.
    Leftovers {
        path: PathBuf,
        lines: Vec<String>,
        reply: oneshot::Sender<Approval>,
    },
    /// The worker is a parent's: its children's workers (`children`, one line each) are deleted with it.
    Children {
        path: PathBuf,
        children: Vec<String>,
        reply: oneshot::Sender<Approval>,
    },
}

/// An option of a worker question's dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    /// [`CHOOSE_BELOW`]: no answer yet; the question is shown again.
    AskAgain,
    Delete(WorkerAnswerChoice),
    Approval(Approval),
    DeleteUpdate(DeleteUpdateAnswer),
}

/// [`WorkerAnswer`] without its payloads, as an option names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkerAnswerChoice {
    Once,
    Session,
    Always(PersistScope),
    Deny,
}

impl Asked {
    /// The options, in order, with what each answers. The first decides nothing, as in every Piton question.
    fn options(&self) -> Vec<(String, Choice)> {
        let ask_again = (CHOOSE_BELOW.to_string(), Choice::AskAgain);
        match self {
            Asked::Delete { .. } => vec![
                ask_again,
                ("Allow once".into(), Choice::Delete(WorkerAnswerChoice::Once)),
                (
                    "Allow for this session".into(),
                    Choice::Delete(WorkerAnswerChoice::Session),
                ),
                (
                    format!("Always allow {}", PersistScope::Project.label()),
                    Choice::Delete(WorkerAnswerChoice::Always(PersistScope::Project)),
                ),
                (
                    format!("Always allow {}", PersistScope::Global.label()),
                    Choice::Delete(WorkerAnswerChoice::Always(PersistScope::Global)),
                ),
                ("Deny".into(), Choice::Delete(WorkerAnswerChoice::Deny)),
            ],
            Asked::DeleteUpdate { .. } => vec![
                ask_again,
                (
                    "Write these files and update the source".into(),
                    Choice::DeleteUpdate(DeleteUpdateAnswer::Approve),
                ),
                (
                    "Delete, and leave the source as it is".into(),
                    Choice::DeleteUpdate(DeleteUpdateAnswer::Skip),
                ),
                (
                    "Don't delete the worker".into(),
                    Choice::DeleteUpdate(DeleteUpdateAnswer::Deny),
                ),
            ],
            Asked::Leftovers { .. } => vec![
                ask_again,
                (
                    "Delete anyway (this work is lost)".into(),
                    Choice::Approval(Approval::Approved),
                ),
                ("Keep the worker".into(), Choice::Approval(Approval::Denied)),
            ],
            Asked::Children { .. } => vec![
                ask_again,
                ("Delete them all".into(), Choice::Approval(Approval::Approved)),
                ("Keep the workers".into(), Choice::Approval(Approval::Denied)),
            ],
        }
    }

    fn title(&self) -> String {
        match self {
            Asked::Delete { lines, .. } => {
                format!("The agent asks to delete a worker.\n\n{}", lines.join("\n"))
            }
            Asked::DeleteUpdate { blocked, .. } => {
                let files = blocked
                    .files
                    .iter()
                    .map(|f| format!("- {f}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let what = match &blocked.into {
                    UpdateTarget::NewWorker { source, worker } => format!(
                        "The new worker {} gets {} ({}), whose protected files differ from {}:",
                        worker.display(),
                        blocked.upstream,
                        blocked.target,
                        source.display()
                    ),
                    UpdateTarget::Source { checkout } => format!(
                        "Updating {} to {} ({}) changes protected files:",
                        checkout.display(),
                        blocked.upstream,
                        blocked.target
                    ),
                };
                format!(
                    "{what}\n{files}\n\nThe sandbox can't write them, so Piton writes exactly these files from that \
                     commit; the rest of the update, Git hooks included, runs in the sandbox."
                )
            }
            Asked::Leftovers { path, lines, .. } => {
                format!("{} has work that isn't pushed:\n{}", path.display(), lines.join("\n"))
            }
            Asked::Children { path, children, .. } => format!(
                "{} is a parent's worker. Its children's workers are deleted with it, their sessions stopped and \
                 archived, and their uncommitted or unpushed work lost:\n{}",
                path.display(),
                children.join("\n")
            ),
        }
    }

    /// The question as pi's dialog record.
    pub fn dialog(&self, id: &str) -> Value {
        let options: Vec<String> = self.options().into_iter().map(|(label, _)| label).collect();
        json!({
            "type": "extension_ui_request",
            "id": id,
            "method": "select",
            "title": self.title(),
            "options": options,
        })
    }

    /// Whether the asker stopped waiting.
    pub fn abandoned(&self) -> bool {
        match self {
            Asked::Delete { reply, .. } => reply.is_closed(),
            Asked::Leftovers { reply, .. } | Asked::Children { reply, .. } => reply.is_closed(),
            Asked::DeleteUpdate { reply, .. } => reply.is_closed(),
        }
    }

    /// Whether an earlier "for this session" answers it: the question about a delete, never its follow-ups.
    pub fn covered_by_session(&self) -> bool {
        match self {
            Asked::Delete { .. } => true,
            Asked::DeleteUpdate { .. } | Asked::Leftovers { .. } | Asked::Children { .. } => false,
        }
    }

    /// Answers "for this session" without asking: the user already did, earlier in this session.
    pub fn approve_for_session(self) {
        match self {
            Asked::Delete { reply, .. } => {
                let _ = reply.send(WorkerAnswer::Session(ForSession));
            }
            Asked::DeleteUpdate { .. } | Asked::Leftovers { .. } | Asked::Children { .. } => {}
        }
    }

    /// A client's `extension_ui_response`: sends the answer, or returns the question to show again. A dismissal or an
    /// unknown option answers no.
    pub fn answer(self, answer: &serde_json::Map<String, Value>) -> Answered {
        let value = answer.get("value").and_then(Value::as_str);
        let choice = value.and_then(|v| self.options().into_iter().find(|(label, _)| label == v).map(|(_, c)| c));
        match (self, choice) {
            (asked, Some(Choice::AskAgain)) => Answered::AskAgain(asked),
            (Asked::Delete { reply, .. }, Some(Choice::Delete(choice))) => {
                let (answer, for_session) = match choice {
                    WorkerAnswerChoice::Once => (WorkerAnswer::Narrowest(Once(())), false),
                    WorkerAnswerChoice::Session => (WorkerAnswer::Session(ForSession), true),
                    WorkerAnswerChoice::Always(scope) => (WorkerAnswer::Always(scope), false),
                    WorkerAnswerChoice::Deny => (WorkerAnswer::Deny(()), false),
                };
                let _ = reply.send(answer);
                Answered::Done { for_session }
            }
            (Asked::Leftovers { reply, .. } | Asked::Children { reply, .. }, Some(Choice::Approval(a))) => {
                let _ = reply.send(a);
                Answered::Done { for_session: false }
            }
            (Asked::DeleteUpdate { reply, .. }, Some(Choice::DeleteUpdate(a))) => {
                let _ = reply.send(a);
                Answered::Done { for_session: false }
            }
            (Asked::Delete { reply, .. }, _) => {
                let _ = reply.send(WorkerAnswer::Deny(()));
                Answered::Done { for_session: false }
            }
            (Asked::Leftovers { reply, .. } | Asked::Children { reply, .. }, _) => {
                let _ = reply.send(Approval::Denied);
                Answered::Done { for_session: false }
            }
            (Asked::DeleteUpdate { reply, .. }, _) => {
                let _ = reply.send(DeleteUpdateAnswer::Deny);
                Answered::Done { for_session: false }
            }
        }
    }
}

/// What a client's answer did.
#[derive(Debug)]
pub enum Answered {
    /// No answer yet: show the question again.
    AskAgain(Asked),
    /// Answered; `for_session`: the user allowed deletes for the rest of the session.
    Done { for_session: bool },
}

/// What the agent gets back, one line.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerResponse {
    Workers {
        workers: Vec<WorkerEntry>,
    },
    WorkerDeleted {
        stopped: usize,
        warning: Option<String>,
    },
    /// The operation was refused for a reason the agent can tell the user (`WorkerRefusal`).
    WorkerRefused {
        refusal: WorkerRefusal,
    },
    /// Not done: the user denied it or didn't answer, or a setting turns it off.
    NotDone {
        reason: String,
    },
    /// The session ended.
    Ended,
}

fn not_done(reason: impl Into<String>) -> WorkerResponse {
    WorkerResponse::NotDone { reason: reason.into() }
}

/// Answers `request` from `session`. Dropping the future before the user's first answer (the agent stopped waiting)
/// withdraws the question; after it, the operation runs to the end on its own.
pub async fn serve(daemon: std::sync::Arc<Daemon>, session: SessionKey, request: WorkerRequest) -> WorkerResponse {
    let Some(handle) = daemon.session(session) else {
        return WorkerResponse::Ended;
    };
    let workspace = handle.snapshot().workspace;
    let source = match tokio::task::spawn_blocking({
        let workspace = workspace.clone();
        move || crate::project::source_of(&workspace)
    })
    .await
    {
        Ok(Ok(source)) => source,
        Ok(Err(refusal)) => return WorkerResponse::WorkerRefused { refusal },
        Err(e) => return not_done(e.to_string()),
    };
    match request {
        WorkerRequest::List => match daemon.list_workers(source).await {
            Ok(workers) => WorkerResponse::Workers { workers },
            Err(refusal) => WorkerResponse::WorkerRefused { refusal },
        },
        WorkerRequest::Delete { path } => {
            let worker = match tokio::task::spawn_blocking({
                let daemon = daemon.clone();
                move || daemon.worker_info(&path)
            })
            .await
            {
                Ok(Ok(worker)) => worker,
                Ok(Err(refusal)) => return WorkerResponse::WorkerRefused { refusal },
                Err(e) => return not_done(e.to_string()),
            };
            if worker.source != source {
                return WorkerResponse::WorkerRefused {
                    refusal: WorkerRefusal::OutsideProject {
                        path: worker.path,
                        project: source,
                    },
                };
            }
            let lines = delete_lines(&daemon, &worker, &workspace);
            if let Some(response) = approve(&daemon, session, &source, lines).await {
                return response;
            }
            detached(delete(daemon.clone(), session, source, worker.path)).await
        }
    }
}

/// What the delete question shows: the worker, its live sessions (they stop), and whether the asking session ends.
fn delete_lines(daemon: &Daemon, worker: &WorkerInfo, workspace: &Path) -> Vec<String> {
    let mut lines = vec![format!("Worker: {} ({})", worker.path.display(), worker.label)];
    let sessions = daemon.sessions_in(&worker.path);
    if !sessions.is_empty() {
        lines.push(format!("Its {} live session(s) stop.", sessions.len()));
    }
    if workspace.starts_with(&worker.path) {
        lines.push("This session runs in it and ends when it's deleted.".into());
    }
    lines
}

/// Runs `work` as its own task, so it finishes even when the agent's connection closes; waits for its answer.
async fn detached(work: impl std::future::Future<Output = WorkerResponse> + Send + 'static) -> WorkerResponse {
    tokio::spawn(work)
        .await
        .unwrap_or_else(|e| not_done(format!("the operation failed: {e}")))
}

/// Decides a delete from `[sessions.permissions]`, asking the user on `"ask"`: `None` when it may run, otherwise the
/// answer.
async fn approve(
    daemon: &std::sync::Arc<Daemon>,
    session: SessionKey,
    source: &Path,
    lines: Vec<String>,
) -> Option<WorkerResponse> {
    let permission = SessionPermission::DeleteWorker;
    let mode = match tokio::task::spawn_blocking({
        let (daemon, source) = (daemon.clone(), source.to_path_buf());
        move || daemon.session_permission(&source, permission)
    })
    .await
    {
        Ok(Ok(mode)) => mode,
        Ok(Err(message)) => {
            return Some(WorkerResponse::WorkerRefused {
                refusal: WorkerRefusal::InvalidConfiguration { message },
            });
        }
        Err(e) => return Some(not_done(e.to_string())),
    };
    match mode {
        PermissionMode::Allow => return None,
        PermissionMode::Deny => {
            return Some(not_done(format!(
                "off: `{} = \"deny\"` in [sessions.permissions]; don't ask again",
                permission.key()
            )));
        }
        PermissionMode::Ask => {}
    }
    let (reply, answer) = oneshot::channel();
    let answer = match ask(daemon, session, Asked::Delete { lines, reply }, answer).await {
        Ok(answer) => answer,
        Err(response) => return Some(response),
    };
    match answer {
        WorkerAnswer::Narrowest(Once(())) | WorkerAnswer::Session(ForSession) => None,
        WorkerAnswer::Always(scope) => {
            scope.allow_logged(daemon, session, source, permission);
            None
        }
        WorkerAnswer::Deny(()) => Some(not_done(
            "the user denied it; don't delete this worker again unless they ask",
        )),
    }
}

/// Asks the session's user: the answer, or what the agent hears when there's none.
async fn ask<T>(
    daemon: &Daemon,
    session: SessionKey,
    asked: Asked,
    answer: oneshot::Receiver<T>,
) -> Result<T, WorkerResponse> {
    let Some(handle) = daemon.session(session) else {
        return Err(WorkerResponse::Ended);
    };
    // Waits its turn in the session's questions.
    if handle.tx.send(SessionCmd::WorkerQuestion { asked }).is_err() {
        return Err(WorkerResponse::Ended);
    }
    // Wakes the session when the asker stops waiting, so it drops the question or closes its dialog at once.
    let _wake = super::socket::WakeOnDrop(handle.tx.clone());
    answer
        .await
        .map_err(|_| not_done("the user didn't answer (dismissed, timed out, or the run ended)"))
}

/// Deletes the worker, asking about a parent's children's workers, leftovers ("Delete anyway", once), and a
/// protected-files update.
async fn delete(daemon: std::sync::Arc<Daemon>, session: SessionKey, source: PathBuf, path: PathBuf) -> WorkerResponse {
    let mut force = false;
    let mut with_children = false;
    let mut update = DeleteUpdate::Ask;
    loop {
        match daemon
            .delete_worker(
                path.clone(),
                crate::daemon::DeleteConsent::Leftovers { force, with_children },
                update.clone(),
            )
            .await
        {
            Ok(Deleted { stopped, warning }) => {
                crate::log!(
                    "session {session}: deleted worker {} (in {})",
                    path.display(),
                    source.display()
                );
                return WorkerResponse::WorkerDeleted { stopped, warning };
            }
            Err(WorkerRefusal::HasChildren { path: at, children }) if !with_children => {
                let (reply, answer) = oneshot::channel();
                match ask(
                    &daemon,
                    session,
                    Asked::Children {
                        path: at,
                        children,
                        reply,
                    },
                    answer,
                )
                .await
                {
                    Ok(Approval::Approved) => with_children = true,
                    Ok(Approval::Denied) => return not_done("the user kept the workers"),
                    Err(response) => return response,
                }
            }
            Err(WorkerRefusal::Leftovers { path: at, lines }) if !force => {
                let (reply, answer) = oneshot::channel();
                match ask(&daemon, session, Asked::Leftovers { path: at, lines, reply }, answer).await {
                    Ok(Approval::Approved) => force = true,
                    Ok(Approval::Denied) => return not_done("the user kept the worker"),
                    Err(response) => return response,
                }
            }
            Err(WorkerRefusal::ProtectedFilesUpdate(blocked)) if matches!(update, DeleteUpdate::Ask) => {
                let target = blocked.target.clone();
                let (reply, answer) = oneshot::channel();
                match ask(&daemon, session, Asked::DeleteUpdate { blocked, reply }, answer).await {
                    Ok(DeleteUpdateAnswer::Approve) => update = DeleteUpdate::Approve { target },
                    Ok(DeleteUpdateAnswer::Skip) => update = DeleteUpdate::Skip,
                    Ok(DeleteUpdateAnswer::Deny) => return not_done("the user kept the worker"),
                    Err(response) => return response,
                }
            }
            Err(refusal) => return WorkerResponse::WorkerRefused { refusal },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answered(value: &str) -> serde_json::Map<String, Value> {
        json!({ "value": value }).as_object().unwrap().clone()
    }

    fn delete_question() -> (Asked, oneshot::Receiver<WorkerAnswer>) {
        let (reply, rx) = oneshot::channel();
        (
            Asked::Delete {
                lines: vec!["Worker: /p/r.workers/x".into()],
                reply,
            },
            rx,
        )
    }

    /// Each option answers what it says; the first asks again; a dismissal denies.
    #[test]
    fn options_answer_what_they_say() {
        let cases = [
            ("Allow once", WorkerAnswer::Narrowest(Once(()))),
            ("Allow for this session", WorkerAnswer::Session(ForSession)),
            (
                "Always allow in this project",
                WorkerAnswer::Always(PersistScope::Project),
            ),
            ("Always allow everywhere", WorkerAnswer::Always(PersistScope::Global)),
            ("Deny", WorkerAnswer::Deny(())),
        ];
        for (label, expected) in cases {
            let (asked, mut rx) = delete_question();
            let for_session = match asked.answer(&answered(label)) {
                Answered::Done { for_session } => for_session,
                Answered::AskAgain(_) => panic!("{label} asked again"),
            };
            assert_eq!(for_session, matches!(expected, WorkerAnswer::Session(_)), "{label}");
            assert_eq!(rx.try_recv().unwrap(), expected, "{label}");
        }
        let (asked, _rx) = delete_question();
        assert!(matches!(asked.answer(&answered(CHOOSE_BELOW)), Answered::AskAgain(_)));
        let (asked, mut rx) = delete_question();
        asked.answer(&json!({"cancelled": true}).as_object().unwrap().clone());
        assert_eq!(rx.try_recv().unwrap(), WorkerAnswer::Deny(()));
    }

    #[test]
    fn the_answer_type_offers_every_shared_answer() {
        use super::super::answer::{Narrowest, Offered};
        assert_eq!(
            WorkerAnswer::OFFERED,
            Offered {
                narrowest: Narrowest::Once,
                session: true,
                always: true
            }
        );
    }

    /// Leftovers offer "Delete anyway" or keep; a delete's update offers skipping it.
    #[test]
    fn follow_ups_offer_their_own_answers() {
        let (reply, mut rx) = oneshot::channel();
        let asked = Asked::Leftovers {
            path: "/p/r.workers/x".into(),
            lines: vec!["Unpushed commits:".into()],
            reply,
        };
        let dialog = asked.dialog("piton:worker:1");
        assert_eq!(dialog["method"], "select");
        assert!(dialog["title"].as_str().unwrap().contains("Unpushed commits:"));
        asked.answer(&answered("Delete anyway (this work is lost)"));
        assert_eq!(rx.try_recv().unwrap(), Approval::Approved);

        let blocked = Blocked {
            into: UpdateTarget::Source {
                checkout: "/p/r".into(),
            },
            upstream: "origin/main".into(),
            target: crate::project::update::Sha::try_from("a".repeat(40)).unwrap(),
            files: vec![".piton/config.toml".into()],
        };
        let (reply, mut rx) = oneshot::channel();
        let asked = Asked::DeleteUpdate { blocked, reply };
        assert!(
            asked.dialog("i")["title"]
                .as_str()
                .unwrap()
                .contains("- .piton/config.toml")
        );
        asked.answer(&answered("Delete, and leave the source as it is"));
        assert_eq!(rx.try_recv().unwrap(), DeleteUpdateAnswer::Skip);
    }

    /// "Always" saves `"allow"` in the chosen file's `[sessions.permissions]`.
    #[test]
    fn always_saves_allow() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let source = root.join("repo");
        std::fs::create_dir_all(source.join(".piton")).unwrap();
        let paths = crate::config::Paths {
            home: root.clone(),
            global: root.join(".config/piton"),
        };
        let file = PersistScope::Project
            .allow(&paths, &source, SessionPermission::DeleteWorker)
            .unwrap();
        assert_eq!(file, source.join(".piton/config.local.toml"));
        let text = std::fs::read_to_string(&file).unwrap();
        let parsed: toml::Value = toml::from_str(&text).unwrap();
        assert_eq!(
            parsed["sessions"]["permissions"]["delete_worker"].as_str(),
            Some("allow")
        );
    }
}
