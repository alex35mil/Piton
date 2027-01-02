//! The creation route: every Piton session is created, run, resumed, discarded, deleted, and archived here, whoever
//! asks (the apps, the CLI). The daemon keeps every session's record (`session::Record`) in memory and in the state
//! database, and changes its state only through `Placement::next`, saving each result. See "Sessions" in
//! docs/design.md.
//!
//! Each session's route operations run one at a time (its own lock), so two clients can't run its steps twice.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use serde::{Deserialize, Serialize};

use super::{
    Daemon,
    pi_files::{Deleting, Holder},
    places,
};
use crate::{
    launch::{
        LaunchError, SessionRuntime,
        fnox_daemon::{Attempt, Reading},
    },
    project::{
        Relation, WorkerPhase, WorkerRefusal,
        deletion::{DeletionState, FolderOnDisk, WorkerDeletion, WorkerSessions},
        identity::{FolderId, ProjectId, ProjectRef},
        name::Naming,
        place::{CheckoutPlace, PlaceRefusal},
        remote::RemoteRetry,
        update::{ProtectedFilesAnswer, Sha},
    },
    relations::{SessionWork, ShownStage, TrackerItem},
    session::{
        self, Draft, DraftKey, DraftTarget, Event, Identity, Lifecycle, NewCheckout, Next, PendingWorkerStatus,
        Placement, Record, Run, SessionCmd, SessionEntry, SessionHandle, SessionKey, Step, StepError, StopReason,
        ViewCommand, WorkerPlacement, lock,
    },
};

/// How long each step may take; the title's own timeout (`pi::title::TIMEOUT`) is shorter. The worker step's counts only
/// its work on this Mac: reading the remote has limits of its own (`project::remote`). Nor does the launch step's count
/// fnox reading secrets, nor the title's (`Integrations::fnox_waits`), nor pi loading on a file it has (`loading_limit`).
const WORKER_TIMEOUT: Duration = Duration::from_secs(300);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(60);
const PROMPT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the launch step waits for pi to load: a first run without a file, and a resume.
const FILE_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a resume takes at most from its pi's start until it's live: what whoever waits for it adds.
pub(super) const RESUME_LOADS: Duration = FILE_TIMEOUT;

/// What a launch is doing, for its step's limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaunchPhase {
    /// Everything until pi's process runs, and, when it has no file yet, until it names one.
    Starting,
    /// pi runs and loads on the file it has.
    Loading,
}

/// How long `run`'s pi may load. One tried again on the file its pi had saved gets as long as its first prompt, which would
/// have waited for it.
fn loading_limit(run: &Run) -> Duration {
    match run {
        Run::First { file: Some(_), .. } => PROMPT_TIMEOUT,
        Run::First { file: None, .. } | Run::Resume { .. } => FILE_TIMEOUT,
    }
}

/// How long whoever waits for a session in `lifecycle` to be live does.
fn live_within(lifecycle: Option<&Lifecycle>) -> Duration {
    let started = LAUNCH_TIMEOUT + FILE_TIMEOUT;
    match lifecycle {
        Some(Lifecycle::Creating {
            run: Run::Resume { .. },
            ..
        }) => started + RESUME_LOADS,
        Some(
            Lifecycle::Creating {
                run: Run::First { .. }, ..
            }
            | Lifecycle::Live { .. }
            | Lifecycle::Failed { .. }
            | Lifecycle::Stopped { .. },
        )
        | None => started,
    }
}
/// How close before the daemon's shutdown pi may exit by itself and still count as ending with it: at a restart or
/// logout macOS signals every process, pi often a moment before the daemon.
const SHUTDOWN_WINDOW: Duration = Duration::from_secs(10);

/// The sessions' records, as saved, and one lock per session for its route operations.
#[derive(Default)]
pub struct Records {
    records: std::sync::Mutex<BTreeMap<SessionKey, Record>>,
    locks: std::sync::Mutex<BTreeMap<SessionKey, Arc<tokio::sync::Mutex<()>>>>,
    /// The sessions whose worker step tries its remote again. Never saved: a restart ends the step.
    retrying: std::sync::Mutex<BTreeMap<SessionKey, RemoteRetry>>,
}

/// A session to create, whoever asks: from a saved new-session draft (the apps' submit), or from a target and the first
/// prompt (the CLI, agents). Either way the session starts at its first step.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum CreateRequest {
    Draft {
        draft: DraftKey,
        /// What the user saw when submitting. Never launch a draft retargeted on another device.
        expected: Box<DraftTarget>,
    },
    Direct {
        target: Box<super::drafts::TargetRequest>,
        text: session::message_text::MessageText,
        /// The session's title; else the tracker item's, else one generated from the first prompt.
        #[serde(default)]
        title: Option<String>,
    },
}

/// Read by hand: a `draft` says which form it is, so a refusal keeps its reason (more reviewers than a review runs, say),
/// which serde drops when it tries one form after the other.
impl<'de> Deserialize<'de> for CreateRequest {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Draft {
            draft: DraftKey,
            expected: Box<DraftTarget>,
        }
        #[derive(Deserialize)]
        struct Direct {
            target: Box<super::drafts::TargetRequest>,
            text: session::message_text::MessageText,
            #[serde(default)]
            title: Option<String>,
        }
        let request = serde_json::Value::deserialize(deserializer)?;
        match request.get("draft") {
            Some(_) => serde_json::from_value(request).map(|Draft { draft, expected }| Self::Draft { draft, expected }),
            None => serde_json::from_value(request).map(|Direct { target, text, title }| Self::Direct {
                target,
                text,
                title,
            }),
        }
        .map_err(serde::de::Error::custom)
    }
}

/// What a retry answers about the failed step.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RetryAnswers {
    /// The commit whose protected-file changes the user approved, for a new worker refused with `protected_files_update`.
    #[serde(default)]
    pub approve: Option<Sha>,
}

/// Why a route request is refused.
#[derive(Debug, Clone, Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RouteError {
    #[error("no session {key}")]
    Unknown { key: SessionKey },
    /// The session's state doesn't take the request.
    #[error("{message}")]
    WrongState { state: &'static str, message: String },
    #[error("{message}")]
    Project { message: String },
    #[error("{message}")]
    DraftTooLarge { size: usize, limit: usize, message: String },
    /// A live pi has this conversation open.
    #[error("session {session} has this conversation open")]
    FileInUse { session: SessionKey },
    #[error("no draft {}", key.as_str())]
    NoDraft { key: DraftKey },
    /// A pi file given by path belongs to a recorded session: act on that session instead.
    #[error("this conversation is session {session}'s")]
    Recorded { session: SessionKey },
    /// A path given as a pi session file isn't one of the project's.
    #[error("{} isn't one of this project's pi session files", path.display())]
    NotASessionFile { path: PathBuf },
    /// A pi file of a chat's conversation: it's reached only through its chat.
    #[error("this conversation is chat {chat}'s")]
    ChatFile { chat: crate::chat::ChatId },
    /// A new session's item couldn't be read from the tracker, so whether it starts in its parent's chat isn't known.
    #[error("can't read {reference} from the tracker to tell whether it's an Epic: {message}")]
    ItemUnreadable { reference: String, message: String },
    /// A session in an existing worker is for the worker's item: a request naming another one is refused.
    #[error("{} is the worker for {worker_item}, not {item}", worker.display())]
    ItemMismatch {
        worker: PathBuf,
        worker_item: String,
        item: String,
    },
    /// The parent's chat an Epic's or parent Task's first prompt went to refused it.
    #[error("{error}")]
    Chat { error: crate::chat::ChatError },
    /// A live session's pi didn't take a model or thinking level (`session.choose`): its message, or why the model
    /// couldn't be found.
    #[error("{message}")]
    ModelChange { message: String },
    #[error("{message}")]
    State { message: String },
    /// An image wasn't attached, or isn't there.
    #[error(transparent)]
    Image(#[from] crate::session::attachments::AttachError),
    /// Flagging with a kind there isn't (any more).
    #[error("there's no flag {key}")]
    NoFlag { key: crate::session::flag::FlagKey },
    #[error(transparent)]
    Note(#[from] crate::session::flag::NoteTooLong),
}

impl From<crate::state::StateError> for RouteError {
    fn from(e: crate::state::StateError) -> Self {
        RouteError::State { message: e.to_string() }
    }
}

impl From<session::TransitionError> for RouteError {
    fn from(e: session::TransitionError) -> Self {
        RouteError::WrongState {
            state: e.state,
            message: e.to_string(),
        }
    }
}

/// The pis that exited by themselves lately, for the daemon's shutdown to keep: one state, changed only through its
/// methods, under one lock that `pi_ended` and the shutdown both hold while they change a record, so an exit can't
/// land between the shutdown's look and its own stop.
#[derive(Debug)]
pub enum Exits {
    Running {
        /// Each exit's session, the file it stopped on, and when, oldest first.
        recent: Vec<(SessionKey, PathBuf, std::time::Instant)>,
    },
    ShuttingDown,
}

impl Default for Exits {
    fn default() -> Self {
        Exits::Running { recent: Vec::new() }
    }
}

/// What an unrequested pi exit comes to.
#[derive(Debug, PartialEq, Eq)]
enum ExitFate {
    /// The session stops; the exit is noted in case the daemon shuts down next.
    Stop,
    /// The daemon is shutting down: the session ended with it, so its record stays for the next start.
    Keep,
}

impl Exits {
    /// Notes that `key`'s pi exited by itself on `file` at `now`, dropping notes too old to matter.
    fn exited(&mut self, key: SessionKey, file: PathBuf, now: std::time::Instant) -> ExitFate {
        match self {
            Exits::Running { recent } => {
                recent.retain(|(k, _, at)| *k != key && now.saturating_duration_since(*at) <= SHUTDOWN_WINDOW);
                recent.push((key, file, now));
                ExitFate::Stop
            }
            Exits::ShuttingDown => ExitFate::Keep,
        }
    }

    /// `key`'s pi ended some other way (a stop, a restart): an earlier exit no longer says how it ended.
    fn forget(&mut self, key: SessionKey) {
        match self {
            Exits::Running { recent } => recent.retain(|(k, _, _)| *k != key),
            Exits::ShuttingDown => {}
        }
    }

    fn shutting_down(&self) -> bool {
        match self {
            Exits::Running { .. } => false,
            Exits::ShuttingDown => true,
        }
    }

    /// The daemon starts shutting down at `now`: the sessions whose pi exited within the window, each with the file it
    /// stopped on. Every exit from now on is kept.
    fn shut_down(&mut self, now: std::time::Instant) -> Vec<(SessionKey, PathBuf)> {
        match std::mem::replace(self, Exits::ShuttingDown) {
            Exits::Running { recent } => recent
                .into_iter()
                .filter(|(_, _, at)| now.saturating_duration_since(*at) <= SHUTDOWN_WINDOW)
                .map(|(key, file, _)| (key, file))
                .collect(),
            Exits::ShuttingDown => Vec::new(),
        }
    }
}

/// What follows a session's pi ending.
enum AfterEnd {
    /// It stops (or its run fails at its launch).
    Stop,
    /// It resumes on its file at once: a restart.
    Resume,
}

/// Who asks, which decides where a request's checks apply: the apps' requests are held to the roots; the CLI's aren't;
/// a chat's own session runs where the daemon placed the chat (its `chat.open` checked the project), and it's the chat's;
/// an agent (a chat's or a thread's) starts a session the user asked for in its own project
/// (`daemon/session_starts.rs`), and it's the user's, started by that agent.
#[derive(Debug, Clone, Copy)]
pub enum Caller {
    Apps,
    Cli,
    /// `started_by`: who had the chat run, for a session it creates.
    Chat {
        chat: crate::chat::ChatId,
        started_by: session::StartedBy,
    },
    Agent {
        starter: session::Starter,
    },
}

impl Caller {
    /// Who a session this caller creates is for.
    fn owner(self) -> session::Owner {
        match self {
            Caller::Apps | Caller::Cli | Caller::Agent { .. } => session::Owner::Standalone,
            Caller::Chat { chat, .. } => session::Owner::Chat { chat },
        }
    }

    /// Who started a session this caller creates.
    fn started_by(self) -> session::StartedBy {
        match self {
            Caller::Apps | Caller::Cli => session::StartedBy::User,
            Caller::Chat { started_by, .. } => started_by,
            Caller::Agent { starter } => starter.into(),
        }
    }
}

/// A created session, the parent's chat the first prompt went to (an Epic's or a parent Task's item), or the
/// repository's trust question first.
#[derive(Debug)]
pub enum Created {
    Session(Box<SessionEntry>),
    Chat(crate::chat::ChatId),
    TrustNeeded(crate::trust::TrustNeeded),
}

/// [`Created`] for a caller whose session is its own ([`Daemon::create_own_session`]): no parent's chat takes it.
#[derive(Debug)]
pub(super) enum OwnSession {
    Created(Box<SessionEntry>),
    TrustNeeded(crate::trust::TrustNeeded),
}

/// A new session's first prompt.
#[derive(Debug)]
enum FirstPrompt {
    /// The user's new-session draft: saved and listed, and kept until the prompt is the session's or the chat has it.
    Saved(Box<Draft>),
    /// Given with the request (`CreateRequest::Direct`): never saved or listed before the session is, which keeps it under
    /// `key`.
    Given {
        key: DraftKey,
        text: session::message_text::MessageText,
    },
}

impl FirstPrompt {
    fn is_empty(&self) -> bool {
        match self {
            FirstPrompt::Saved(draft) => draft.text.is_blank() && draft.images.is_empty(),
            FirstPrompt::Given { key: _, text } => text.is_blank(),
        }
    }

    /// The draft that `session` keeps it as until it's sent.
    fn of_session(self, session: SessionKey) -> Draft {
        let target = DraftTarget::Session { session };
        match self {
            FirstPrompt::Saved(draft) => Draft { target, ..*draft },
            FirstPrompt::Given { key, text } => Draft {
                key,
                text,
                images: Vec::new(),
                target,
                updated_at: session::now_ms(),
            },
        }
    }
}

/// A session to create, checked, with nothing saved for it yet.
#[derive(Debug)]
struct NewSession {
    /// The project's source, as it was found when the session was asked for, and whose it is: what it's created for, however
    /// long its item takes to look up.
    place: CheckoutPlace,
    found: crate::state::FoundSource,
    checkout: CheckedCheckout,
    runtime: SessionRuntime,
    item: Option<TrackerItem>,
    choice: Box<crate::pi::models::ModelChoice>,
    gates: session::gates::Gates,
    title: Option<String>,
    prompt: FirstPrompt,
}

/// A [`NewCheckout`] that was looked at.
#[derive(Debug)]
enum CheckedCheckout {
    Source,
    NewWorker,
    /// An existing worker, and its clone's folder, by number and on disk: the session is saved for that one only.
    Worker {
        name: String,
        folder: FolderId,
        path: PathBuf,
        clone: FolderOnDisk,
    },
}

impl CheckedCheckout {
    fn requested(&self) -> NewCheckout {
        match self {
            CheckedCheckout::Source => NewCheckout::Source,
            CheckedCheckout::NewWorker => NewCheckout::NewWorker,
            CheckedCheckout::Worker { name, .. } => NewCheckout::Worker { name: name.clone() },
        }
    }
}

/// A creation request's check: ready to create, or the repository's trust question first.
#[derive(Debug)]
enum Checked {
    Ready(Box<NewSession>),
    TrustNeeded(crate::trust::TrustNeeded),
}

/// What a client joining a checkout finds there.
pub enum Joinable {
    Live(SessionHandle),
    /// A run is starting or resuming its pi (as after a daemon restart): wait for it with [`Daemon::await_live`].
    Starting(SessionKey),
    Nothing,
}

/// Why a client can't join a session.
#[derive(Debug, thiserror::Error)]
pub enum JoinError {
    #[error(transparent)]
    Route(#[from] RouteError),
    /// Its run failed at a step.
    #[error("{0}")]
    Failed(Box<StepError>),
    /// It stopped, or it has no checkout to run in.
    #[error("the session is {state}")]
    NotRunning { state: &'static str },
    #[error("the session didn't start in time")]
    TimedOut,
}

type Result<T> = std::result::Result<T, RouteError>;

impl Records {
    pub(super) fn lock_of(&self, key: SessionKey) -> Arc<tokio::sync::Mutex<()>> {
        lock(&self.locks).entry(key).or_default().clone()
    }

    pub fn get(&self, key: SessionKey) -> Option<Record> {
        lock(&self.records).get(&key).cloned()
    }

    /// The record with `file` as its pi file, in any state.
    pub fn with_file(&self, file: &Path) -> Option<Record> {
        lock(&self.records)
            .values()
            .find(|r| r.placement.file().map(PathBuf::as_path) == Some(file))
            .cloned()
    }

    /// The user's own sessions: those shown where sessions are (the list, its groups, History) and joined by `piton
    /// attach`. A chat's sessions are reached only through their chat.
    pub fn standalone(&self) -> Vec<Record> {
        lock(&self.records)
            .values()
            .filter(|r| match r.owner {
                session::Owner::Standalone => true,
                session::Owner::Chat { .. } => false,
            })
            .cloned()
            .collect()
    }

    /// Asks `question` with every record held: none changes meanwhile.
    pub(super) fn read<T>(&self, question: impl FnOnce(&BTreeMap<SessionKey, Record>) -> T) -> T {
        question(&lock(&self.records))
    }

    /// Changes what's kept of the sessions as `change` saves it, with every record held.
    pub(super) fn rewrite<T>(&self, change: impl FnOnce(&mut BTreeMap<SessionKey, Record>) -> T) -> T {
        change(&mut lock(&self.records))
    }

    /// Every record, whoever's.
    pub fn all(&self) -> Vec<Record> {
        lock(&self.records).values().cloned().collect()
    }
}

impl Daemon {
    /// Reads the saved sessions at start: a live one (its pi ended with the daemon) is resuming, a step that was running
    /// was interrupted, and a worker session whose worker is gone is archived. The first new key is above every saved
    /// one. `resume_restored` then starts the resumes, and `failed_starts_at_start` reports the interrupted ones, which
    /// it returns.
    pub(super) fn load_sessions(&self) -> std::result::Result<Vec<SessionKey>, crate::state::StateError> {
        let mut interrupted = Vec::new();
        let mut unread = Vec::new();
        // What the deletions and the disk say comes first: the lock order is in `clone_members`.
        let saved = lock(&self.state).sessions()?;
        let saved = saved.into_iter().map(|record| {
            // Gone only when nothing is there: what can't be looked at now, or is another project's, keeps its sessions,
            // which don't launch meanwhile. So does one whose project isn't at its own place either: the user may have moved
            // both, and says so next (`project_moves`).
            let there = record.workspace().is_some() && !(places::place_gone(&record) && self.source_at_home(&record));
            let worker = match (self.place_deletion(&record), there) {
                // Its folder may be moved aside already: its session goes when the deletion is over.
                (
                    Some(DeletionState::Deleting | DeletionState::Clearing | DeletionState::NotCleared { .. }),
                    true | false,
                )
                | (Some(DeletionState::Failed { .. }), true) => CheckoutAtStart::InDeletion,
                (Some(DeletionState::Failed { .. }) | None, false) => CheckoutAtStart::Gone,
                (None, true) => CheckoutAtStart::There,
            };
            (record, worker)
        });
        let saved: Vec<(Record, CheckoutAtStart)> = saved.collect();
        let mut records = lock(&self.records.records);
        let state = lock(&self.state);
        for (record, worker) in saved {
            let key = record.key;
            match at_start(&record.placement, worker) {
                None => {
                    crate::log!("session {key}: removed: its worker is gone");
                    unread.extend(state.delete_session(key)?.map(|at| (key, at)));
                }
                Some(placement) if placement == record.placement => {
                    records.insert(key, record);
                }
                Some(placement) => {
                    if placement.failure().is_some() {
                        interrupted.push(key);
                    }
                    let changed = Record { placement, ..record };
                    state.put_session(&changed)?;
                    records.insert(key, changed);
                }
            }
        }
        // A draft whose session is gone (removed at start) goes with it.
        let mut drafts = Vec::new();
        for draft in state.drafts()? {
            match draft.target.session() {
                Some(session) if !records.contains_key(&session) => state.delete_draft(&draft.key)?,
                Some(_) | None => drafts.push(draft),
            }
        }
        // Images whose draft is gone (removed above, or while the daemon was down) go too.
        let kept: Vec<_> = drafts.iter().map(|d| (d.key.clone(), d.images.clone())).collect();
        self.attachments.keep_only(&kept);
        self.drafts.load(drafts);
        if let Some(max) = state.max_session_key()? {
            self.next_key.fetch_max(max + 1, std::sync::atomic::Ordering::Relaxed);
        }
        crate::log!("sessions: {} saved", records.len());
        drop((records, state));
        for (key, at) in unread {
            self.unread_deleted(key, at);
        }
        Ok(interrupted)
    }

    /// Starts pi again for every session that was live when the daemon stopped, on its own file, as a resume: a
    /// failure shows as a failed resume to retry or cancel.
    pub(super) fn resume_restored(self: &Arc<Self>) {
        let resuming: Vec<SessionKey> = lock(&self.records.records)
            .values()
            .filter(|r| {
                matches!(
                    r.placement.lifecycle(),
                    Some(Lifecycle::Creating {
                        run: Run::Resume { .. },
                        step: Step::Launch
                    })
                )
            })
            .map(|r| r.key)
            .collect();
        for key in resuming {
            crate::log!("session {key}: resuming: it was live when the daemon stopped");
            let daemon = self.clone();
            tokio::spawn(async move {
                let held = daemon.records.lock_of(key).lock_owned().await;
                daemon.spawn_steps(key, None, held);
            });
        }
    }

    /// Whether the daemon is shutting down.
    pub(super) fn shutting_down(&self) -> bool {
        lock(&self.exits).shutting_down()
    }

    /// The daemon starts shutting down: a session whose pi exited by itself just before (macOS signals every process at
    /// a restart or logout, pi often first) ended with the daemon, so it's live again and resumes at the next start. One
    /// resumed or changed since is left as it is. From now on `pi_ended` keeps every exit.
    pub(super) fn keep_shutdown_exits(&self) {
        let mut exits = lock(&self.exits);
        for (key, file) in exits.shut_down(std::time::Instant::now()) {
            let stopped_there = self
                .records
                .get(key)
                .is_some_and(|record| match record.placement.lifecycle() {
                    Some(Lifecycle::Stopped { file: stopped }) => *stopped == file,
                    Some(Lifecycle::Creating { .. } | Lifecycle::Live { .. } | Lifecycle::Failed { .. }) | None => {
                        false
                    }
                });
            if !stopped_there {
                continue;
            }
            match self.transition(key, Event::EndedWithDaemon) {
                Ok(_) => crate::log!("session {key}: ended with the daemon's shutdown; resumes at the next start"),
                Err(e) => crate::log!("session {key}: can't keep it for the next start: {e}"),
            }
        }
    }

    /// Saves a new record, with its first item when it was created for one and `draft` (its first prompt, its own now),
    /// and tells the apps: no list has the session without its item or its prompt, so a parent's child is in the parent's
    /// group from its first list. A session of the user's saves its project's chat too, so the list has it.
    ///
    /// The drafts and the records are never locked together here: a draft's save reads a record under the drafts' lock.
    fn insert(&self, record: &Record, draft: Option<Draft>, from: crate::state::FoundSource) -> Result<()> {
        lock(&self.state)
            .create_session(record, draft.as_ref(), from)
            .map_err(|e| RouteError::State { message: e.to_string() })?;
        if let Some(draft) = draft {
            self.keep_saved(draft);
        }
        lock(&self.records.records).insert(record.key, record.clone());
        match record.owner {
            session::Owner::Standalone => {
                // Not in the match: saving the chat takes the state's lock itself.
                let project = lock(&self.state).session_project(record.key);
                match project {
                    Ok(Some(project)) => self.ensure_project_chat(project),
                    Ok(None) => {}
                    Err(e) => crate::log!("session {}: can't read its project: {e}", record.key),
                }
            }
            session::Owner::Chat { .. } => {}
        }
        let _ = self.list_changed.send(());
        Ok(())
    }

    /// Changes the current record with `change` and saves it, with the records held throughout, so a change made
    /// meanwhile (a state, another field) is never undone by a stale copy. `change` returns false to leave it as it is.
    /// The new record, or `Unknown`.
    pub(super) fn update(&self, key: SessionKey, change: impl FnOnce(&mut Record) -> bool) -> Result<Record> {
        let mut records = lock(&self.records.records);
        let current = records.get(&key).ok_or(RouteError::Unknown { key })?;
        let mut record = current.clone();
        if !change(&mut record) {
            return Ok(record);
        }
        record.updated_at = session::now_ms();
        lock(&self.state).put_session(&record)?;
        records.insert(key, record.clone());
        drop(records);
        let _ = self.list_changed.send(());
        Ok(record)
    }

    pub fn reviewers(&self, key: SessionKey) -> Option<crate::pi::models::Reviewers> {
        lock(&self.records.records)
            .get(&key)
            .map(|record| record.reviewers.clone())
    }

    fn record(&self, key: SessionKey) -> Result<Record> {
        self.records.get(key).ok_or(RouteError::Unknown { key })
    }

    /// Applies `event` to the session's current state and saves the result, with the records held throughout: the new
    /// record, or `None` when it's gone.
    fn transition(&self, key: SessionKey, event: Event) -> Result<Option<Record>> {
        let mut records = lock(&self.records.records);
        let current = records.get(&key).ok_or(RouteError::Unknown { key })?;
        match current.placement.next(event)? {
            Next::State(placement) => {
                let mut record = current.clone();
                if let Some(choice) = placement.choice() {
                    record.reviewers = choice.reviewers.clone();
                }
                record.placement = placement;
                record.updated_at = session::now_ms();
                lock(&self.state).put_session(&record)?;
                records.insert(key, record.clone());
                drop(records);
                let _ = self.list_changed.send(());
                Ok(Some(record))
            }
            Next::Removed => {
                drop(records);
                self.forget(key)?;
                Ok(None)
            }
        }
    }

    /// Removes a session's record, draft, and previews.
    pub(super) fn forget(&self, key: SessionKey) -> Result<()> {
        let mut records = lock(&self.records.records);
        let (pages, unread) = {
            let state = lock(&self.state);
            (state.session_preview_folders(key)?, state.delete_session(key)?)
        };
        records.remove(&key);
        drop(records);
        // Before the list's change below, which wakes what takes its notification back.
        if let Some(at) = unread {
            self.unread_deleted(key, at);
        }
        for folder in &pages {
            self.preview_files.remove(folder);
        }
        if let Some(draft) = self.drafts.of_session(key) {
            self.drop_draft(&draft.key)?;
        }
        lock(&self.records.locks).remove(&key);
        let _ = self.list_changed.send(());
        Ok(())
    }

    /// The session list: every standalone record but archived ones, each with its current item (the latest it took up).
    /// A chat's sessions are internal: reached through their chat, by key ([`Daemon::session_entry`]).
    pub fn session_entries(&self) -> Vec<SessionEntry> {
        self.entries_of(self.records.standalone())
    }

    /// Every record's entry, chats' sessions included: what the cap on working sessions counts.
    pub(super) fn all_session_entries(&self) -> Vec<SessionEntry> {
        self.entries_of(self.records.all())
    }

    /// The records' entries. What the list needs of every session is read once, so several are cheaper together.
    pub(super) fn entries_of(&self, records: Vec<Record>) -> Vec<SessionEntry> {
        let live: BTreeMap<SessionKey, session::LiveInfo> = lock(&self.sessions)
            .iter()
            .map(|(key, handle)| (*key, handle.snapshot().info()))
            .collect();
        let current = self.current_tracker_items();
        let works = self.session_works();
        let unread = self.unread_sessions();
        let mut flags = self.shown_flags();
        let previews = self.preview_marks();
        let mut projects = self.session_projects();
        // One that isn't saved, or has none, is listed under what's at its path.
        let mut at_path = BTreeMap::new();
        let drafts = self.drafts.sessions();
        records
            .iter()
            .filter_map(|r| {
                let mut entry = SessionEntry::of(r, current.get(&r.key).cloned(), live.get(&r.key).cloned())?;
                // A chat's session shows its chat's messages, which it takes.
                let recipient = match r.owner {
                    session::Owner::Chat { chat } => crate::messages::Recipient::Chat { chat },
                    session::Owner::Standalone => crate::messages::Recipient::Session { session: r.key },
                };
                let waiting = self.messages_waiting(recipient);
                entry.project = projects.remove(&r.key).or_else(|| {
                    at_path
                        .entry(r.project.clone())
                        .or_insert_with(|| self.project_ref(&r.project))
                        .clone()
                });
                entry.messages_waiting = waiting.total;
                entry.draft = drafts.contains(&r.key);
                entry.unread = unread.contains(&r.key);
                entry.flag = flags.remove(&r.key);
                entry.previews = previews.get(&r.key).copied();
                match self.session_deletion(r) {
                    Some(DeletionState::Deleting | DeletionState::Clearing) => {
                        entry.state = session::ListedState::Deleting
                    }
                    Some(DeletionState::Failed { message }) => {
                        entry.state = session::ListedState::DeleteFailed { message }
                    }
                    Some(DeletionState::NotCleared { message }) => {
                        entry.state = session::ListedState::ClearFailed { message }
                    }
                    None => {}
                }
                match &mut entry.state {
                    session::ListedState::Live { live } => live.status = waiting.listed_status(live.status),
                    session::ListedState::Creating {
                        step: session::RunningStep::Worker { retrying },
                        ..
                    } => *retrying = lock(&self.records.retrying).get(&r.key).cloned(),
                    session::ListedState::Creating {
                        step: session::RunningStep::Title | session::RunningStep::Launch | session::RunningStep::Prompt,
                        ..
                    }
                    | session::ListedState::Failed { .. }
                    | session::ListedState::Stopped
                    | session::ListedState::Deleting
                    | session::ListedState::DeleteFailed { .. }
                    | session::ListedState::ClearFailed { .. } => {}
                }
                let status = entry.state.status();
                let shown = |work: Option<&SessionWork>| work.and_then(|work| work.shown(status));
                entry.stage = match entry.kind {
                    session::SessionKind::Session => match works.get(&r.key) {
                        Some(work) => shown(Some(work)),
                        None => self.starting(r, &entry.state).then_some(ShownStage::Starting),
                    },
                    // An Epic's or a parent Task's own; another chat drives no work of its own.
                    session::SessionKind::Chat if self.is_parent_chat(recipient) => shown(works.get(&r.key)),
                    session::SessionKind::Thread | session::SessionKind::Chat => None,
                };
                Some(entry)
            })
            .collect()
    }

    /// The session list's groups: each Epic's or parent Task's sessions under its chat, from each project's work
    /// relations and its parents' chats (`session::groups`). A project counts when it has a session for an item or a
    /// parent's chat.
    pub fn session_groups(
        &self,
        sessions: &[SessionEntry],
        chats: &[super::ChatEntry],
    ) -> Vec<session::groups::SessionGroup> {
        use crate::chat::ChatSubject;
        let parent_chats = Self::parent_chats(chats);
        let with_work = sessions
            .iter()
            .filter(|s| s.item.is_some())
            .filter_map(|s| s.project.as_ref());
        let with_parents = chats.iter().filter_map(|entry| match &entry.subject {
            ChatSubject::Parent { project, .. } => Some(project),
            ChatSubject::App | ChatSubject::Project { .. } | ChatSubject::Scope { .. } => None,
        });
        let projects: BTreeMap<ProjectId, &ProjectRef> = with_work
            .chain(with_parents)
            .map(|project| (project.id, project))
            .collect();
        let parents: BTreeMap<ProjectId, Vec<crate::relations::ParentRecord>> = projects
            .into_iter()
            .map(|(id, project)| {
                let started = chats.iter().filter_map(|entry| match (&entry.subject, entry.parent) {
                    (ChatSubject::Parent { project: its, item }, Some(kind)) if its.id == id => Some((item, kind)),
                    (ChatSubject::Parent { .. }, Some(_) | None)
                    | (ChatSubject::App | ChatSubject::Project { .. } | ChatSubject::Scope { .. }, _) => None,
                });
                // What's recorded is its path's. Another project's of it makes no group here: it has no chat or session of this one.
                let parents = session::groups::with_started(self.parents(&project.path), started);
                (id, parents)
            })
            .collect();
        session::groups::groups(sessions, &parents, &parent_chats)
    }

    /// One session's entry, by key, whoever owns it: a chat's session is reached this way.
    pub fn session_entry(&self, key: SessionKey) -> Option<SessionEntry> {
        self.entries_of(self.records.get(key).into_iter().collect())
            .into_iter()
            .next()
    }

    /// Creates a session for the apps or the CLI, from a new-session draft or a target and its first prompt. An Epic's or a
    /// parent Task's item starts in the parent's chat, never a session of its own. What the item starts is decided before
    /// anything is saved: reading it can take seconds, or fail.
    pub async fn create_session(self: &Arc<Self>, request: CreateRequest, caller: Caller) -> Result<Created> {
        let new = match self.check_request(request, caller, None)? {
            Checked::Ready(new) => new,
            Checked::TrustNeeded(needed) => return Ok(Created::TrustNeeded(needed)),
        };
        if let Some(item) = &new.item {
            let start = self.item_start(&new.place, item).await;
            new.place.confirm()?;
            match start? {
                super::chats::ItemStart::Session => {}
                super::chats::ItemStart::ParentChat { kind } => {
                    let parent = super::chats::ParentItem {
                        item: item.clone(),
                        kind,
                    };
                    let chat = self.send_to_parent(&new.place, parent, &new.prompt).await?;
                    return Ok(Created::Chat(chat));
                }
            }
        }
        Ok(Created::Session(self.save_new_session(*new, caller).await?))
    }

    /// Creates a session known to be its own, without asking what its item starts: a chat's session (it is the parent's
    /// chat), or an agent's start, whose planning has decided it. `asked` is the source it was asked for earlier, if it was.
    pub(super) async fn create_own_session(
        self: &Arc<Self>,
        request: CreateRequest,
        caller: Caller,
        asked: Option<&CheckoutPlace>,
    ) -> Result<OwnSession> {
        match self.check_request(request, caller, asked)? {
            Checked::Ready(new) => Ok(OwnSession::Created(self.save_new_session(*new, caller).await?)),
            Checked::TrustNeeded(needed) => Ok(OwnSession::TrustNeeded(needed)),
        }
    }

    /// Sends a new session's first prompt to its item's parent's chat. A saved draft goes with the message (its images
    /// too): a new chat session is created from it, an existing one sends them. One left as a new session's is done.
    async fn send_to_parent(
        self: &Arc<Self>,
        asked: &CheckoutPlace,
        parent: super::chats::ParentItem,
        prompt: &FirstPrompt,
    ) -> Result<crate::chat::ChatId> {
        let project = asked.source();
        let its = self.project_of(asked)?.project;
        match prompt {
            FirstPrompt::Given { key: _, text } => {
                self.start_in_parent_chat(
                    project,
                    its,
                    asked,
                    parent,
                    text.clone(),
                    None,
                    None,
                    session::StartedBy::User,
                )
                .await
            }
            FirstPrompt::Saved(draft) => {
                let chat = self
                    .start_in_parent_chat(
                        project,
                        its,
                        asked,
                        parent,
                        draft.text.clone(),
                        Some(draft.key.clone()),
                        None,
                        session::StartedBy::User,
                    )
                    .await?;
                match self.drafts.get(&draft.key).map(|kept| kept.target) {
                    Some(DraftTarget::NewSession { .. }) => self.drop_draft(&draft.key)?,
                    Some(DraftTarget::Session { .. }) | None => {}
                }
                Ok(chat)
            }
        }
    }

    /// Checks a creation request: the draft or target, the project, its trust, and that there's a first prompt. Saves
    /// nothing. Refused when the project isn't the one `asked` was found as, before a wait.
    fn check_request(&self, request: CreateRequest, caller: Caller, asked: Option<&CheckoutPlace>) -> Result<Checked> {
        let (prompt, target, title) = match request {
            CreateRequest::Draft { draft, expected } => {
                let draft = self.drafts.get(&draft).ok_or(RouteError::NoDraft { key: draft })?;
                if draft.target != *expected {
                    return Err(RouteError::WrongState {
                        state: "draft",
                        message: "Session choices changed. Check them before sending again.".into(),
                    });
                }
                // Checked again below: what's at the project's place may have changed since the draft was made.
                let target = match &draft.target {
                    DraftTarget::NewSession {
                        project,
                        checkout,
                        runtime,
                        item,
                        choice,
                        gates,
                    } => super::drafts::TargetRequest::NewSession {
                        project: session::DraftProject::Known(project.clone()),
                        checkout: Some(checkout.clone()),
                        runtime: Some(*runtime),
                        item: item.clone(),
                        choice: Some(choice.clone()),
                        gates: Some(*gates),
                    },
                    DraftTarget::Session { .. } => {
                        return Err(RouteError::WrongState {
                            state: "draft",
                            message: "this draft is a session's already".into(),
                        });
                    }
                };
                (FirstPrompt::Saved(Box::new(draft)), target, None)
            }
            CreateRequest::Direct { target, text, title } => {
                super::drafts::check_text(&text)?;
                let key = self.fresh_key()?;
                (FirstPrompt::Given { key, text }, *target, title)
            }
        };
        if prompt.is_empty() {
            return Err(RouteError::WrongState {
                state: "draft",
                message: "the first prompt is empty".into(),
            });
        }
        let super::drafts::TargetRequest::NewSession {
            project,
            checkout,
            runtime,
            item,
            choice,
            gates,
        } = target
        else {
            return Err(RouteError::WrongState {
                state: "draft",
                message: "a session is created from a new session's target".into(),
            });
        };
        // One look for all that follows: where the project is, and whose the session is from its first save on. One that was
        // moved since a draft was made is at its new place, and its session is that one's.
        let (place, found) = self.target_source(&project, caller)?;
        let place = match asked {
            Some(asked) => place.still(asked.source_repository()?)?,
            None => place,
        };
        if let Some(needed) = self.trust_question_at(&place)? {
            return Ok(Checked::TrustNeeded(needed));
        }
        let super::drafts::NewTarget {
            place,
            found,
            checkout,
            runtime,
            item,
            choice,
            gates,
        } = self.target_at(place, found, checkout, runtime, item, choice, gates)?;
        // The CLI may name a worker for its project: the session is the source's, whose trust is a question of its own.
        let place = match place.relation() {
            Relation::Source => place,
            Relation::Worker { .. } => {
                let source = self.source_place(&place)?;
                if let Some(needed) = self.trust_question_at(&source)? {
                    return Ok(Checked::TrustNeeded(needed));
                }
                source
            }
        };
        let project = place.source().to_path_buf();
        let checkout = match checkout {
            NewCheckout::Worker { name } => {
                self.enter_worker(&project, &name)?;
                let worker =
                    self.checkout_place(&project, found.project, &NewCheckout::Worker { name: name.clone() })?;
                let folder = lock(&self.state).checkout_folder(&worker, found)?;
                let path = worker.checkout().to_path_buf();
                let clone = FolderOnDisk::of(&path).map_err(|e| RouteError::Project {
                    message: format!("can't read {}: {e}", path.display()),
                })?;
                CheckedCheckout::Worker {
                    name,
                    folder,
                    path,
                    clone,
                }
            }
            NewCheckout::Source => CheckedCheckout::Source,
            NewCheckout::NewWorker => CheckedCheckout::NewWorker,
        };
        Ok(Checked::Ready(Box::new(NewSession {
            place,
            found,
            checkout,
            runtime,
            item,
            choice,
            gates,
            title,
            prompt,
        })))
    }

    /// The trust question about `place`, when the user hasn't decided it yet: trust covers a project's workers.
    fn trust_question_at(&self, place: &CheckoutPlace) -> Result<Option<crate::trust::TrustNeeded>> {
        let trust = self
            .place_trust(place)
            .map_err(|e| RouteError::Project { message: e.to_string() })?;
        Ok(self.trust_question_of(&trust)?)
    }

    /// Saves a checked session at its first step with its prompt as its draft, and runs the steps in the background.
    async fn save_new_session(self: &Arc<Self>, new: NewSession, caller: Caller) -> Result<Box<SessionEntry>> {
        let NewSession {
            place,
            found,
            checkout,
            runtime,
            item,
            choice,
            gates,
            title,
            prompt,
        } = new;
        let project = place.source().to_path_buf();
        let now = session::now_ms();
        let key = self.next_key();
        let draft = prompt.of_session(key);
        let title = title
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .or_else(|| item.as_ref().map(|item| item.title.clone()));
        let has_title = title.is_some();
        let needs = |step: Step| match step {
            Step::Title => !has_title,
            Step::Worker => match checkout {
                CheckedCheckout::NewWorker => true,
                CheckedCheckout::Source | CheckedCheckout::Worker { .. } => false,
            },
            Step::Launch | Step::Prompt => true,
        };
        let record = Record {
            key,
            owner: caller.owner(),
            project: project.clone(),
            runtime,
            reviewers: choice.reviewers.clone(),
            gates,
            started_by: caller.started_by(),
            title,
            item,
            placement: Placement::created(checkout.requested(), session::first_step(needs), *choice),
            created_at: now,
            updated_at: now,
            message_at: None,
            model: None,
        };
        let held = self.records.lock_of(key).lock_owned().await;
        place.confirm()?;
        match &checkout {
            // Asked again, and saved before a deletion of the worker can be accepted: looking the item up may have taken a
            // while, and the worker may be in deletion, gone, or another one by now. On disk too, where it may have been
            // removed or replaced by hand: the prompt stays a draft then.
            CheckedCheckout::Worker {
                name,
                folder,
                path,
                clone,
            } => {
                let gone = || RouteError::Project {
                    message: format!("the worker {name} is gone"),
                };
                match FolderOnDisk::of(path) {
                    Ok(there) if there == *clone => {}
                    Ok(_) | Err(_) => return Err(gone()),
                }
                self.join_worker(&project, name, || {
                    let present = lock(&self.state).folder_present(*folder)?;
                    match present {
                        true => self.insert(&record, Some(draft), found),
                        false => Err(gone()),
                    }
                })?
            }
            CheckedCheckout::Source | CheckedCheckout::NewWorker => self.insert(&record, Some(draft), found)?,
        }
        // A project the user started a session in; a chat's own session is no such start.
        match record.owner {
            session::Owner::Standalone => {
                let used = |state: &crate::state::State| match state.session_project(key)? {
                    Some(project) => state.use_project(project, now),
                    None => Ok(()),
                };
                if let Err(e) = used(&lock(&self.state)) {
                    crate::log!("sessions: can't record {} as recent: {e}", project.display());
                }
            }
            session::Owner::Chat { .. } => {}
        }
        crate::log!("session {key}: created in {}", project.display());
        self.spawn_steps(key, None, held);
        Ok(Box::new(self.session_entry(key).ok_or(RouteError::Unknown { key })?))
    }

    /// The user retries a failed run from its failed step.
    pub async fn retry_session(self: &Arc<Self>, key: SessionKey, answers: RetryAnswers) -> Result<()> {
        self.enter_session_worker(key)?;
        let held = self.records.lock_of(key).lock_owned().await;
        self.retry_held(key, answers, held)
    }

    /// Retries a failed run from its failed step, under the session's lock, `held` until its steps end.
    pub(super) fn retry_held(
        self: &Arc<Self>,
        key: SessionKey,
        answers: RetryAnswers,
        held: tokio::sync::OwnedMutexGuard<()>,
    ) -> Result<()> {
        let live = self.session(key).is_some();
        self.transition(key, Event::Retry { live })?;
        self.failed_start_retried(key);
        crate::log!("session {key}: retried");
        self.spawn_steps(key, answers.approve, held);
        Ok(())
    }

    /// Applies a complete model choice (a profile, or one agent's setting changed in it). A live session's pi takes
    /// Main's model, then its level (so pi clamps to the new model), and the record takes the reviewer; titles don't
    /// apply once a session runs. A failed first run saves it for its retry. Refused in any other state. A chat's
    /// session's choice is its chat's too: the chat's next sessions (a rotation's, a resume's) run with it.
    pub async fn choose_model(&self, key: SessionKey, choice: crate::pi::models::ModelChoice) -> Result<()> {
        let _held = self.records.lock_of(key).lock_owned().await;
        let owner = self.record(key)?.owner;
        self.take_choice(key, &choice).await?;
        match owner {
            session::Owner::Chat { chat } => {
                self.keep_chat_models(chat, &crate::chat::models::ChatModels::Own { choice })?;
            }
            session::Owner::Standalone => {}
        }
        Ok(())
    }

    /// The configured default `choice` for a chat's session `key`, as the user chose to follow it: a live session's pi
    /// takes it now, complete (what it leaves unset as a new session there starts, not what pi runs on), and a failed
    /// first run launches its retry with it. A stopped session takes it when it resumes (`launch_in`).
    pub(super) async fn take_default(&self, key: SessionKey, choice: &crate::pi::models::ModelChoice) -> Result<()> {
        let _held = self.records.lock_of(key).lock_owned().await;
        if !self.takes_choice(key) {
            return Ok(());
        }
        let record = self.record(key)?;
        let main = self
            .complete_default(&record, choice)
            .await
            .map_err(|message| RouteError::ModelChange { message })?;
        let complete = crate::pi::models::ModelChoice {
            // A configured name stays one: a retry confirms its provider once pi started.
            model: choice.model.clone().or(main
                .model
                .map(|model| Box::new(crate::pi::models::ModelSelection::Exact(model)))),
            thinking: main.thinking,
            ..choice.clone()
        };
        self.take_choice(key, &complete).await
    }

    /// Whether a model choice changes session `key` now: it's live, or its first run's launch still has a choice. A stopped
    /// session has nothing to change until it resumes.
    pub(super) fn takes_choice(&self, key: SessionKey) -> bool {
        self.live_handle(key).is_some()
            || self
                .records
                .get(key)
                .is_some_and(|record| record.placement.choice().is_some())
    }

    /// The configured default `choice` for a chat's session, complete: its Main model and level as a new session there
    /// starts. Why, when that can't be found out.
    pub(super) async fn complete_default(
        &self,
        record: &Record,
        choice: &crate::pi::models::ModelChoice,
    ) -> std::result::Result<crate::pi::models::MainModel, String> {
        let main = self.resolve_main(record, choice).await.map_err(|e| e.to_string())?;
        self.complete_main(record, main).await.map_err(|e| e.to_string())
    }

    /// Applies `choice` to session `key`, whose lock the caller holds: live, or a failed first run.
    async fn take_choice(&self, key: SessionKey, choice: &crate::pi::models::ModelChoice) -> Result<()> {
        match self.live_handle(key) {
            Some(handle) => {
                let record = self.record(key)?;
                self.apply_main(&record, &handle, choice)
                    .await
                    .map_err(|e| RouteError::ModelChange { message: e.to_string() })?;
                self.keep_reviewers(key, choice.reviewers.clone())?;
                crate::log!("session {key}: its model choice changed");
            }
            None => {
                self.transition(key, Event::Choose(choice.clone()))?;
                crate::log!("session {key}: its first run's model changed");
            }
        }
        Ok(())
    }

    /// A choice's Main model and level for a session: a name is resolved as its launch would (discovering one with
    /// several slashes where the session's models are looked up). What the choice leaves unset stays unset.
    pub(super) async fn resolve_main(
        &self,
        record: &Record,
        choice: &crate::pi::models::ModelChoice,
    ) -> std::result::Result<crate::pi::models::MainModel, LaunchError> {
        let model = match choice.model.as_deref() {
            Some(model) => Some(
                model
                    .resolve(async |pattern| {
                        self.prepare_session(&self.record_place(record)?, record.runtime)
                            .await?
                            .main_model(&self.agent_tokens, pattern)
                            .await
                    })
                    .await?,
            ),
            None => None,
        };
        Ok(crate::pi::models::MainModel {
            model,
            thinking: choice.thinking,
        })
    }

    /// `main` with what it leaves unset as a new session where `record`'s runs would start with. The list is asked only
    /// when something is unset, and kept until a file that decides it changes (`list_models`).
    pub(super) async fn complete_main(
        &self,
        record: &Record,
        main: crate::pi::models::MainModel,
    ) -> std::result::Result<crate::pi::models::MainModel, crate::pi::models::ListError> {
        match (&main.model, main.thinking) {
            (Some(_), Some(_)) => Ok(main),
            (Some(_) | None, Some(_) | None) => {
                let place = self
                    .record_place(record)
                    .map_err(|e| crate::pi::models::ListError::Failed { message: e.to_string() })?;
                let list = self.list_models(&place, record.runtime).await?;
                Ok(list.complete(main))
            }
        }
    }

    /// [`Daemon::complete_main`], leaving unset what the list can't say: the session keeps its own.
    pub(super) async fn complete_or_kept(
        &self,
        record: &Record,
        main: crate::pi::models::MainModel,
    ) -> crate::pi::models::MainModel {
        match self.complete_main(record, main.clone()).await {
            Ok(complete) => complete,
            Err(e) => {
                crate::log!(
                    "session {}: can't ask what pi starts with, keeping its own: {e}",
                    record.key
                );
                main
            }
        }
    }

    /// Sets a choice's Main model and level on a session's running pi, the model first. What the choice leaves unset
    /// stays as pi has it.
    pub(super) async fn apply_main(
        &self,
        record: &Record,
        handle: &SessionHandle,
        choice: &crate::pi::models::ModelChoice,
    ) -> std::result::Result<(), StepError> {
        let main = self.resolve_main(record, choice).await.map_err(StepError::from)?;
        if let Some(model) = main.model {
            Self::first_command(handle, ViewCommand::SetModel(model)).await?;
        }
        if let Some(level) = main.thinking {
            Self::first_command(handle, ViewCommand::SetThinking(level)).await?;
        }
        Ok(())
    }

    /// The gates a session's workflow follows, read live: its own, or its chat's for a chat's session.
    pub fn session_gates(&self, key: SessionKey) -> Option<crate::session::gates::Gates> {
        let record = self.records.get(key)?;
        match record.owner {
            session::Owner::Standalone => Some(record.gates),
            session::Owner::Chat { .. } => match self.chat_of_session(key) {
                Ok(chat) => Some(self.chat_session_gates(&chat)),
                Err(e) => {
                    crate::log!("session {key}: can't read its chat's gates: {e}");
                    None
                }
            },
        }
    }

    /// Changes a session's gates, live or stopped: the user's alone, never asked for over a session's channel. A
    /// chat's session follows its chat's, so it's refused: change the chat's.
    pub async fn set_gates(&self, key: SessionKey, gates: crate::session::gates::Gates) -> Result<()> {
        let _held = self.records.lock_of(key).lock_owned().await;
        let record = self.record(key)?;
        match record.owner {
            session::Owner::Standalone => {}
            session::Owner::Chat { .. } => {
                return Err(RouteError::WrongState {
                    state: "chat",
                    message: "a chat's session follows its chat's gates: change the chat's".into(),
                });
            }
        }
        self.update(key, |record| {
            let changed = record.gates != gates;
            record.gates = gates;
            changed
        })?;
        crate::log!("session {key}: gates changed");
        Ok(())
    }

    /// Keeps `reviewers` as the session's, for its next review.
    pub(super) fn keep_reviewers(&self, key: SessionKey, reviewers: crate::pi::models::Reviewers) -> Result<()> {
        self.update(key, |record| {
            let changed = record.reviewers != reviewers;
            record.reviewers = reviewers;
            changed
        })?;
        Ok(())
    }

    pub async fn set_reviewers(&self, key: SessionKey, reviewers: crate::pi::models::Reviewers) -> Result<()> {
        let _held = self.records.lock_of(key).lock_owned().await;
        if self.session(key).is_none() {
            return Err(RouteError::WrongState {
                state: "stopped",
                message: "no live session".into(),
            });
        }
        self.update(key, |record| {
            record.reviewers = reviewers;
            true
        })?;
        Ok(())
    }

    /// Resumes a stopped session: pi launches on its file. The apps resume only in projects under the roots.
    pub async fn resume_session(self: &Arc<Self>, key: SessionKey, caller: Caller) -> Result<()> {
        self.enter_session_worker(key)?;
        let held = self.records.lock_of(key).lock_owned().await;
        let record = self.record(key)?;
        match self.record_place(&record) {
            Ok(place) => self.under_roots(place, caller)?,
            // The launch finds a worker that's gone, and archives its session.
            Err(PlaceRefusal::Gone { .. }) if record.placement.worker_name().is_some() => {
                self.under_roots(self.record_source(&record)?, caller)?
            }
            Err(refusal) => return Err(refusal.into()),
        };
        if let Some(file) = record.placement.file()
            && let Some(live) = self.live_with_file(&file.to_string_lossy(), key)
        {
            return Err(RouteError::FileInUse { session: live.key });
        }
        self.transition(key, Event::Resume)?;
        crate::log!("session {key}: resuming");
        self.spawn_steps(key, None, held);
        Ok(())
    }

    /// Resumes a pi session file no record has: a stopped record for it in `runtime` first, then the resume.
    pub async fn resume_file(
        self: &Arc<Self>,
        project: &CheckoutPlace,
        file: &Path,
        runtime: SessionRuntime,
        caller: Caller,
    ) -> Result<SessionKey> {
        let found = self.project_of(project)?;
        let project = project.source().to_path_buf();
        self.refuse_chat_file(file)?;
        if let Some(record) = self.records.with_file(file) {
            self.resume_session(record.key, caller).await?;
            return Ok(record.key);
        }
        if let Some(live) = self.live_with_file(&file.to_string_lossy(), 0) {
            return Err(RouteError::FileInUse { session: live.key });
        }
        let summary = crate::pi::sessions::summarize(file, 0).ok_or_else(|| RouteError::NotASessionFile {
            path: file.to_path_buf(),
        })?;
        let stopped = Lifecycle::Stopped {
            file: file.to_path_buf(),
        };
        // The file only says where its pi ran: the worker may be gone, and something else in its place.
        let placement = match self.file_checkout(&project, &summary.cwd)?.relation() {
            Relation::Source => Placement::Source { lifecycle: stopped },
            Relation::Worker { name, .. } => {
                self.existing_worker(&project, None, name)?;
                Placement::Worker {
                    worker: WorkerPlacement::Active {
                        name: name.clone(),
                        lifecycle: stopped,
                    },
                }
            }
        };
        let gates = self.session_defaults(&project)?.gates;
        let now = session::now_ms();
        let record = Record {
            key: self.next_key(),
            owner: session::Owner::Standalone,
            project,
            runtime,
            reviewers: Default::default(),
            gates,
            started_by: session::StartedBy::User,
            title: summary.title(),
            item: None,
            placement,
            created_at: now,
            updated_at: now,
            message_at: None,
            model: None,
        };
        let key = record.key;
        match record.placement.worker_name().map(str::to_string) {
            Some(name) => self.join_worker(&record.project, &name, || self.insert(&record, None, found))?,
            None => self.insert(&record, None, found)?,
        }
        self.resume_session(key, caller).await?;
        Ok(key)
    }

    /// What a client joining `checkout` (the source or a worker, canonical) finds there: the live session that changed
    /// last, else a run in progress there (a session starting, or resuming: a daemon restart resumes every session that
    /// was live), else nothing.
    pub fn joinable_in(&self, checkout: &Path) -> Joinable {
        // A chat's session is the chat's: an attach in its checkout never lands there.
        let records = self.records.standalone();
        let latest = |records: Vec<&Record>| records.into_iter().max_by_key(|r| (r.updated_at, r.key)).map(|r| r.key);
        let here: Vec<&Record> = records
            .iter()
            .filter(|r| r.workspace().as_deref() == Some(checkout))
            .collect();
        let live = here.iter().copied().filter(|r| self.session(r.key).is_some()).collect();
        if let Some(handle) = latest(live).and_then(|key| self.session(key)) {
            return Joinable::Live(handle);
        }
        let starting = here
            .iter()
            .copied()
            .filter(|r| matches!(r.placement.lifecycle(), Some(Lifecycle::Creating { .. })))
            .collect();
        match latest(starting) {
            Some(key) => Joinable::Starting(key),
            None => Joinable::Nothing,
        }
    }

    /// The live session on pi's `file` in `project`, for a client moving to that conversation: a live one as it is, a
    /// stopped one resumed first, or a pi file of the project no record has resumed as a new session in `runtime` (the runtime
    /// of the session the client moves from: pi's own new conversation there made the file). Waits for a resume.
    pub async fn join_file(
        self: &Arc<Self>,
        project: &Path,
        file: &Path,
        runtime: SessionRuntime,
    ) -> std::result::Result<SessionHandle, JoinError> {
        self.refuse_chat_file(file)?;
        let key = match self.records.with_file(file) {
            Some(record) => {
                if let Some(handle) = self.session(record.key) {
                    return Ok(handle);
                }
                match record.placement.lifecycle() {
                    // Resuming already: wait for it.
                    Some(Lifecycle::Creating { .. }) => {}
                    Some(Lifecycle::Live { .. } | Lifecycle::Failed { .. } | Lifecycle::Stopped { .. }) | None => {
                        self.resume_session(record.key, Caller::Cli).await?;
                    }
                }
                record.key
            }
            None => {
                let project = CheckoutPlace::kept_source(project).map_err(RouteError::from)?;
                self.resume_file(&project, file, runtime, Caller::Cli).await?
            }
        };
        self.await_live(key).await
    }

    /// Waits until session `key` is live (its pi's handle) or its run fails.
    pub async fn await_live(&self, key: SessionKey) -> std::result::Result<SessionHandle, JoinError> {
        let mut changed = self.list_changed.subscribe();
        let since = tokio::time::Instant::now();
        loop {
            let record = self.record(key)?;
            let deadline = since + live_within(record.placement.lifecycle());
            match record.placement.lifecycle() {
                Some(Lifecycle::Live { .. }) => {
                    if let Some(handle) = self.session(key) {
                        return Ok(handle);
                    }
                }
                Some(Lifecycle::Creating { .. }) => {}
                Some(Lifecycle::Failed { error, .. }) => return Err(JoinError::Failed(Box::new(error.clone()))),
                Some(Lifecycle::Stopped { .. }) | None => {
                    return Err(JoinError::NotRunning {
                        state: record.placement.name(),
                    });
                }
            }
            match tokio::time::timeout_at(deadline, changed.recv()).await {
                Ok(Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) | Err(_) => return Err(JoinError::TimedOut),
            }
        }
    }

    /// Discards a draft or a failed first run, or cancels a failed resume. A worker it created stays: deleting it is
    /// the worker's deletion.
    pub async fn discard_session(&self, key: SessionKey) -> Result<()> {
        let _held = self.records.lock_of(key).lock_owned().await;
        match self.transition(key, Event::Discard)? {
            Some(_) => {
                self.failed_start_over(key);
                crate::log!("session {key}: kept on its file")
            }
            None => crate::log!("session {key}: discarded"),
        }
        Ok(())
    }

    /// Deletes a session for good: its record, its draft, and pi's file. Not while pi runs or its steps do.
    pub async fn delete_session(self: &Arc<Self>, key: SessionKey) -> Result<()> {
        let _held = self.records.lock_of(key).lock_owned().await;
        let record = self.record(key)?;
        let refuse = |state: &'static str| RouteError::WrongState {
            state,
            message: format!("a {state} session can't be deleted: stop it first"),
        };
        match &record.placement {
            Placement::Source {
                lifecycle: Lifecycle::Live { .. } | Lifecycle::Creating { .. },
            }
            | Placement::Worker {
                worker:
                    WorkerPlacement::Active {
                        lifecycle: Lifecycle::Live { .. } | Lifecycle::Creating { .. },
                        ..
                    }
                    | WorkerPlacement::Pending {
                        status: PendingWorkerStatus::Creating { .. },
                        ..
                    },
            } => return Err(refuse(record.placement.name())),
            Placement::Source {
                lifecycle: Lifecycle::Failed { .. } | Lifecycle::Stopped { .. },
            }
            | Placement::Worker {
                worker:
                    WorkerPlacement::Active {
                        lifecycle: Lifecycle::Failed { .. } | Lifecycle::Stopped { .. },
                        ..
                    }
                    | WorkerPlacement::Pending {
                        status: PendingWorkerStatus::Failed { .. },
                        ..
                    }
                    | WorkerPlacement::Archived { .. },
            } => {}
        }
        if self.session(key).is_some() {
            return Err(refuse("live"));
        }
        if let Some(file) = record.placement.file() {
            self.remove_pi_file(file, Deleting::Session(key))?;
        }
        self.forget(key)?;
        crate::log!("session {key}: deleted");
        self.merge_queue_agents_gone();
        Ok(())
    }

    /// Deletes a pi session file no record has, from a project's History.
    pub async fn delete_file(&self, project: &CheckoutPlace, file: &Path) -> Result<()> {
        let project = project.source();
        let not_one = || RouteError::NotASessionFile {
            path: file.to_path_buf(),
        };
        let file = std::fs::canonicalize(file).map_err(|_| not_one())?;
        if let Some(live) = self.live_with_file(&file.to_string_lossy(), 0) {
            return Err(RouteError::FileInUse { session: live.key });
        }
        if !self.is_project_session_file(project, &file).await {
            return Err(not_one());
        }
        // Whoever has it, by any of its paths. Right before it's removed: looking at the folder took a while.
        match self.pi_file_holder(&file, Deleting::File)? {
            Some(Holder::Session(session)) => return Err(RouteError::Recorded { session }),
            Some(Holder::Chat(chat)) => return Err(RouteError::ChatFile { chat }),
            None => {}
        }
        // Before it's gone: pi may have named it another way.
        let left = lock(&self.state).conversations_in(&file)?;
        self.remove_pi_file(&file, Deleting::File)?;
        lock(&self.state).forget_left(&left)?;
        crate::log!("pi session file deleted from {}", project.display());
        Ok(())
    }

    /// Waits for the route lock of every session of `keys`, which are in their order: a step running there ends first, and no
    /// step starts until the guards drop. A worker deletion holds its sessions' while it stops the pis and moves the folder
    /// aside, and again for `archive_worker_sessions` once its files are gone; in between, nothing launches in a worker in
    /// deletion (`enter_worker`, the launch step).
    pub(super) async fn hold_sessions(&self, keys: Vec<SessionKey>) -> HeldSessions {
        let mut held = Vec::with_capacity(keys.len());
        for key in keys {
            held.push((key, self.records.lock_of(key).lock_owned().await));
        }
        HeldSessions(held)
    }

    /// Applies a deleted worker to its sessions, those of `there` whose locks are `held` (`CheckoutDeleted`), or deletes the
    /// ones its confirmation listed with their pi files. One that runs again, in another folder, is left alone. Each is tried;
    /// the first error is the answer, and doing it again goes on with what's left.
    pub(super) fn archive_worker_sessions(
        &self,
        deletion: &WorkerDeletion,
        there: &[SessionKey],
        held: HeldSessions,
    ) -> Result<()> {
        let name = &deletion.name;
        let mut failed = None;
        for (key, _guard) in held.0 {
            if !there.contains(&key) || self.session(key).is_some() {
                continue;
            }
            let Some(record) = self.records.get(key) else { continue };
            // A chat's session keeps its conversation: the chat goes to History with it (`retire_chat`).
            // So does one that went on in another conversation since it was listed: nobody agreed to lose that.
            let fate = match record.owner {
                session::Owner::Standalone => deletion.sessions_end(key, record.placement.file()),
                session::Owner::Chat { .. } => WorkerSessions::Archive,
            };
            let outcome = match fate {
                WorkerSessions::Archive => match record.placement {
                    Placement::Worker {
                        worker: WorkerPlacement::Archived { .. },
                    } => Ok(()),
                    Placement::Worker { .. } | Placement::Source { .. } => {
                        self.transition(key, Event::CheckoutDeleted).map(|after| match after {
                            Some(_) => crate::log!("session {key}: archived: its worker {name} was deleted"),
                            None => crate::log!("session {key}: removed with its worker {name}"),
                        })
                    }
                },
                WorkerSessions::Delete => {
                    let file = record.placement.file();
                    file.map_or(Ok(()), |file| self.remove_pi_file(file, Deleting::Session(key)))
                        .and_then(|()| self.forget(key))
                        .map(|()| crate::log!("session {key}: deleted with its worker {name}"))
                }
            };
            if let Err(e) = outcome {
                crate::log!("session {key}: {e}");
                failed.get_or_insert(e);
            }
        }
        failed.map_or(Ok(()), Err)
    }

    /// Renames a session in any state; a live one's pi gets the name too.
    pub async fn rename_session(&self, key: SessionKey, title: &str) -> Result<()> {
        let title = title.trim();
        if title.is_empty() {
            return Err(RouteError::WrongState {
                state: "any",
                message: "a title can't be empty".into(),
            });
        }
        self.update(key, |record| {
            record.title = Some(title.to_string());
            true
        })?;
        if let Some(handle) = self.session(key) {
            let (reply, rx) = tokio::sync::oneshot::channel();
            let command = SessionCmd::View {
                watcher: 0,
                command: ViewCommand::Rename {
                    name: title.to_string(),
                },
                reply,
            };
            if handle.tx.send(command).is_ok() {
                let _ = rx.await;
            }
        }
        Ok(())
    }

    /// pi's session file, name, or model changed in a session's live pi: the record follows. The model is only ever
    /// one pi was launched with or told to use (every launch passes the record's), so the record keeps the session's
    /// own choice.
    pub(super) fn pi_identity(&self, key: SessionKey, identity: Identity) {
        if let Some(file) = identity.file
            && let Some(record) = self.records.get(key)
            && record.placement.file() != Some(&file)
        {
            match record.placement.lifecycle() {
                // The launch step records the file pi named; later switches move the session with it.
                Some(Lifecycle::Live { .. }) | Some(Lifecycle::Creating { step: Step::Prompt, .. }) => {
                    if let Err(e) = self.transition(key, Event::FileChanged { file }) {
                        crate::log!("session {key}: can't save pi's file: {e}");
                    }
                }
                Some(Lifecycle::Creating { .. } | Lifecycle::Failed { .. } | Lifecycle::Stopped { .. }) | None => {}
            }
        }
        if let Some(name) = identity.name {
            let saved = self.update(key, |record| {
                let changed = record.title.as_deref() != Some(&name);
                record.title = Some(name);
                changed
            });
            match saved {
                Ok(_) | Err(RouteError::Unknown { .. }) => {}
                Err(e) => crate::log!("session {key}: can't save pi's name: {e}"),
            }
        }
        if let Some(at) = identity.message_at {
            if let Some(file) = self.records.get(key).and_then(|r| r.placement.file().cloned()) {
                self.search.changed(file);
            }
            // It follows the conversation on screen: after `switch_session` to an older file, its newest message is
            // older, and that's the conversation's last activity now.
            let saved = self.update(key, |record| {
                let changed = record.message_at != Some(at);
                record.message_at = Some(at);
                changed
            });
            match saved {
                Ok(_) | Err(RouteError::Unknown { .. }) => {}
                Err(e) => crate::log!("session {key}: can't save its last message's time: {e}"),
            }
        }
        if let Some(model) = identity.model {
            let saved = self.update(key, |record| {
                let changed = record.model.as_ref() != Some(&model);
                record.model = Some(model);
                changed
            });
            match saved {
                Ok(_) | Err(RouteError::Unknown { .. }) => {}
                Err(e) => crate::log!("session {key}: can't save its model: {e}"),
            }
        }
    }

    /// A session's pi ended: a live session stops; a run in progress fails at its launch. Ended by the daemon's shutdown,
    /// the record stays as it was, so the next start resumes a live session (`Placement::at_start`); so does a live
    /// session whose pi exited by itself once the shutdown began, and one that exited just before it
    /// (`keep_shutdown_exits`). Ended for a restart, a live session goes straight to resuming on its file (a
    /// reconnecting client finds it starting), and its steps run now.
    pub(super) fn pi_ended(self: &Arc<Self>, key: SessionKey, end: session::PiEnd) {
        use session::{PiEnd, StopReason};
        let mut exits = lock(&self.exits);
        let Some(record) = self.records.get(key) else { return };
        let after = match (end, record.placement.lifecycle()) {
            (PiEnd::Stopped(StopReason::DaemonShutdown), _) => return,
            (_, Some(Lifecycle::Failed { .. } | Lifecycle::Stopped { .. }) | None) => return,
            (PiEnd::Stopped(StopReason::Restart), Some(Lifecycle::Live { .. })) => AfterEnd::Resume,
            // Its launch step starts it again: the run goes on.
            (PiEnd::Stopped(StopReason::GivenUp), Some(Lifecycle::Creating { .. })) => return,
            // It ended with the daemon: interrupted, as the next start finds it.
            (PiEnd::Exited, Some(Lifecycle::Creating { .. })) if exits.shutting_down() => return,
            // A run in progress fails at its launch, whatever ended it.
            (
                PiEnd::Stopped(StopReason::Requested | StopReason::Restart) | PiEnd::Exited,
                Some(Lifecycle::Creating { .. }),
            )
            | (PiEnd::Stopped(StopReason::Requested | StopReason::GivenUp), Some(Lifecycle::Live { .. })) => {
                AfterEnd::Stop
            }
            (PiEnd::Exited, Some(Lifecycle::Live { file })) => {
                match exits.exited(key, file.clone(), std::time::Instant::now()) {
                    ExitFate::Stop => AfterEnd::Stop,
                    ExitFate::Keep => {
                        crate::log!("session {key}: ended with the daemon's shutdown; resumes at the next start");
                        return;
                    }
                }
            }
        };
        match end {
            PiEnd::Exited => {}
            PiEnd::Stopped(_) => exits.forget(key),
        }
        let event = match after {
            AfterEnd::Stop => Event::PiEnded(end),
            AfterEnd::Resume => Event::PiRestarting,
        };
        if let Err(e) = self.transition(key, event) {
            crate::log!("session {key}: can't record its stop: {e}");
            return;
        }
        drop(exits);
        match after {
            // A child whose pi exited by itself during a run failed. (A daemon shutdown or a restart isn't an end.)
            AfterEnd::Stop => {
                let exited = match (end, record.placement.lifecycle()) {
                    (PiEnd::Exited, Some(Lifecycle::Live { .. })) => true,
                    // A failed launch tells its parent through its failure.
                    (PiEnd::Exited, Some(Lifecycle::Creating { .. } | Lifecycle::Failed { .. }))
                    | (PiEnd::Exited, Some(Lifecycle::Stopped { .. }) | None)
                    | (PiEnd::Stopped(_), _) => false,
                };
                if exited {
                    self.notify_exit(key, SHUTDOWN_WINDOW);
                }
                self.child_stopped(key, exited);
                // A run in progress failed with its pi.
                self.start_failed(key);
            }
            AfterEnd::Resume => {
                crate::log!("session {key}: resuming after its restart");
                let daemon = self.clone();
                tokio::spawn(async move {
                    let held = daemon.records.lock_of(key).lock_owned().await;
                    daemon.spawn_steps(key, None, held);
                });
            }
        }
    }

    /// Runs the session's steps in the background, holding its lock until they end. `approve` answers a new worker's
    /// protected files.
    fn spawn_steps(self: &Arc<Self>, key: SessionKey, approve: Option<Sha>, held: tokio::sync::OwnedMutexGuard<()>) {
        let daemon = self.clone();
        tokio::spawn(async move {
            if let Err(e) = daemon.run_steps(key, approve).await {
                crate::log!("session {key}: its steps stopped: {e}");
            }
            drop(held);
        });
    }

    /// The step a session's run is at, and whether it's a first run; `None` when no step runs.
    fn running_step(record: &Record) -> Option<(Step, bool)> {
        match &record.placement {
            Placement::Worker {
                worker:
                    WorkerPlacement::Pending {
                        status: PendingWorkerStatus::Creating { step },
                        ..
                    },
            } => Some((*step, true)),
            Placement::Source { .. } | Placement::Worker { .. } => match record.placement.lifecycle() {
                Some(Lifecycle::Creating { run, step }) => Some((*step, matches!(run, Run::First { .. }))),
                Some(Lifecycle::Live { .. } | Lifecycle::Failed { .. } | Lifecycle::Stopped { .. }) | None => None,
            },
        }
    }

    /// The run's step failed with `error`: the session is failed at it, and whoever handles that hears it. While the
    /// daemon shuts down it stays as it is instead: the next start finds it interrupted.
    fn step_failed(self: &Arc<Self>, key: SessionKey, error: StepError) -> Result<()> {
        if self.shutting_down() {
            return Ok(());
        }
        self.transition(key, Event::StepFailed(error))?;
        self.start_failed(key);
        Ok(())
    }

    /// The launch session `key` is at ended because its folder isn't the one that was checked.
    pub(super) fn launch_refused(self: &Arc<Self>, key: SessionKey, refusal: LaunchError) {
        let launching = self
            .records
            .get(key)
            .is_some_and(|record| match record.placement.lifecycle() {
                Some(Lifecycle::Creating { step: Step::Launch, .. }) => true,
                Some(
                    Lifecycle::Creating { .. }
                    | Lifecycle::Live { .. }
                    | Lifecycle::Failed { .. }
                    | Lifecycle::Stopped { .. },
                )
                | None => false,
            });
        if launching && let Err(e) = self.step_failed(key, refusal.into()) {
            crate::log!("session {key}: can't record why its launch failed: {e}");
        }
    }

    /// Runs the session's steps from its current one until it's live or a step fails.
    async fn run_steps(self: &Arc<Self>, key: SessionKey, mut approve: Option<Sha>) -> Result<()> {
        // A failed first prompt can leave pi alive. A retry reuses that pi, so launch arguments
        // alone cannot apply the choice the user saved while the step was failed.
        let first = self.record(key)?;
        if let Some((step, true)) = Self::running_step(&first)
            && let Some(choice) = first.placement.choice()
            && let Some(handle) = self.session(key)
        {
            let apply = self.apply_main(&first, &handle, choice);
            if let Err(error) = tokio::time::timeout(PROMPT_TIMEOUT, apply)
                .await
                .unwrap_or(Err(StepError::TimedOut {
                    step,
                    after_secs: PROMPT_TIMEOUT.as_secs(),
                }))
            {
                return self.step_failed(key, error);
            }
        }
        loop {
            let record = self.record(key)?;
            let Some((step, first_run)) = Self::running_step(&record) else {
                return Ok(());
            };
            crate::log!("session {key}: {} step", step.name());
            let outcome = self.run_step(&record, step, approve.take()).await;
            let record = self.record(key)?;
            let next = || match first_run {
                true => session::following_step(step, |s| record.needs(s)),
                false => None,
            };
            let event = match outcome {
                Ok(Done::Step) => Event::StepDone { next: next() },
                Ok(Done::Launched { file }) => Event::Launched { file, next: next() },
                Ok(Done::WorkerCreated { name }) => {
                    let event = Event::WorkerCreated {
                        name: name.clone(),
                        next: next().unwrap_or(Step::Launch),
                    };
                    match self.join_worker(&record.project, &name, || self.transition(key, event)) {
                        Ok(_) => continue,
                        // Someone deletes the worker already: the session still waits for one, with its prompt.
                        Err(RouteError::WrongState { message, .. }) => {
                            let refusal = WorkerRefusal::Failed { message };
                            return self.step_failed(key, StepError::Worker { refusal });
                        }
                        Err(e) => return Err(e),
                    }
                }
                Ok(Done::CheckoutGone) => {
                    crate::log!("session {key}: its worker is gone");
                    Event::CheckoutDeleted
                }
                Err(error) => {
                    crate::log!("session {key}: {} step failed: {error}", step.name());
                    return self.step_failed(key, error);
                }
            };
            match self.transition(key, event)? {
                Some(record) => match Self::running_step(&record) {
                    Some(_) => {}
                    None => {
                        match record.placement.lifecycle() {
                            Some(Lifecycle::Live { .. }) => {
                                // The prompt is sent: the draft is done.
                                if first_run && let Some(draft) = self.drafts.of_session(key) {
                                    self.drop_draft(&draft.key)?;
                                }
                                self.failed_start_over(key);
                                crate::log!("session {key}: live");
                                // Messages that waited for it (it may have resumed to take them).
                                self.messages_live(key);
                            }
                            Some(Lifecycle::Creating { .. } | Lifecycle::Failed { .. } | Lifecycle::Stopped { .. })
                            | None => {}
                        }
                        return Ok(());
                    }
                },
                None => return Ok(()),
            }
        }
    }

    async fn run_step(
        self: &Arc<Self>,
        record: &Record,
        step: Step,
        approve: Option<Sha>,
    ) -> std::result::Result<Done, StepError> {
        let timed = |after: Duration| StepError::TimedOut {
            step,
            after_secs: after.as_secs(),
        };
        match step {
            // Renamed while it waited (a failed title fixed by hand): nothing to make.
            Step::Title if record.title.is_some() => Ok(Done::Step),
            Step::Title => self.title_step(record).await.map(|()| Done::Step),
            Step::Worker => {
                let (phase, phases) = tokio::sync::watch::channel(WorkerPhase::Waiting);
                let done = within_counted_time(
                    WORKER_TIMEOUT,
                    self.worker_step(record, approve, phase),
                    phases,
                    |phase| match phase {
                        WorkerPhase::Local => true,
                        WorkerPhase::Waiting | WorkerPhase::Remote { .. } => false,
                    },
                    |phase| self.show_retry(record.key, phase),
                )
                .await;
                self.set_retry(record.key, None);
                done.unwrap_or(Err(timed(WORKER_TIMEOUT)))
            }
            Step::Launch => {
                // A model's lookup may come before pi.
                let limit = LAUNCH_TIMEOUT + self.integrations.fnox_waits(2);
                let (phase, phases) = tokio::sync::watch::channel(LaunchPhase::Starting);
                within_counted_time(limit, self.launch_step(record, phase), phases, launch_counts, |_| {})
                    .await
                    .unwrap_or(Err(timed(limit)))
            }
            Step::Prompt => {
                let first = Self::running_step(record).is_some_and(|(_, first)| first);
                if first {
                    lock(&self.first_runs).insert(record.key);
                }
                let prompted = tokio::time::timeout(PROMPT_TIMEOUT, self.prompt_step(record))
                    .await
                    .unwrap_or(Err(timed(PROMPT_TIMEOUT)));
                if prompted.is_err() {
                    lock(&self.first_runs).remove(&record.key);
                }
                prompted.map(|()| Done::Step)
            }
        }
    }

    /// Shows a worker's creation trying its remote again, for as long as it does.
    fn show_retry(&self, key: SessionKey, phase: &WorkerPhase) {
        self.set_retry(
            key,
            match phase {
                WorkerPhase::Waiting | WorkerPhase::Local => None,
                WorkerPhase::Remote { retry } => retry.clone(),
            },
        );
    }

    fn set_retry(&self, key: SessionKey, retry: Option<RemoteRetry>) {
        let mut retrying = lock(&self.records.retrying);
        let before = match retry.clone() {
            Some(retry) => retrying.insert(key, retry),
            None => retrying.remove(&key),
        };
        drop(retrying);
        if before != retry {
            let _ = self.list_changed.send(());
        }
    }

    /// The title from the draft, made in the project's source checkout in the session's runtime.
    async fn title_step(&self, record: &Record) -> std::result::Result<(), StepError> {
        let prompt = self
            .drafts
            .of_session(record.key)
            .map(|d| d.text.written())
            .unwrap_or_default();
        // A prompt of images only has nothing to title: the title model takes text.
        let title = match prompt.trim().is_empty() {
            true => crate::pi::title::Title::named("Images"),
            false => self
                .title(
                    &self
                        .record_source(record)
                        .map_err(|e| StepError::title(e.to_string()))?,
                    record.runtime,
                    &prompt,
                    record.placement.choice().and_then(|c| c.titles.as_deref()),
                )
                .await
                .map_err(StepError::from)?,
        };
        // A title given meanwhile (a rename) wins.
        self.update(record.key, |current| {
            let unset = current.title.is_none();
            if unset {
                current.title = Some(title.as_str().to_string());
            }
            unset
        })
        .map(drop)
        .map_err(|e| StepError::title(e.to_string()))
    }

    /// A new worker, named from the tracker item or the title. `phase` gets what its creation is doing.
    async fn worker_step(
        &self,
        record: &Record,
        approve: Option<Sha>,
        phase: tokio::sync::watch::Sender<WorkerPhase>,
    ) -> std::result::Result<Done, StepError> {
        let failed = |message: String| StepError::Worker {
            refusal: WorkerRefusal::Failed { message },
        };
        // The session kept its source's path: a worker made where another project's checkout is would be that one's.
        let source = self
            .record_source_with_workers(record)
            .map_err(|e| failed(e.to_string()))?;
        let naming = match (&record.item, &record.title) {
            (
                Some(TrackerItem {
                    reference: Some(reference),
                    title,
                    ..
                }),
                _,
            ) => Naming::Item { reference, title },
            (
                Some(TrackerItem {
                    reference: None, title, ..
                }),
                _,
            )
            | (None, Some(title)) => Naming::Title(title),
            (None, None) => return Err(failed("the session has no title to name its worker with".into())),
        };
        let slug = self
            .new_worker_name(&record.project, &naming)
            .map_err(|e| failed(e.to_string()))?;
        let request = crate::project::CreateRequest {
            source: record.project.clone(),
            name: slug.as_str().to_string(),
            label: record.title.clone(),
            item_id: record.item.as_ref().map(|item| item.id.to_string()),
            update: match approve {
                Some(target) => ProtectedFilesAnswer::Approve { target },
                None => ProtectedFilesAnswer::Ask,
            },
        };
        let worker = self
            .create_worker(&source, request, phase)
            .await
            .map_err(|refusal| StepError::Worker { refusal })?;
        let name = worker
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| failed(format!("{} has no name", worker.path.display())))?;
        Ok(Done::WorkerCreated { name })
    }

    /// pi in the session's checkout: new for a first run, on its file for a resume (or a first run pi saved). Done once
    /// pi names its session file.
    async fn launch_step(
        self: &Arc<Self>,
        record: &Record,
        phase: tokio::sync::watch::Sender<LaunchPhase>,
    ) -> std::result::Result<Done, StepError> {
        let Some(Lifecycle::Creating { run, .. }) = record.placement.lifecycle() else {
            return Err(StepError::launch("the session isn't launching"));
        };
        // Its deletion may have been accepted since the run began: the user ended it, so no one is told it failed. Before
        // its folder is looked at: it may be moved aside already, and the deletion decides what becomes of the session.
        match self.place_deletion(record) {
            Some(DeletionState::Deleting | DeletionState::Clearing | DeletionState::NotCleared { .. }) => {
                return Err(StepError::Stopped);
            }
            Some(DeletionState::Failed { .. }) | None => {}
        }
        // Whose checkout is there now decides whose trust and settings it would run with: only its own project's.
        let place = match (record.workspace(), self.record_place(record)) {
            (Some(_), Ok(place)) => place,
            // A prompt it hasn't sent stays with it, to be read or copied: removed with it, it would be lost.
            (Some(_), Err(PlaceRefusal::Gone { .. })) if run.file().is_none() && self.has_unsent(record.key) => {
                return Err(StepError::launch(WORKER_GONE));
            }
            // Its project isn't at its place either: the user may have moved both (`project_moves`), so nothing is archived.
            (Some(_), Err(refusal @ PlaceRefusal::Gone { .. })) if !self.source_at_home(record) => {
                return Err(StepError::launch(format!(
                    "{refusal}. If you moved the project, run `piton project move` on this Mac"
                )));
            }
            (Some(_), Err(PlaceRefusal::Gone { .. })) | (None, _) => return Ok(Done::CheckoutGone),
            (Some(_), Err(refusal)) => return Err(LaunchError::from(refusal).into()),
        };
        // pi works in the folder its file names, wherever it's started.
        if let Some(file) = run.file() {
            use crate::pi::sessions::{NamedFolder, named_folder};
            match named_folder(file) {
                NamedFolder::Folder(folder) if place.is_at(&folder) => {}
                NamedFolder::Unwritten | NamedFolder::Unnamed => {}
                NamedFolder::Folder(folder) => {
                    return Err(StepError::launch(format!(
                        "this conversation's file belongs to {}, not to {}",
                        folder.display(),
                        place.checkout().display()
                    )));
                }
                NamedFolder::Unreadable => {
                    return Err(StepError::launch(format!(
                        "can't read which folder this conversation belongs to: {}",
                        file.display()
                    )));
                }
            }
        }
        // Before an agent works there.
        self.remember_address(&place);
        // By the place that was found: a project that was moved has another source than its session's record.
        if let Relation::Worker { source, name } = place.relation() {
            let kept = self.join_worker(source, name, || self.keep_folder(record, &place));
            match kept {
                Ok(()) => {}
                // Its deletion was accepted since it was asked above.
                Err(RouteError::WrongState { .. }) => return Err(StepError::Stopped),
                Err(e) => return Err(StepError::launch(e.to_string())),
            }
        }
        let handle = self
            .integrations
            .fnox_daemon
            .read(|reading| self.start_pi(record, run, &place, reading))
            .await?;
        // pi names itself and its file in its first `get_state`, which the session task asks for at start. A resumed one's file
        // is known before, but only then has pi loaded.
        if run.file().is_some() {
            phase.send_replace(LaunchPhase::Loading);
        }
        let deadline = tokio::time::Instant::now() + loading_limit(run);
        loop {
            let named = handle.snapshot();
            if let (Some(file), Some(_)) = (named.file, named.id) {
                // pi loaded its project files by now. The steps' own first prompt comes after this.
                if let Err(refusal) = Self::still_stands(record, &handle) {
                    handle.stop(StopReason::GivenUp).await;
                    return Err(refusal.into());
                }
                self.ask_agreements(record.key, &place);
                return Ok(Done::Launched { file: file.into() });
            }
            if handle.tx.is_closed() {
                // The process that was to become pi ends when it finds another folder than was checked.
                let ended = match Self::still_stands(record, &handle) {
                    Ok(()) => StepError::launch("pi ended before it named its session file"),
                    Err(refusal) => refusal.into(),
                };
                return Err(Self::unless_stopped(&handle, ended));
            }
            if tokio::time::Instant::now() >= deadline {
                return match (run, run.file()) {
                    // A resumed one may take long, when the daemon starts many at once: it goes on, and is looked at as soon as
                    // it has loaded.
                    (Run::Resume { .. }, Some(file)) => {
                        let (daemon, record, place) = (self.clone(), record.clone(), place.clone());
                        tokio::spawn(async move {
                            if Self::look_once_loaded(&record, &handle).await {
                                daemon.ask_agreements(record.key, &place);
                            }
                        });
                        Ok(Done::Launched { file: file.clone() })
                    }
                    (Run::Resume { .. } | Run::First { .. }, _) => {
                        Err(StepError::launch("pi didn't name its session file"))
                    }
                };
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Stops the session's pi, once it has loaded, when what its start was decided from changed. Whether it goes on.
    async fn look_once_loaded(record: &Record, handle: &SessionHandle) -> bool {
        while handle.snapshot().id.is_none() {
            if handle.tx.is_closed() {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let stands = Self::still_stands(record, handle).is_ok();
        if !stands {
            handle.stop(StopReason::GivenUp).await;
        }
        stands
    }

    /// Whether what `handle` was launched for is still where pi works, trusted as it was, and nothing came that the user
    /// wasn't asked about.
    fn still_stands(record: &Record, handle: &SessionHandle) -> std::result::Result<(), LaunchError> {
        handle
            .basis
            .may_start()
            .inspect_err(|e| crate::log!("session {}: {e}", record.key))
    }

    /// Launches the session unless its pi is there already, and waits until pi's process runs. One whose fnox doesn't
    /// read its secrets in time is stopped, for the caller to try another way.
    async fn start_pi(
        self: &Arc<Self>,
        record: &Record,
        run: &Run,
        place: &CheckoutPlace,
        reading: Reading,
    ) -> std::result::Result<Attempt<SessionHandle>, StepError> {
        let handle = match self.session(record.key) {
            Some(handle) => handle,
            None => {
                if let Some(file) = run.file()
                    && let Some(live) = self.live_with_file(&file.to_string_lossy(), record.key)
                {
                    return Err(StepError::FileInUse { session: live.key });
                }
                // pi's session is named with the session's title on every launch, so a rename made while it was
                // stopped holds.
                let name = record.title.clone();
                self.launch_in(place, record.runtime, run, record.key, name, reading)
                    .await?
            }
        };
        let ended = || {
            let ended = match Self::still_stands(record, &handle) {
                Ok(()) => StepError::launch("pi ended before it started"),
                Err(refusal) => refusal.into(),
            };
            Self::unless_stopped(&handle, ended)
        };
        let Some(proxy) = &handle.proxy else {
            return Ok(Attempt::Done(handle));
        };
        match tokio::time::timeout(reading.wait(), handle.pi_started()).await {
            Ok(true) => Ok(Attempt::Done(handle)),
            Ok(false) => Err(ended()),
            Err(_) => {
                let stall = proxy.stall();
                handle.stop(StopReason::GivenUp).await;
                // Its task ends after telling the daemon, which then has no pi for this session.
                handle.tx.closed().await;
                match handle.snapshot().stopping {
                    Some(StopReason::GivenUp) => Ok(Attempt::Stalled(stall)),
                    // The user, or the daemon's shutdown, ended it meanwhile; or it ended by itself.
                    Some(StopReason::Requested | StopReason::DaemonShutdown | StopReason::Restart) | None => {
                        Err(ended())
                    }
                }
            }
        }
    }

    /// The draft as pi's first prompt, its images with it, through the session's prompt queue; pi's answer decides it.
    async fn prompt_step(&self, record: &Record) -> std::result::Result<(), StepError> {
        let draft = self.drafts.of_session(record.key);
        let images = match &draft {
            Some(draft) => self
                .images_for_pi(&super::SentDraft::Box(draft.key.clone()), record.key)
                .map_err(|e| StepError::Prompt { message: e.to_string() })?,
            None => Vec::new(),
        };
        let text = draft.map(|d| d.text.written()).unwrap_or_default();
        let handle = self.session(record.key).ok_or_else(|| StepError::Prompt {
            message: "pi isn't running".into(),
        })?;
        if let Some(pattern) = record
            .placement
            .choice()
            .and_then(|choice| choice.model.as_deref())
            .and_then(crate::pi::models::ModelSelection::provider_pattern)
        {
            let reply = Self::first_command(&handle, ViewCommand::Models).await?;
            let live = serde_json::from_value(reply).map_err(|e| StepError::Prompt {
                message: format!("Reading pi's models: {e}"),
            })?;
            pattern
                .verify_provider(&live)
                .map_err(|e| StepError::Prompt { message: e.to_string() })?;
        }
        Self::first_command(
            &handle,
            ViewCommand::Send {
                message: format!("piton:first:{}", record.key),
                text,
                images,
                mode: session::SendMode::Prompt,
                from: record.started_by.into(),
            },
        )
        .await
        .map(|_| ())
    }

    async fn first_command(
        handle: &SessionHandle,
        command: ViewCommand,
    ) -> std::result::Result<serde_json::Value, StepError> {
        Self::command_answer(handle, command)
            .await
            .map_err(|e| Self::unless_stopped(handle, e))
    }

    /// What a step fails with when it failed with `error`: a session a client is stopping was stopped, whatever its step
    /// saw of it first (`pi_ended` may come later).
    fn unless_stopped(handle: &SessionHandle, error: StepError) -> StepError {
        match handle.snapshot().stopping {
            Some(StopReason::Requested) => StepError::Stopped,
            Some(StopReason::Restart | StopReason::DaemonShutdown | StopReason::GivenUp) | None => error,
        }
    }

    async fn command_answer(
        handle: &SessionHandle,
        command: ViewCommand,
    ) -> std::result::Result<serde_json::Value, StepError> {
        let (reply, rx) = tokio::sync::oneshot::channel();
        let command = SessionCmd::View {
            watcher: 0,
            command,
            reply,
        };
        handle.tx.send(command).map_err(|_| StepError::Prompt {
            message: "pi ended".into(),
        })?;
        match rx.await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(message)) => Err(StepError::Prompt { message }),
            Err(_) => Err(StepError::Prompt {
                message: "pi ended before answering".into(),
            }),
        }
    }

    /// Whether `file` (canonical) is a pi session file directly in the session folder of one of `project`'s checkouts.
    async fn is_project_session_file(&self, project: &Path, file: &Path) -> bool {
        let env = self.base_env.clone();
        let home = self.config().paths.home.clone();
        let trusted = self
            .project_source(project)
            .ok()
            .and_then(|place| self.place_trust(&place).ok())
            .is_some_and(|t| t.pi_trusts());
        let checkouts = self.checkouts_of(project);
        let file = file.to_path_buf();
        tokio::task::spawn_blocking(move || {
            checkouts.iter().any(|(_, path)| {
                let (folder, _) = crate::pi::sessions::folder(path, &env, &home, trusted);
                std::fs::canonicalize(&folder).is_ok_and(|folder| file.parent() == Some(folder.as_path()))
            }) && crate::pi::sessions::is_session_file(&file)
        })
        .await
        .unwrap_or(false)
    }
}

/// A saved session's checkout when the daemon starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckoutAtStart {
    There,
    /// Its worker is being deleted (its folder may be moved aside already), or that failed and waits for the user.
    InDeletion,
    Gone,
}

/// A saved session's placement when the daemon starts, `None` when it's removed: an active worker that's gone
/// takes `CheckoutDeleted` first (archived, so a live one isn't resumed in a missing folder; removed without a
/// conversation), and one in deletion stops as the user's stop does, so it isn't resumed there nor reported as a failed
/// start; then `Placement::at_start`.
fn at_start(placement: &Placement, checkout: CheckoutAtStart) -> Option<Placement> {
    let event = match (placement, checkout) {
        (Placement::Source { .. }, _)
        | (
            Placement::Worker {
                worker: WorkerPlacement::Pending { .. } | WorkerPlacement::Archived { .. },
            },
            _,
        )
        | (Placement::Worker { .. }, CheckoutAtStart::There) => None,
        (Placement::Worker { .. }, CheckoutAtStart::InDeletion) => {
            Some(Event::PiEnded(session::PiEnd::Stopped(StopReason::Requested)))
        }
        (Placement::Worker { .. }, CheckoutAtStart::Gone) => Some(Event::CheckoutDeleted),
    };
    let placement = match event.map(|event| placement.next(event)) {
        Some(Ok(Next::State(after))) => after,
        Some(Ok(Next::Removed)) => return None,
        // One that wasn't running has nothing to end.
        Some(Err(_)) | None => placement.clone(),
    };
    Some(placement.at_start())
}

/// Why a session whose worker was removed by hand doesn't start.
const WORKER_GONE: &str = "its worker is gone. The prompt is kept here: copy it to start another session with it";

/// The route locks of a worker's sessions, held for a deletion (`hold_sessions`).
pub(super) struct HeldSessions(Vec<(SessionKey, tokio::sync::OwnedMutexGuard<()>)>);

/// What a step that succeeded comes to.
enum Done {
    Step,
    /// pi runs, on this file.
    Launched {
        file: PathBuf,
    },
    WorkerCreated {
        name: String,
    },
    /// The session's worker is gone: the session is archived instead of failing.
    CheckoutGone,
}

/// Whether a launch's `phase` counts against its step's limit: loading has one of its own.
fn launch_counts(phase: &LaunchPhase) -> bool {
    match phase {
        LaunchPhase::Starting => true,
        LaunchPhase::Loading => false,
    }
}

/// Runs a step's `work` until it's done, or until the phases of it that count took `limit` (`None`). `shown` gets each phase.
async fn within_counted_time<T, P: Clone>(
    limit: Duration,
    work: impl Future<Output = T>,
    mut phases: tokio::sync::watch::Receiver<P>,
    counted: impl Fn(&P) -> bool,
    shown: impl Fn(&P),
) -> Option<T> {
    tokio::pin!(work);
    let mut left = limit;
    loop {
        let phase = phases.borrow_and_update().clone();
        shown(&phase);
        let counts = counted(&phase);
        let since = tokio::time::Instant::now();
        tokio::select! {
            done = &mut work => return Some(done),
            () = tokio::time::sleep(left), if counts => return None,
            // The work keeps its sender until it's done; after that, only the result is left to wait for.
            Ok(()) = phases.changed() => {}
        }
        if counts {
            left = left.saturating_sub(since.elapsed());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Waiting for another worker and reading the remote may take any time; work on this Mac adds up to the limit.
    #[tokio::test(start_paused = true)]
    async fn only_local_work_counts_for_the_worker_step() {
        let local = WorkerPhase::Local;
        let remote = WorkerPhase::Remote { retry: None };
        let run = |phases: Vec<(WorkerPhase, u64)>| async move {
            let (sender, receiver) = tokio::sync::watch::channel(WorkerPhase::Waiting);
            let work = async move {
                for (phase, secs) in phases {
                    sender.send_replace(phase);
                    tokio::time::sleep(Duration::from_secs(secs)).await;
                }
            };
            let local = |phase: &WorkerPhase| matches!(phase, WorkerPhase::Local);
            within_counted_time(Duration::from_secs(300), work, receiver, local, |_| {}).await
        };
        let slow = vec![
            (WorkerPhase::Waiting, 1000),
            (local.clone(), 140),
            (remote.clone(), 1000),
            (local.clone(), 140),
        ];
        assert_eq!(run(slow).await, Some(()));
        assert_eq!(run(vec![(local.clone(), 200), (remote, 10), (local, 200)]).await, None);
    }

    /// A slow preparation leaves pi its whole time to load on the file it has; without a file both share the limit.
    #[tokio::test(start_paused = true)]
    async fn loading_on_a_file_has_its_own_time() {
        let launch = |prepares: u64, loads: u64, has_file: bool| async move {
            let (phase, phases) = tokio::sync::watch::channel(LaunchPhase::Starting);
            let work = async move {
                tokio::time::sleep(Duration::from_secs(prepares)).await;
                if has_file {
                    phase.send_replace(LaunchPhase::Loading);
                }
                tokio::time::sleep(Duration::from_secs(loads)).await;
            };
            within_counted_time(LAUNCH_TIMEOUT, work, phases, launch_counts, |_| {}).await
        };
        assert_eq!(launch(55, 20, true).await, Some(()));
        assert_eq!(launch(55, 20, false).await, None);
        assert_eq!(
            launch(61, 0, true).await,
            None,
            "what comes before the loading keeps its limit"
        );
    }

    #[test]
    fn who_waits_for_a_resume_waits_for_its_loading_too() {
        let creating = |run| Lifecycle::Creating {
            run,
            step: Step::Launch,
        };
        let resume = creating(Run::Resume {
            file: "/s.jsonl".into(),
        });
        let first = creating(Run::first(Default::default()));
        assert_eq!(live_within(Some(&first)), Duration::from_secs(80));
        assert_eq!(live_within(Some(&resume)), Duration::from_secs(100));
        let again = Run::First {
            file: Some("/s.jsonl".into()),
            choice: Default::default(),
        };
        let limits = [
            &Run::first(Default::default()),
            &Run::Resume {
                file: "/s.jsonl".into(),
            },
            &again,
        ]
        .map(loading_limit);
        assert_eq!(limits, [20, 20, 30].map(Duration::from_secs));
    }

    #[test]
    fn a_start_archives_what_lost_its_clone_and_resumes_the_rest() {
        let file = || PathBuf::from("/s.jsonl");
        let active = |lifecycle| Placement::Worker {
            worker: WorkerPlacement::Active {
                name: "fix".into(),
                lifecycle,
            },
        };
        let archived = Placement::Worker {
            worker: WorkerPlacement::Archived {
                name: "fix".into(),
                file: file(),
            },
        };
        // A live session whose worker is gone is archived, not resumed.
        assert_eq!(
            at_start(&active(Lifecycle::Live { file: file() }), CheckoutAtStart::Gone),
            Some(archived.clone())
        );
        assert_eq!(
            at_start(
                &active(Lifecycle::Creating {
                    run: Run::first(Default::default()),
                    step: Step::Launch
                }),
                CheckoutAtStart::Gone
            ),
            None
        );
        // In a worker being deleted, it stays stopped.
        for lifecycle in [Lifecycle::Live { file: file() }, Lifecycle::Stopped { file: file() }] {
            assert_eq!(
                at_start(&active(lifecycle), CheckoutAtStart::InDeletion),
                Some(active(Lifecycle::Stopped { file: file() }))
            );
        }
        // A start the deletion cut off ended by the user's choice: a failure no one is told about.
        let starting = active(Lifecycle::Creating {
            run: Run::Resume { file: file() },
            step: Step::Launch,
        });
        let cut_off = at_start(&starting, CheckoutAtStart::InDeletion).unwrap();
        assert_eq!(cut_off.failure(), Some(&StepError::Stopped));
        // With its worker there, it resumes.
        assert_eq!(
            at_start(&active(Lifecycle::Live { file: file() }), CheckoutAtStart::There),
            Some(active(Lifecycle::Creating {
                run: Run::Resume { file: file() },
                step: Step::Launch
            }))
        );
        // The source and a pending worker have no worker to lose.
        let pending = Placement::Worker {
            worker: WorkerPlacement::Pending {
                status: PendingWorkerStatus::Failed {
                    step: Step::Worker,
                    error: StepError::launch("x"),
                },
                choice: Default::default(),
            },
        };
        assert_eq!(at_start(&pending, CheckoutAtStart::Gone), Some(pending.clone()));
        assert_eq!(at_start(&archived, CheckoutAtStart::Gone), Some(archived));
    }

    /// A shutdown keeps the pis that exited by themselves within the window before it, on the file each stopped on,
    /// but not an older exit or one whose pi ended some other way since; an exit after it began is kept at once.
    #[test]
    fn a_shutdown_keeps_the_exits_just_before_it() {
        let start = std::time::Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let file = |name: &str| PathBuf::from(format!("/s/{name}.jsonl"));
        let mut exits = Exits::default();
        assert_eq!(exits.exited(1, file("old"), at(0)), ExitFate::Stop);
        assert_eq!(exits.exited(2, file("a"), at(15)), ExitFate::Stop);
        assert_eq!(exits.exited(3, file("b"), at(16)), ExitFate::Stop);
        exits.forget(3);
        // Exiting again replaces the earlier note.
        assert_eq!(exits.exited(2, file("a2"), at(17)), ExitFate::Stop);
        assert_eq!(exits.shut_down(at(20)), vec![(2, file("a2"))]);
        assert_eq!(exits.exited(4, file("c"), at(21)), ExitFate::Keep);
        assert!(exits.shut_down(at(22)).is_empty());
    }

    #[test]
    fn create_requests_parse() {
        let parse = |v: serde_json::Value| serde_json::from_value::<CreateRequest>(v).unwrap();
        assert!(matches!(
            parse(serde_json::json!({"draft": "d1","expected":{"kind":"new_session","project":{"id":1,"host":"h"},"checkout":{"kind":"source"},"runtime":"host"}})),
            CreateRequest::Draft { draft, .. } if draft.as_str() == "d1"
        ));
        assert!(matches!(
            parse(serde_json::json!({
                "target": {"kind": "new_session", "project": {"path": "/p"}, "checkout": {"kind": "new_worker"}},
                "text": [{"text": "hi"}]
            })),
            CreateRequest::Direct { text, title: None, .. } if text.written() == "hi"
        ));
        assert!(serde_json::from_value::<CreateRequest>(serde_json::json!({"draft": "a/b"})).is_err());
    }

    /// A chat's sessions are internal: the list, its groups, History, and `piton attach` take only the user's own
    /// (`standalone`); a chat's is still found by its key and its file.
    #[test]
    fn only_standalone_sessions_are_the_user_s() {
        let record = |key, owner| Record {
            key,
            owner,
            project: "/p".into(),
            runtime: SessionRuntime::Sandbox,
            reviewers: Default::default(),
            gates: Default::default(),
            started_by: Default::default(),
            title: None,
            item: None,
            placement: Placement::Source {
                lifecycle: Lifecycle::Live {
                    file: format!("/s/{key}.jsonl").into(),
                },
            },
            created_at: 0,
            updated_at: 0,
            message_at: None,
            model: None,
        };
        let records = Records::default();
        for record in [
            record(1, session::Owner::Standalone),
            record(2, session::Owner::Chat { chat: 7 }),
        ] {
            lock(&records.records).insert(record.key, record);
        }
        assert_eq!(records.standalone().iter().map(|r| r.key).collect::<Vec<_>>(), [1]);
        assert_eq!(records.get(2).map(|r| r.owner), Some(session::Owner::Chat { chat: 7 }));
        assert_eq!(records.with_file(Path::new("/s/2.jsonl")).map(|r| r.key), Some(2));
    }
}
