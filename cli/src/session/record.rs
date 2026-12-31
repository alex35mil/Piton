//! A Piton session's record: what the daemon keeps about a session from its draft on, in the state database, whatever
//! its pi does. The live pi (the session task) is only its `live` part. See "Sessions" in docs/design.md.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{
    SessionKey,
    lifecycle::{Lifecycle, PendingWorkerStatus, Placement, Run, Step, StepError, WorkerPlacement},
};
use crate::{
    launch::SessionRuntime,
    project::{identity::ProjectRef, remote::RemoteRetry},
    relations::TrackerItem,
};

/// Who a session is for: the user's own (listed, attachable), or a chat's (internal: reached only through its chat).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Owner {
    #[default]
    Standalone,
    Chat {
        chat: crate::chat::ChatId,
    },
}

/// What a session is to the user, decided by its owner and checkout: a chat's internal session, a thread (the user's own
/// session at the project's source: a focused project chat, for discussion), or a session (in a worker, for work).
/// Derived, never stored: a source session from before threads is a thread at once. See "Threads" in docs/design.md.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    Session,
    Thread,
    Chat,
}

/// A session as the daemon keeps it.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub key: SessionKey,
    pub owner: Owner,
    /// The project: its source checkout, canonical.
    pub project: PathBuf,
    pub runtime: SessionRuntime,
    pub reviewer: crate::pi::models::Reviewer,
    /// Which workflow gates wait for the user: chosen at creation, changed only by the user.
    pub gates: super::gates::Gates,
    /// Who started it: the user, or a chat's agent the user asked.
    pub started_by: super::StartedBy,
    pub title: Option<String>,
    /// The tracker item it was created for: it names the new worker and becomes its item.
    pub item: Option<TrackerItem>,
    /// Where it runs and its state there.
    pub placement: Placement,
    /// Unix milliseconds.
    pub created_at: u64,
    pub updated_at: u64,
    /// Unix milliseconds of its conversation's newest message, as its live pi last reported it; `None` until it has one.
    /// Kept here so a restart or a stop doesn't lose when the conversation last moved.
    pub message_at: Option<u64>,
    /// The model and thinking level it runs with, as its live pi last reported them; `None` until its pi reported one.
    /// Every launch passes it, so pi never picks another (docs/pi-findings.md, "Resuming a session's model").
    pub model: Option<crate::pi::models::SessionModel>,
}

impl Record {
    /// What it is to the user: a chat's, else a thread at the source, else a session.
    pub fn kind(&self) -> SessionKind {
        match (self.owner, &self.placement) {
            (Owner::Chat { .. }, _) => SessionKind::Chat,
            (Owner::Standalone, Placement::Source { .. }) => SessionKind::Thread,
            (Owner::Standalone, Placement::Worker { .. }) => SessionKind::Session,
        }
    }

    /// The folder pi runs in: the project, or its worker. `None` while a new worker isn't created, and once it's deleted.
    pub fn workspace(&self) -> Option<PathBuf> {
        match &self.placement {
            Placement::Source { .. } => Some(self.project.clone()),
            Placement::Worker {
                worker: WorkerPlacement::Active { name, .. },
            } => crate::project::workers_dir(&self.project).map(|dir| dir.join(name)),
            Placement::Worker {
                worker: WorkerPlacement::Pending { .. } | WorkerPlacement::Archived { .. },
            } => None,
        }
    }

    /// Where what the session can use (its models, its commands) is looked up before it runs: the folder pi runs in, else the project a new worker is cloned from.
    pub fn lookup_workspace(&self) -> PathBuf {
        self.workspace().unwrap_or_else(|| self.project.clone())
    }

    /// Whether a first run needs `step`: a title it doesn't have yet, a worker it's waiting for.
    pub fn needs(&self, step: Step) -> bool {
        match step {
            Step::Title => self.title.is_none(),
            Step::Worker => matches!(
                self.placement,
                Placement::Worker {
                    worker: WorkerPlacement::Pending { .. }
                }
            ),
            Step::Launch | Step::Prompt => true,
        }
    }
}

/// How the session list shows where a session runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ListedCheckout {
    Source,
    /// A new worker the session waits for.
    NewWorker,
    Worker {
        name: String,
    },
}

/// A session's state as the list shows it: what each state's view needs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ListedState {
    Creating {
        run: ListedRun,
        #[serde(flatten)]
        step: RunningStep,
    },
    Live {
        #[serde(flatten)]
        live: super::LiveState,
    },
    Failed {
        run: ListedRun,
        step: Step,
        error: StepError,
        /// The error, said for the user.
        message: String,
    },
    /// Resumes any time.
    Stopped,
    /// Its worker is being deleted, and it with it: until the worker's files are gone.
    Deleting,
    /// Its worker's deletion failed: the worker is as it was, and the session stopped.
    DeleteFailed { message: String },
    /// Its worker was deleted, but some of its files couldn't be removed. It can't resume; it goes once they're gone.
    ClearFailed { message: String },
}

impl ListedState {
    /// Its pi's status; none when no pi runs.
    pub fn status(&self) -> Option<super::SessionStatus> {
        match self {
            ListedState::Live { live } => Some(live.status),
            ListedState::Creating { .. }
            | ListedState::Failed { .. }
            | ListedState::Stopped
            | ListedState::Deleting
            | ListedState::DeleteFailed { .. }
            | ListedState::ClearFailed { .. } => None,
        }
    }
}

/// The step a creating session runs, with what it says about itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum RunningStep {
    Title,
    Worker {
        /// The connection to the remote failed, and it's being tried again.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retrying: Option<RemoteRetry>,
    },
    Launch,
    Prompt,
}

impl From<Step> for RunningStep {
    fn from(step: Step) -> Self {
        match step {
            Step::Title => RunningStep::Title,
            // The daemon's to know: `daemon/route.rs` fills it.
            Step::Worker => RunningStep::Worker { retrying: None },
            Step::Launch => RunningStep::Launch,
            Step::Prompt => RunningStep::Prompt,
        }
    }
}

/// Which run a creating or failed session is in, as the apps show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListedRun {
    First,
    Resume,
}

impl From<&Run> for ListedRun {
    fn from(run: &Run) -> Self {
        match run {
            Run::First { .. } => ListedRun::First,
            Run::Resume { .. } => ListedRun::Resume,
        }
    }
}

/// One entry of the session list: a Piton session in any state but archived.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionEntry {
    pub key: SessionKey,
    /// A session, a thread, or a chat's.
    pub kind: SessionKind,
    /// Its project; absent for the Assistant's session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectRef>,
    pub checkout: ListedCheckout,
    /// The folder pi runs in; absent until a new worker is created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<PathBuf>,
    pub runtime: SessionRuntime,
    pub reviewer: crate::pi::models::Reviewer,
    /// Which workflow gates wait for the user. A chat's session follows its chat's (`chat.open`'s `gates`).
    pub gates: super::gates::Gates,
    /// Who started it: the user, or a chat's agent.
    pub started_by: super::StartedBy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Its current item: the latest it took up, else the one it was created for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<TrackerItem>,
    #[serde(flatten)]
    pub state: ListedState,
    /// Where the agent's work stands: the word a session shows, in place of its status. Absent for a thread, a chat's
    /// session but an Epic's or a parent Task's, one with no entity (but a new session for an item, which is starting),
    /// canceled work, and finished work while the agent runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<crate::relations::ShownStage>,
    /// The model and thinking level a first run launches with, until it launched (a live session's are its view's);
    /// absent when nothing was chosen (pi's defaults).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<crate::pi::models::ModelChoice>,
    /// Its prompt box's draft: a live session's composer, or a failed first run's kept prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<ListedDraft>,
    /// Unix milliseconds of its creation: the list's order. Its key isn't a time: keys count up from the daemon's start.
    pub created_at: u64,
    /// Unix milliseconds of its last change.
    pub updated_at: u64,
    /// Unix milliseconds of its conversation's newest message; absent until it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_at: Option<u64>,
    /// Other agents' messages and the daemon's notices its pi doesn't have yet (`crate::messages`): while there are
    /// some, it isn't done. Absent at none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub messages_waiting: usize,
    /// Something happened here the user hasn't seen (`crate::notifications`): the list marks it. Absent when not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unread: bool,
    /// The user's flag, until they clear it. Absent without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flag: Option<super::flag::ShownFlag>,
    /// What its agent showed the user (`crate::previews`): the newest, and whether there's one they haven't opened.
    /// Absent without any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previews: Option<crate::previews::PreviewsMark>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// A draft as the list carries it: its key (the client saves under it) and text, and when it was typed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListedDraft {
    pub key: super::DraftKey,
    pub text: super::message_text::MessageText,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<super::attachments::Attachment>,
    pub updated_at: u64,
}

impl From<&super::Draft> for ListedDraft {
    fn from(draft: &super::Draft) -> Self {
        ListedDraft {
            key: draft.key.clone(),
            text: draft.text.clone(),
            images: draft.images.clone(),
            updated_at: draft.updated_at,
        }
    }
}

impl SessionEntry {
    /// Where its project is: its source, or the Assistant's folder, where its session runs. None only for a session whose
    /// project can't be read, before it has a folder.
    pub fn project_folder(&self) -> Option<&Path> {
        match &self.project {
            Some(project) => Some(&project.path),
            None => self.workspace.as_deref(),
        }
    }

    /// `record`'s entry, whatever its owner (a chat's session has one too, for its chat): `None` for an archived session
    /// (History lists it). `current` is its current item (the latest
    /// it took up, from the relations; without one, the item it was created for), `live` its running pi's, `draft` its
    /// prompt box's draft.
    pub fn of(
        record: &Record,
        current: Option<TrackerItem>,
        live: Option<super::LiveInfo>,
        draft: Option<ListedDraft>,
    ) -> Option<Self> {
        let failed = |run: ListedRun, step: Step, error: &StepError| ListedState::Failed {
            run,
            step,
            error: error.clone(),
            message: error.to_string(),
        };
        let lifecycle_state = |lifecycle: &Lifecycle| match (lifecycle, live.clone()) {
            (Lifecycle::Creating { run, step }, _) => ListedState::Creating {
                run: run.into(),
                step: (*step).into(),
            },
            (Lifecycle::Live { .. }, Some(live)) => ListedState::Live { live: live.state() },
            // The pi ended and its hook hasn't moved the record yet: show what it comes to.
            (Lifecycle::Live { .. }, None) | (Lifecycle::Stopped { .. }, _) => ListedState::Stopped,
            (Lifecycle::Failed { run, step, error }, _) => failed(run.into(), *step, error),
        };
        let (checkout, state) = match &record.placement {
            Placement::Source { lifecycle } => (ListedCheckout::Source, lifecycle_state(lifecycle)),
            Placement::Worker {
                worker: WorkerPlacement::Active { name, lifecycle },
            } => (
                ListedCheckout::Worker { name: name.clone() },
                lifecycle_state(lifecycle),
            ),
            Placement::Worker {
                worker: WorkerPlacement::Pending { status, .. },
            } => (
                ListedCheckout::NewWorker,
                match status {
                    PendingWorkerStatus::Creating { step } => ListedState::Creating {
                        run: ListedRun::First,
                        step: (*step).into(),
                    },
                    PendingWorkerStatus::Failed { step, error } => failed(ListedRun::First, *step, error),
                },
            ),
            Placement::Worker {
                worker: WorkerPlacement::Archived { .. },
            } => return None,
        };
        Some(SessionEntry {
            key: record.key,
            kind: record.kind(),
            checkout,
            workspace: record.workspace(),
            runtime: record.runtime,
            reviewer: record.reviewer.clone(),
            gates: record.gates,
            started_by: record.started_by,
            title: record.title.clone(),
            item: current.or_else(|| record.item.clone()),
            state,
            choice: record.placement.choice().filter(|c| !c.is_empty()).cloned(),
            draft,
            created_at: record.created_at,
            updated_at: record.updated_at,
            message_at: record.message_at,
            // The daemon's to know: `daemon/route.rs` fills them.
            project: None,
            stage: None,
            messages_waiting: 0,
            unread: false,
            flag: None,
            previews: None,
        })
    }
}

/// Unix milliseconds now.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Where `workspace` is in `project`: its source checkout, or the worker with that name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckoutOf {
    Source,
    Worker { name: String },
}

/// The checkout `workspace` is of `project`, if it's one of its checkouts.
pub fn checkout_of(project: &Path, workspace: &Path) -> Option<CheckoutOf> {
    if workspace == project {
        return Some(CheckoutOf::Source);
    }
    crate::project::worker_name(workspace, project).map(|name| CheckoutOf::Worker { name })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(placement: Placement) -> Record {
        Record {
            key: 1,
            owner: Owner::Standalone,
            project: "/p/app".into(),
            runtime: SessionRuntime::Sandbox,
            reviewer: Default::default(),
            gates: Default::default(),
            started_by: Default::default(),
            title: None,
            item: None,
            placement,
            created_at: 0,
            updated_at: 0,
            message_at: None,
            model: None,
        }
    }

    fn pending() -> Placement {
        Placement::Worker {
            worker: WorkerPlacement::Pending {
                status: PendingWorkerStatus::Creating { step: Step::Title },
                choice: Default::default(),
            },
        }
    }

    fn first() -> Lifecycle {
        Lifecycle::Creating {
            run: Run::first(Default::default()),
            step: Step::Title,
        }
    }

    #[test]
    fn workspaces_and_steps() {
        let source = record(Placement::Source { lifecycle: first() });
        assert_eq!(source.workspace(), Some("/p/app".into()));
        assert_eq!(record(pending()).workspace(), None);
        assert_eq!(
            record(pending()).lookup_workspace(),
            PathBuf::from("/p/app"),
            "no worker yet: the project's"
        );
        let active = record(Placement::Worker {
            worker: WorkerPlacement::Active {
                name: "fix".into(),
                lifecycle: first(),
            },
        });
        assert_eq!(active.workspace(), Some("/p/app.workers/fix".into()));
        assert_eq!(active.lookup_workspace(), PathBuf::from("/p/app.workers/fix"));
        let mut new = record(pending());
        assert!(new.needs(Step::Title) && new.needs(Step::Worker));
        new.title = Some("t".into());
        assert!(!new.needs(Step::Title));
        assert!(!source.needs(Step::Worker) && !active.needs(Step::Worker));
        assert_eq!(
            checkout_of(Path::new("/p/app"), Path::new("/p/app.workers/x")),
            Some(CheckoutOf::Worker { name: "x".into() })
        );
        assert_eq!(
            checkout_of(Path::new("/p/app"), Path::new("/p/app")),
            Some(CheckoutOf::Source)
        );
        assert_eq!(checkout_of(Path::new("/p/app"), Path::new("/q/other")), None);
    }

    /// The checkout decides: the user's own session at the source is a thread, in a worker (pending, active) a session;
    /// a chat's is the chat's wherever it runs.
    #[test]
    fn the_checkout_decides_the_kind() {
        let source = record(Placement::Source { lifecycle: first() });
        assert_eq!(source.kind(), SessionKind::Thread);
        assert_eq!(record(pending()).kind(), SessionKind::Session);
        let mut chat = source.clone();
        chat.owner = Owner::Chat { chat: 3 };
        assert_eq!(chat.kind(), SessionKind::Chat);
        let entry = SessionEntry::of(&source, None, None, None).unwrap();
        assert_eq!(serde_json::to_value(&entry).unwrap()["kind"], "thread");
    }

    #[test]
    fn archived_sessions_aren_t_listed() {
        let archived = record(Placement::Worker {
            worker: WorkerPlacement::Archived {
                name: "fix".into(),
                file: "/s.jsonl".into(),
            },
        });
        assert_eq!(SessionEntry::of(&archived, None, None, None), None);
        let draft = ListedDraft {
            key: crate::session::DraftKey::parse("d1").unwrap(),
            text: crate::session::message_text::MessageText::plain("hi"),
            images: Vec::new(),
            updated_at: 3,
        };
        let pending = SessionEntry::of(&record(pending()), None, None, Some(draft.clone())).unwrap();
        assert_eq!(pending.checkout, ListedCheckout::NewWorker);
        assert_eq!(
            pending.state,
            ListedState::Creating {
                run: ListedRun::First,
                step: RunningStep::Title
            }
        );
        let retrying = |retrying| {
            serde_json::to_value(ListedState::Creating {
                run: ListedRun::First,
                step: RunningStep::Worker { retrying },
            })
            .unwrap()
        };
        assert_eq!(
            retrying(None),
            serde_json::json!({"state": "creating", "run": "first", "step": "worker"})
        );
        let retry = RemoteRetry {
            host: "github.com".into(),
            attempt: 2,
            attempts: 3,
        };
        assert_eq!(
            retrying(Some(retry)),
            serde_json::json!({
                "state": "creating", "run": "first", "step": "worker",
                "retrying": {"host": "github.com", "attempt": 2, "attempts": 3},
            })
        );
        assert_eq!(pending.draft, Some(draft));
    }
}
