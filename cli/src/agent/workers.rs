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
use tokio::sync::oneshot;

use super::{
    answer::{Offer, Once, denied},
    block::{PersistScope, ScopeFiles, scope_of},
};
use crate::{
    config::{PermissionMode, SessionPermission},
    daemon::{Daemon, Deleted, WorkerEntry},
    project::{
        WorkerInfo, WorkerRefusal,
        update::{Blocked, DeleteUpdate, UpdateTarget},
    },
    session::{
        SessionCmd, SessionKey,
        question::{
            self, Asker, Choosable, Class, Detail, Field, Input, Note, Offered, Picked, Question, Subject,
            answer::{Checked, Kind, Unfit},
        },
    },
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
/// "allow"` in the chosen file's `[sessions.permissions]`), or deny, with why.
pub type WorkerAnswer = super::answer::Answer<Once<()>, ForSession, PersistScope, Option<String>>;

/// Approve or not: a follow-up that has no broader answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approval {
    Approved,
    /// With why, when the user said.
    Denied(Option<String>),
}

/// The answer to a source update that changes protected files after a delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteUpdateAnswer {
    Approve,
    /// Delete, and leave the source as it is.
    Skip,
    Deny(Option<String>),
}

/// The choice of what the source's update does, and its options.
const SOURCE: &str = "source";
const UPDATE: &str = "update";
const LEAVE: &str = "leave";

/// A question the session asks for a worker operation, with where its answer goes. Dropping it unanswered closes its
/// reply: the operation doesn't happen.
#[derive(Debug)]
pub enum Asked {
    /// May the agent delete this worker?
    Delete {
        /// The worker's folder, with its label.
        worker: String,
        /// What else ends with it.
        lines: Vec<String>,
        /// Where "always" saves.
        files: ScopeFiles,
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

impl Asked {
    pub fn question(&self) -> Question {
        let deny = |label: &str| question::Offer::Deny { reason: true }.labeled(label);
        let once = |label: &str, loses_work: bool| question::Offer::Once { loses_work }.labeled(label);
        let ask = |title: &str, subject: String, answers: Vec<Offered>| Question {
            class: Class::Approval,
            title: title.into(),
            asker: Asker::Agent { reason: None },
            subject: Some(Subject::Text { text: subject }),
            notes: Vec::new(),
            details: Vec::new(),
            link: None,
            fields: Vec::new(),
            answers,
        };
        match self {
            Asked::Delete {
                worker, lines, files, ..
            } => Question {
                notes: lines.iter().map(Note::plain).collect(),
                ..ask(
                    "Delete this worker?",
                    worker.clone(),
                    vec![
                        once("Allow once", false),
                        question::Offer::Session.labeled("Allow for this session"),
                        question::Offer::Always {
                            fields: vec![files.permission_field(SessionPermission::DeleteWorker)],
                        }
                        .labeled("Always allow"),
                        deny("Deny"),
                    ],
                )
            },
            Asked::DeleteUpdate { blocked, .. } => {
                let what = match &blocked.into {
                    UpdateTarget::NewWorker { source, worker } => format!(
                        "The new worker {} gets {} ({}), whose protected files differ from {}.",
                        worker.display(),
                        blocked.upstream,
                        blocked.target,
                        source.display()
                    ),
                    UpdateTarget::Source { checkout } => format!(
                        "Updating {} to {} ({}) changes protected files.",
                        checkout.display(),
                        blocked.upstream,
                        blocked.target
                    ),
                };
                let mut update = Choosable::new(UPDATE, "Write these files and update it");
                update.reveals.notes = vec![Note::plain(
                    "The sandbox can't write them, so Piton writes exactly these files from that commit; the rest of \
                     the update, Git hooks included, runs in the sandbox.",
                )];
                Question {
                    details: vec![Detail::approved("Protected files", blocked.files.clone())],
                    fields: vec![Field {
                        id: SOURCE.into(),
                        label: "The project's checkout".into(),
                        input: Input::Choice(question::Choice {
                            options: vec![update, Choosable::new(LEAVE, "Leave it as it is")],
                            chosen: Some(Picked::Option(UPDATE.into())),
                            own: false,
                        }),
                    }],
                    ..ask(
                        "Update the project's checkout as the worker is deleted?",
                        what,
                        vec![once("Delete the worker", false), deny("Keep the worker")],
                    )
                }
            }
            Asked::Leftovers { path, lines, .. } => Question {
                notes: vec![Note::loss("It has work that isn't pushed.")],
                details: vec![Detail::approved("What would be lost", lines.clone())],
                ..ask(
                    "Delete this worker and lose its work?",
                    path.display().to_string(),
                    vec![once("Delete anyway", true), deny("Keep the worker")],
                )
            },
            Asked::Children { path, children, .. } => Question {
                notes: vec![Note::loss(
                    "It's a parent's worker. Its children's workers are deleted with it, their sessions stopped and \
                     archived, and their uncommitted or unpushed work lost.",
                )],
                details: vec![Detail::approved("Its children's workers", children.clone())],
                ..ask(
                    "Delete this worker and its children's?",
                    path.display().to_string(),
                    vec![once("Delete them all", true), deny("Keep the workers")],
                )
            },
        }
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

    /// The user's answer goes to the asker. One that doesn't fit gives the question back.
    pub fn answer(self, answer: &Checked) -> Result<Answered, Box<(Asked, Unfit)>> {
        match self {
            Asked::Delete {
                worker,
                lines,
                files,
                reply,
            } => match read_answer(answer) {
                Ok(answer) => {
                    let done = match &answer {
                        WorkerAnswer::Session(ForSession) => Answered::ForSession,
                        WorkerAnswer::Narrowest(_) | WorkerAnswer::Always(_) | WorkerAnswer::Deny(_) => Answered::Done,
                    };
                    let _ = reply.send(answer);
                    Ok(done)
                }
                Err(unfit) => {
                    let asked = Asked::Delete {
                        worker,
                        lines,
                        files,
                        reply,
                    };
                    Err(Box::new((asked, unfit)))
                }
            },
            Asked::DeleteUpdate { blocked, reply } => match read_update_answer(answer) {
                Ok(answer) => {
                    let _ = reply.send(answer);
                    Ok(Answered::Done)
                }
                Err(unfit) => Err(Box::new((Asked::DeleteUpdate { blocked, reply }, unfit))),
            },
            Asked::Leftovers { path, lines, reply } => match read_approval(answer) {
                Ok(answer) => {
                    let _ = reply.send(answer);
                    Ok(Answered::Done)
                }
                Err(unfit) => Err(Box::new((Asked::Leftovers { path, lines, reply }, unfit))),
            },
            Asked::Children { path, children, reply } => match read_approval(answer) {
                Ok(answer) => {
                    let _ = reply.send(answer);
                    Ok(Answered::Done)
                }
                Err(unfit) => Err(Box::new((Asked::Children { path, children, reply }, unfit))),
            },
        }
    }
}

fn read_answer(answer: &Checked) -> Result<WorkerAnswer, Unfit> {
    Ok(match answer.answer {
        Kind::Once => WorkerAnswer::Narrowest(Once(())),
        Kind::Session => WorkerAnswer::Session(ForSession),
        Kind::Always => WorkerAnswer::Always(scope_of(answer)?),
        Kind::Deny => WorkerAnswer::Deny(answer.reason.clone()),
        other @ (Kind::UntilSettled | Kind::Yes | Kind::No | Kind::Send | Kind::Dismiss) => {
            return Err(Unfit::NotOffered(other));
        }
    })
}

fn read_approval(answer: &Checked) -> Result<Approval, Unfit> {
    Ok(match answer.answer {
        Kind::Once => Approval::Approved,
        Kind::Deny => Approval::Denied(answer.reason.clone()),
        other @ (Kind::UntilSettled
        | Kind::Session
        | Kind::Always
        | Kind::Yes
        | Kind::No
        | Kind::Send
        | Kind::Dismiss) => return Err(Unfit::NotOffered(other)),
    })
}

fn read_update_answer(answer: &Checked) -> Result<DeleteUpdateAnswer, Unfit> {
    match read_approval(answer)? {
        Approval::Approved => match answer.option(SOURCE)? {
            UPDATE => Ok(DeleteUpdateAnswer::Approve),
            LEAVE => Ok(DeleteUpdateAnswer::Skip),
            _ => Err(Unfit::NotAValue(SOURCE.into())),
        },
        Approval::Denied(reason) => Ok(DeleteUpdateAnswer::Deny(reason)),
    }
}

/// What the user's answer did for the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answered {
    Done,
    /// The user allowed deletes for the rest of the session.
    ForSession,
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
            let named = format!("{} ({})", worker.path.display(), worker.label);
            if let Some(response) = approve(&daemon, session, &source, named, lines).await {
                return response;
            }
            detached(delete(daemon.clone(), session, source, worker.path)).await
        }
    }
}

/// What ends with the worker: its live sessions (they stop), and the asking session when it's one.
fn delete_lines(daemon: &Daemon, worker: &WorkerInfo, workspace: &Path) -> Vec<String> {
    let mut lines = Vec::new();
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
    worker: String,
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
    let files = match ScopeFiles::of(&daemon.config().paths, source) {
        Ok(files) => files,
        Err(e) => return Some(not_done(e)),
    };
    let (reply, answer) = oneshot::channel();
    let asked = Asked::Delete {
        worker,
        lines,
        files,
        reply,
    };
    let answer = match ask(daemon, session, asked, answer).await {
        Ok(answer) => answer,
        Err(response) => return Some(response),
    };
    match answer {
        WorkerAnswer::Narrowest(Once(())) | WorkerAnswer::Session(ForSession) => None,
        WorkerAnswer::Always(scope) => {
            scope.allow_logged(daemon, session, source, permission);
            None
        }
        WorkerAnswer::Deny(reason) => Some(not_done(denied(
            "the user denied it; don't delete this worker again unless they ask",
            reason.as_deref(),
        ))),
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
                    Ok(Approval::Denied(reason)) => {
                        return not_done(denied("the user kept the workers", reason.as_deref()));
                    }
                    Err(response) => return response,
                }
            }
            Err(WorkerRefusal::Leftovers { path: at, lines }) if !force => {
                let (reply, answer) = oneshot::channel();
                match ask(&daemon, session, Asked::Leftovers { path: at, lines, reply }, answer).await {
                    Ok(Approval::Approved) => force = true,
                    Ok(Approval::Denied(reason)) => {
                        return not_done(denied("the user kept the worker", reason.as_deref()));
                    }
                    Err(response) => return response,
                }
            }
            Err(WorkerRefusal::ProtectedFilesUpdate(blocked)) if matches!(update, DeleteUpdate::Ask) => {
                let target = blocked.target.clone();
                let (reply, answer) = oneshot::channel();
                match ask(&daemon, session, Asked::DeleteUpdate { blocked, reply }, answer).await {
                    Ok(DeleteUpdateAnswer::Approve) => update = DeleteUpdate::Approve { target },
                    Ok(DeleteUpdateAnswer::Skip) => update = DeleteUpdate::Skip,
                    Ok(DeleteUpdateAnswer::Deny(reason)) => {
                        return not_done(denied("the user kept the worker", reason.as_deref()));
                    }
                    Err(response) => return response,
                }
            }
            Err(refusal) => return WorkerResponse::WorkerRefused { refusal },
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn check(asked: &Asked, answer: Value) -> Checked {
        asked.question().check(serde_json::from_value(answer).unwrap()).unwrap()
    }

    fn delete_question() -> (Asked, oneshot::Receiver<WorkerAnswer>) {
        let (reply, rx) = oneshot::channel();
        (
            Asked::Delete {
                worker: "/p/r.workers/x".into(),
                lines: Vec::new(),
                files: ScopeFiles {
                    project: "/p/r/.piton/config.local.toml".into(),
                    global: "/g/config.toml".into(),
                },
                reply,
            },
            rx,
        )
    }

    /// Each answer reaches the asker as what it says.
    #[test]
    fn answers_reach_the_asker() {
        let always = |scope: &str| json!({"answer": "always", "fields": {"scope": {"option": scope}}});
        let cases = [
            (json!({"answer": "once"}), WorkerAnswer::Narrowest(Once(()))),
            (json!({"answer": "session"}), WorkerAnswer::Session(ForSession)),
            (always("project"), WorkerAnswer::Always(PersistScope::Project)),
            (always("global"), WorkerAnswer::Always(PersistScope::Global)),
            (json!({"answer": "deny"}), WorkerAnswer::Deny(None)),
            (
                json!({"answer": "deny", "reason": "in use"}),
                WorkerAnswer::Deny(Some("in use".into())),
            ),
        ];
        for (answer, expected) in cases {
            let (asked, mut rx) = delete_question();
            let checked = check(&asked, answer);
            let did = asked.answer(&checked).unwrap();
            assert_eq!(
                did == Answered::ForSession,
                matches!(expected, WorkerAnswer::Session(_)),
                "{expected:?}"
            );
            assert_eq!(rx.try_recv().unwrap(), expected);
        }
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
        let question = asked.question();
        assert_eq!(question.details[0].lines, ["Unpushed commits:"]);
        assert_eq!(
            question.offers(Kind::Once).unwrap().answer,
            question::Offer::Once { loses_work: true }
        );
        let checked = check(&asked, json!({"answer": "once"}));
        asked.answer(&checked).unwrap();
        assert_eq!(rx.try_recv().unwrap(), Approval::Approved);

        let blocked = Blocked {
            into: UpdateTarget::Source {
                checkout: "/p/r".into(),
            },
            upstream: "origin/main".into(),
            target: crate::project::update::Sha::try_from("a".repeat(40)).unwrap(),
            files: vec![".piton/config.toml".into()],
        };
        for (answer, expected) in [
            (
                json!({"answer": "once", "fields": {"source": {"option": "update"}}}),
                DeleteUpdateAnswer::Approve,
            ),
            (
                json!({"answer": "once", "fields": {"source": {"option": "leave"}}}),
                DeleteUpdateAnswer::Skip,
            ),
            (json!({"answer": "deny"}), DeleteUpdateAnswer::Deny(None)),
        ] {
            let (reply, mut rx) = oneshot::channel();
            let blocked = blocked.clone();
            let asked = Asked::DeleteUpdate { blocked, reply };
            assert_eq!(asked.question().details[0].lines, [".piton/config.toml"]);
            assert_eq!(
                question::rpc::every_option(&asked.question()),
                [Kind::Once, Kind::Deny],
                "in pi.nvim too"
            );
            let checked = check(&asked, answer);
            asked.answer(&checked).unwrap();
            assert_eq!(rx.try_recv().unwrap(), expected);
        }
    }

    /// What a yes writes, loses, or deletes is listed whole in pi.nvim, however long; its dialogs can't unfold.
    #[test]
    fn what_a_yes_approves_is_never_cut() {
        let lines: Vec<String> = (0..14).map(|n| format!("item-{n}")).collect();
        let blocked = Blocked {
            into: UpdateTarget::Source {
                checkout: "/p/r".into(),
            },
            upstream: "origin/main".into(),
            target: crate::project::update::Sha::try_from("a".repeat(40)).unwrap(),
            files: lines.clone(),
        };
        let path = || PathBuf::from("/p/r.workers/x");
        for asked in [
            Asked::DeleteUpdate {
                blocked,
                reply: oneshot::channel().0,
            },
            Asked::Leftovers {
                path: path(),
                lines: lines.clone(),
                reply: oneshot::channel().0,
            },
            Asked::Children {
                path: path(),
                children: lines.clone(),
                reply: oneshot::channel().0,
            },
        ] {
            let question = asked.question();
            let dialog = question::rpc::Steps::new(&question).dialog(&question, "d");
            let text = dialog["title"].as_str().unwrap();
            for line in &lines {
                assert!(
                    text.lines().any(|shown| shown == format!("- {line}")),
                    "{line} in {text}"
                );
            }
        }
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
