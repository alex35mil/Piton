//! Deleting workers, for every caller. A deletion is accepted after quick local checks, kept, and carried out in the
//! background: its sessions stop, its clone is moved aside (`project/deletion.rs`), its files are removed, and then its
//! sessions leave the list. The apps don't wait for it: the session list shows it until its files are gone, and a failure
//! is a notification. The control socket and a session's agent run the same deletion and wait until the clone is moved
//! aside.
//!
//! Deleting a parent's worker (an Epic's, a parent Task's) deletes its children's workers with it, nested parents'
//! included: the parent's work is done, so theirs is too.

use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use serde::{Deserialize, Serialize};
use tokio::sync::{oneshot, watch};

use super::{
    Attention, Daemon,
    route::{HeldSessions, RouteError},
    workers::blocking,
};
use crate::{
    notifications::Trigger,
    project::{
        Leftovers, WorkerInfo, WorkerRefusal,
        deletion::{self, DeletionEvent, DeletionState, FolderId, WorkerDeletion, WorkerSessions},
    },
    session::{
        self, ListedState, Placement, SessionKey, SessionStatus, StopReason, WorkerPlacement, flag::ShownFlag, lock,
    },
};

/// A deleted worker: the sessions that were running in it and got stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deleted {
    pub stopped: usize,
}

/// What a deletion being carried out came to; `None` while it goes on.
pub type Outcome = Option<Result<Deleted>>;

/// What removing a moved worker's files came to: gone, or why some are left.
pub type Cleared = std::result::Result<(), String>;

/// A deleted worker whose files couldn't all be removed, for `piton worker ls`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotCleared {
    /// Where the worker was: deleting it again removes what's left.
    pub path: PathBuf,
    pub message: String,
}

/// What asking for a deletion came to.
#[derive(Debug)]
pub enum Accepted {
    /// It's being carried out, now or since an earlier request.
    Deleting(watch::Receiver<Outcome>),
    /// Its clone is moved aside; its files are being removed, again when some couldn't be.
    Clearing,
    /// There's no such worker any more.
    Gone,
}

/// What the apps' confirmation shows for a worker.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DeleteCheckReply {
    Ready(Box<DeleteCheck>),
    /// It's being deleted already.
    Deleting,
    Gone,
}

/// The deletions that aren't over, as saved, and the runs carrying them out, by the worker each was asked for.
#[derive(Default)]
pub(super) struct Deletions {
    known: Vec<WorkerDeletion>,
    running: HashMap<PathBuf, watch::Receiver<Outcome>>,
}

impl Deletions {
    /// The run deleting the worker at `path`, as the one asked for or with its parent's.
    fn running_for(&self, path: &Path) -> Option<watch::Receiver<Outcome>> {
        self.known
            .iter()
            .find(|d| d.worker == path && matches!(d.state, DeletionState::Deleting))
            .and_then(|d| self.running.get(&d.asked))
            .cloned()
    }

    /// The deletion that has the worker at `path`.
    fn of_worker(&self, path: &Path) -> Option<&WorkerDeletion> {
        self.known.iter().find(|d| d.worker == path && d.holds_worker())
    }

    /// The deletion of the worker at `path` that failed.
    fn failed(&self, path: &Path) -> Option<&WorkerDeletion> {
        self.known
            .iter()
            .find(|d| d.worker == path && matches!(d.state, DeletionState::Failed { .. }))
    }

    /// What's left to do of the deletion of `asked`, in order: the deepest children first.
    fn left_of(&self, asked: &Path) -> Vec<WorkerDeletion> {
        let mut left: Vec<WorkerDeletion> = self
            .known
            .iter()
            .filter(|d| d.asked == asked && matches!(d.state, DeletionState::Deleting))
            .cloned()
            .collect();
        left.sort_by_key(|d| d.position);
        left
    }
}

/// How a worker deletion was agreed to.
#[derive(Debug, Clone)]
pub enum DeleteConsent {
    /// The control socket and an agent's `delete_worker`: leftovers and flagged sessions refuse together unless `force`,
    /// and a parent's worker with children's workers refuses unless `with_children` (the caller asked about them).
    /// `folder` is the one it's agreed to for.
    Leftovers {
        folder: AskedFolder,
        force: bool,
        with_children: bool,
    },
    /// The apps: the user saw `seen` (from [`Daemon::worker_delete_check`]) and confirmed it, with whether to delete the
    /// worker's sessions too.
    Confirmed { seen: DeleteSeen, sessions: WorkerSessions },
}

/// The folder a deletion that names only a path is agreed to for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskedFolder {
    /// Whichever is there now: the user names the worker themself (`piton worker delete`).
    Any,
    /// The one the user was asked about.
    Only(FolderId),
    /// None: the worker was gone already. Its deletion is joined or tried again, and no other one starts.
    Gone,
}

impl AskedFolder {
    fn covers(self, there: FolderId) -> bool {
        match self {
            AskedFolder::Any => true,
            AskedFolder::Only(folder) => folder == there,
            AskedFolder::Gone => false,
        }
    }
}

/// What a deletion's confirmation showed: the worker's contents, then each child worker's. A deletion whose workers
/// differ from it is refused, so the user never deletes what they didn't see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteSeen {
    #[serde(flatten)]
    pub contents: SeenContents,
    #[serde(default)]
    pub children: Vec<SeenWorker>,
}

/// One child worker as its deletion's confirmation showed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenWorker {
    pub path: PathBuf,
    #[serde(flatten)]
    pub contents: SeenContents,
}

/// What a confirmation showed in one worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenContents {
    /// The worker's folder: another one at its path is a change.
    pub folder: FolderId,
    pub sessions: Vec<SessionKey>,
    /// The sessions shown doing something, a parent's chat's included: one that began since is a change.
    pub busy: Vec<SessionKey>,
    /// `Leftovers::fingerprint`.
    pub leftovers: String,
}

/// What deleting a worker would do, for the apps' confirmation.
#[derive(Debug, Clone, Serialize)]
pub struct DeleteCheck {
    pub worker: DeleteCheckWorker,
    /// Every session in the worker, with what the deletion does to it.
    pub sessions: Vec<DeleteCheckSession>,
    /// The parent's chat that runs in the worker (its item's), which moves to the project's History with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat: Option<DeleteCheckChat>,
    pub leftovers: Leftovers,
    /// A parent's children's workers (nested parents' included), deleted with it, each as its own check shows it.
    pub children: Vec<DeleteCheckChild>,
    /// What the confirmation sends back.
    pub seen: DeleteSeen,
}

/// A child's worker deleted with its parent's.
#[derive(Debug, Clone, Serialize)]
pub struct DeleteCheckChild {
    pub worker: DeleteCheckWorker,
    /// Its item's reference (`#12`), when the relations know it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// Its item isn't Done or Canceled as last kept: its work may not be finished.
    pub unfinished: bool,
    pub sessions: Vec<DeleteCheckSession>,
    /// A child parent Task's chat, which moves to History with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat: Option<DeleteCheckChat>,
    pub leftovers: Leftovers,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeleteCheckWorker {
    pub name: String,
    pub path: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// The parent's chat a worker deletion moves to History: its id, the name the apps show, and what its session is doing.
#[derive(Debug, Clone, Serialize)]
pub struct DeleteCheckChat {
    pub chat: crate::chat::ChatId,
    pub name: String,
    pub now: SessionNow,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flag: Option<ShownFlag>,
    #[serde(skip)]
    pub session: Option<SessionKey>,
}

/// A session in a worker being deleted.
#[derive(Debug, Clone, Serialize)]
pub struct DeleteCheckSession {
    pub key: SessionKey,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub now: SessionNow,
    pub fate: SessionFate,
    /// The user meant to come back to it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flag: Option<ShownFlag>,
}

/// What a session in the worker is doing. Whatever runs is stopped first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionNow {
    /// Its steps run: a first run, or a resume.
    Starting,
    /// Its pi runs and does nothing.
    Idle,
    Working,
    /// It asks the user something.
    NeedsInput,
    Stopping,
    /// Nothing of it runs: it stopped, it couldn't start, or a chat has no session yet.
    Stopped,
}

impl SessionNow {
    fn of(state: &ListedState) -> Self {
        match state {
            ListedState::Creating { .. } => SessionNow::Starting,
            ListedState::Live { live } => match live.status {
                SessionStatus::Idle => SessionNow::Idle,
                SessionStatus::Working => SessionNow::Working,
                SessionStatus::NeedsInput => SessionNow::NeedsInput,
                SessionStatus::Stopping => SessionNow::Stopping,
            },
            ListedState::Deleting => SessionNow::Stopping,
            ListedState::Failed { .. }
            | ListedState::Stopped
            | ListedState::DeleteFailed { .. }
            | ListedState::ClearFailed { .. } => SessionNow::Stopped,
        }
    }

    /// Whether deleting the worker interrupts it.
    fn busy(self) -> bool {
        match self {
            SessionNow::Starting | SessionNow::Working | SessionNow::NeedsInput | SessionNow::Stopping => true,
            SessionNow::Idle | SessionNow::Stopped => false,
        }
    }
}

/// What deleting the worker does to one of its sessions (without "delete sessions too").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionFate {
    /// Its conversation is kept in the project's History.
    Archived,
    /// It has no conversation (a first run that never saved one): removed.
    Removed,
}

/// What a deletion finds in one worker: what its confirmation shows, and what's checked again when it's confirmed.
struct WorkerContents {
    folder: FolderId,
    sessions: Vec<DeleteCheckSession>,
    chat: Option<DeleteCheckChat>,
    leftovers: Leftovers,
}

impl WorkerContents {
    fn seen(&self) -> SeenContents {
        let chat = self.chat.iter().filter_map(|chat| Some((chat.session?, chat.now)));
        SeenContents {
            folder: self.folder,
            sessions: self.sessions.iter().map(|s| s.key).collect(),
            busy: self
                .sessions
                .iter()
                .map(|s| (s.key, s.now))
                .chain(chat)
                .filter(|(_, now)| now.busy())
                .map(|(key, _)| key)
                .collect(),
            leftovers: self.leftovers.fingerprint.clone(),
        }
    }
}

impl SeenContents {
    /// Whether the user saw everything `now` has: the same folder, sessions, and leftovers, and no session busy that
    /// wasn't. One that finished since is no surprise.
    fn covers(&self, now: &SeenContents) -> bool {
        let sorted = |keys: &[SessionKey]| keys.iter().copied().collect::<BTreeSet<_>>();
        self.folder == now.folder
            && sorted(&self.sessions) == sorted(&now.sessions)
            && now.busy.iter().all(|key| self.busy.contains(key))
            && self.leftovers == now.leftovers
    }
}

type Result<T> = std::result::Result<T, WorkerRefusal>;

/// Which folder the worker at `path` is.
pub fn folder_at(path: &Path) -> Result<FolderId> {
    FolderId::of(path).map_err(|e| WorkerRefusal::Failed {
        message: format!("can't read {}: {e}", path.display()),
    })
}

/// [`crate::project::refuse_leftovers`] for `deletions`, those of `asked` and the workers that go with it.
async fn refuse_leftovers(
    asked: &Path,
    deletions: impl Iterator<Item = &WorkerDeletion>,
    flagged: Vec<String>,
) -> Result<()> {
    let asked = asked.to_path_buf();
    let workers: Vec<_> = deletions.map(|d| (d.name.clone(), d.worker.clone())).collect();
    blocking(move || crate::project::refuse_leftovers(&asked, &workers, flagged)).await
}

impl Daemon {
    /// Reads the deletions that weren't over when the daemon stopped. Before the sessions: one whose worker is being
    /// deleted isn't resumed.
    pub(super) fn load_deletions(&self) -> std::result::Result<(), crate::state::StateError> {
        let known = lock(&self.state).worker_deletions()?;
        lock(&self.deletions).known = known;
        Ok(())
    }

    /// Goes on with the deletions the daemon's stop interrupted, and tries to remove again what couldn't be.
    pub(super) fn continue_deletions(self: &Arc<Self>) {
        let mut deletions = lock(&self.deletions);
        let mut asked = BTreeSet::new();
        for deletion in deletions.known.clone() {
            match &deletion.state {
                DeletionState::Deleting => {
                    asked.insert(deletion.asked);
                }
                DeletionState::Clearing => drop(self.start_clearing(deletion)),
                DeletionState::NotCleared { .. } => drop(self.clear_again(&mut deletions, deletion)),
                // Removed by hand since: nothing is left to say about it.
                DeletionState::Failed { .. } if !deletion.worker.is_dir() => {
                    self.forget_deletion(&mut deletions, &deletion.aside);
                }
                DeletionState::Failed { .. } => {}
            }
        }
        for asked in asked {
            crate::log!("worker {}: going on with its deletion", asked.display());
            self.start_deletion(&mut deletions, asked);
        }
    }

    /// Deletes a worker and waits until its clone is moved aside; its files may still be going. For one whose files
    /// couldn't all be removed, tries again and waits for that.
    pub async fn delete_worker(self: &Arc<Self>, path: PathBuf, consent: DeleteConsent) -> Result<Deleted> {
        let stopped = || WorkerRefusal::Failed {
            message: "the daemon stopped before the deletion ended".into(),
        };
        if let Some(cleared) = self.clear_worker(&path) {
            return match cleared.await {
                Ok(Ok(())) => Ok(Deleted { stopped: 0 }),
                Ok(Err(message)) => Err(WorkerRefusal::NotCleared { path, message }),
                Err(_) => Err(stopped()),
            };
        }
        let mut outcome = match self.accept_deletion(path, consent).await? {
            Accepted::Deleting(outcome) => outcome,
            // Deleted already, from another client say: what was asked for.
            Accepted::Clearing | Accepted::Gone => return Ok(Deleted { stopped: 0 }),
        };
        let done = outcome.wait_for(Option::is_some).await.map(|done| done.clone());
        match done {
            Ok(Some(done)) => done,
            Ok(None) | Err(_) => Err(stopped()),
        }
    }

    /// Tries again to remove what's left of the worker that was at `path`; what comes of it. `None` when its deletion
    /// left nothing to try again.
    pub fn clear_worker(self: &Arc<Self>, path: &Path) -> Option<oneshot::Receiver<Cleared>> {
        let mut deletions = lock(&self.deletions);
        let deletion = deletions.of_worker(&canonical(path))?.clone();
        match deletion.state {
            DeletionState::NotCleared { .. } => {}
            DeletionState::Deleting | DeletionState::Failed { .. } | DeletionState::Clearing => return None,
        }
        let cleared = self.clear_again(&mut deletions, deletion);
        drop(deletions);
        let _ = self.list_changed.send(());
        Some(cleared)
    }

    /// Checks a deletion and starts it in the background. It only looks at this Mac's files and records: it never waits
    /// for the source's lock, a session's running step, or the network. Asking again while it goes on joins it, and once
    /// some files couldn't be removed tries again.
    pub async fn accept_deletion(self: &Arc<Self>, path: PathBuf, consent: DeleteConsent) -> Result<Accepted> {
        if self.clear_worker(&path).is_some() {
            return Ok(Accepted::Clearing);
        }
        if let Some(moved) = self.moved_aside(&path) {
            return Ok(moved);
        }
        match self.check_and_start(path.clone(), consent).await {
            Ok(running) => Ok(Accepted::Deleting(running)),
            // The checks may have met an earlier request's deletion on its way: what counts is where that is now.
            Err(refusal) => match self.running_deletion(&canonical(&path)) {
                Some(running) => Ok(Accepted::Deleting(running)),
                None => self.moved_aside(&path).ok_or(refusal),
            },
        }
    }

    /// What a deletion of `path` comes to when no worker is there any more.
    fn moved_aside(&self, path: &Path) -> Option<Accepted> {
        match self.deletion_at(path).map(|d| d.state) {
            Some(DeletionState::Clearing | DeletionState::NotCleared { .. }) => Some(Accepted::Clearing),
            Some(DeletionState::Deleting | DeletionState::Failed { .. }) | None => {
                crate::project::gone_worker_source(path).map(|_| Accepted::Gone)
            }
        }
    }

    async fn check_and_start(
        self: &Arc<Self>,
        path: PathBuf,
        consent: DeleteConsent,
    ) -> Result<watch::Receiver<Outcome>> {
        let began = Instant::now();
        let daemon = self.clone();
        let worker = blocking(move || daemon.worker_info(&path)).await?;
        if let Some(running) = self.running_deletion(&worker.path) {
            return Ok(running);
        }
        let children = self.child_workers(&worker).await?;
        let (force, sessions) = match &consent {
            DeleteConsent::Leftovers {
                force, with_children, ..
            } => {
                if !children.is_empty() && !with_children {
                    return Err(WorkerRefusal::HasChildren {
                        path: worker.path.clone(),
                        children: children.iter().map(ChildWorker::line).collect(),
                    });
                }
                (*force, WorkerSessions::Archive)
            }
            DeleteConsent::Confirmed { seen, sessions } => {
                if seen.children.len() != children.len() {
                    return Err(WorkerRefusal::Changed { path: worker.path });
                }
                (true, *sessions)
            }
        };
        let asked = worker.path.clone();
        let targets = children
            .into_iter()
            .map(|child| (child.worker, DeleteRole::Child))
            .chain(std::iter::once((worker, DeleteRole::Parent)))
            .collect::<Vec<_>>();
        let now = session::now_ms();
        let mut accepted = Vec::new();
        let mut flagged = Vec::new();
        for (position, (target, role)) in targets.into_iter().enumerate() {
            let name = worker_name(&target)?;
            let (folder, listed) = match &consent {
                DeleteConsent::Confirmed { seen, .. } => {
                    let now = self.check_seen(&target, &name, role, seen).await?;
                    (now.folder, now.sessions)
                }
                DeleteConsent::Leftovers { folder: asked_for, .. } => {
                    let path = target.path.clone();
                    let there = blocking(move || folder_at(&path)).await?;
                    match role {
                        DeleteRole::Parent if !asked_for.covers(there) => {
                            return Err(WorkerRefusal::Changed { path: target.path });
                        }
                        DeleteRole::Parent | DeleteRole::Child => (there, Vec::new()),
                    }
                }
            };
            let target = blocking(move || crate::project::check_removable(&target).map(|()| target)).await?;
            if !force {
                flagged.extend(self.flagged_in(&target, &name));
            }
            let aside = deletion::aside_of(&target.path, now).ok_or_else(|| WorkerRefusal::NotAWorker {
                path: target.path.clone(),
            })?;
            accepted.push(WorkerDeletion {
                worker: target.path,
                folder: Some(folder),
                source: target.source,
                name,
                item: target.item_id,
                aside,
                asked: asked.clone(),
                position,
                force,
                sessions,
                listed,
                state: DeletionState::Deleting,
            });
        }
        if !force {
            refuse_leftovers(&asked, accepted.iter(), flagged).await?;
        }
        // mise, for the workers' trust, enabled but not installed refuses the deletion.
        self.worker_mise()?;

        let mut deletions = lock(&self.deletions);
        // Another request may have been accepted meanwhile.
        if let Some(running) = deletions.running_for(&asked) {
            return Ok(running);
        }
        // A child being deleted on its own goes on so.
        accepted.retain(|d| deletions.running_for(&d.worker).is_none());
        // Looked at once more, now that nothing new starts there: checking all the workers may have taken a while.
        match &consent {
            DeleteConsent::Confirmed { .. } => {
                if let Some(changed) = accepted.iter().find(|d| !self.lists_all_sessions(d)) {
                    return Err(WorkerRefusal::Changed {
                        path: changed.worker.clone(),
                    });
                }
            }
            DeleteConsent::Leftovers { .. } => {}
        }
        for deletion in &accepted {
            if let Err(e) = lock(&self.state).put_worker_deletion(deletion) {
                for saved in &accepted {
                    self.forget_deletion(&mut deletions, &saved.aside);
                }
                return Err(WorkerRefusal::Failed { message: e.to_string() });
            }
        }
        for deletion in &accepted {
            // An earlier try that failed is over.
            if let Some(aside) = deletions.failed(&deletion.worker).map(|d| d.aside.clone()) {
                self.forget_deletion(&mut deletions, &aside);
            }
            deletions.known.push(deletion.clone());
        }
        crate::log!(
            "worker {}: deletion accepted, {} worker(s) ({}ms)",
            asked.display(),
            accepted.len(),
            began.elapsed().as_millis()
        );
        let running = self.start_deletion(&mut deletions, asked);
        drop(deletions);
        let _ = self.list_changed.send(());
        Ok(running)
    }

    /// The user keeps a worker whose deletion failed: its sessions are as they were, stopped. Nothing to do for any
    /// other.
    pub fn keep_worker(&self, path: &Path) {
        let mut deletions = lock(&self.deletions);
        // The path as it was saved first: a link may be there by now.
        let failed = deletions.failed(path).or_else(|| deletions.failed(&canonical(path)));
        let Some(aside) = failed.map(|d| d.aside.clone()) else {
            return;
        };
        self.forget_deletion(&mut deletions, &aside);
        drop(deletions);
        crate::log!("worker {}: kept after its deletion failed", path.display());
        let _ = self.list_changed.send(());
    }

    /// The source of the worker that was at `path` when its deletion failed, whatever is there now.
    pub fn failed_deletion_source(&self, path: &Path) -> Option<PathBuf> {
        lock(&self.deletions).failed(path).map(|d| d.source.clone())
    }

    /// The user runs something in `project`'s worker `name`: refused while it's being deleted, until its files are gone.
    /// After a deletion that failed before anything was removed, using the worker keeps it.
    pub(super) fn enter_worker(&self, project: &Path, name: &str) -> std::result::Result<(), RouteError> {
        let Some(deletion) = self.worker_deletion(project, name) else {
            return Ok(());
        };
        match deletion.state {
            DeletionState::Deleting | DeletionState::Clearing => Err(RouteError::WrongState {
                state: "deleting",
                message: format!("the worker {name} is being deleted"),
            }),
            DeletionState::Failed { .. } => {
                self.keep_worker(&deletion.worker);
                Ok(())
            }
            DeletionState::NotCleared { message } => Err(RouteError::WrongState {
                state: "deleted",
                message: format!("the worker {name} was deleted, but not all of its files: {message}"),
            }),
        }
    }

    /// [`Daemon::enter_worker`], for the worker session `key` is in.
    pub(super) fn enter_session_worker(&self, key: SessionKey) -> std::result::Result<(), RouteError> {
        match self.records.get(key) {
            Some(session::Record {
                project,
                placement:
                    Placement::Worker {
                        worker: WorkerPlacement::Active { name, .. },
                    },
                ..
            }) => self.enter_worker(&project, &name),
            Some(_) | None => Ok(()),
        }
    }

    /// The deletion of `project`'s worker `name` that isn't over: going on, or failed.
    fn worker_deletion(&self, project: &Path, name: &str) -> Option<WorkerDeletion> {
        lock(&self.deletions)
            .known
            .iter()
            .find(|d| d.source == project && d.name == name && d.holds_worker())
            .cloned()
    }

    /// Why a new worker of `source` can't be named `name`: the last one's deletion isn't over. A worker still at its place
    /// is the creation's to refuse.
    pub(super) fn name_in_deletion(&self, source: &Path, name: &str) -> Option<WorkerRefusal> {
        let deletion = self.worker_deletion(source, name)?;
        let path = deletion.worker;
        match deletion.state {
            DeletionState::Clearing => Some(WorkerRefusal::BeingDeleted { path }),
            DeletionState::NotCleared { message } => Some(WorkerRefusal::NotCleared { path, message }),
            DeletionState::Deleting | DeletionState::Failed { .. } => None,
        }
    }

    /// The deleted workers of `from`'s source whose files couldn't all be removed.
    pub(super) async fn not_cleared(&self, from: PathBuf) -> Result<Vec<NotCleared>> {
        let source = blocking(move || crate::project::source_of(&from)).await?;
        Ok(lock(&self.deletions)
            .known
            .iter()
            .filter(|d| d.source == source)
            .filter_map(|d| match &d.state {
                DeletionState::NotCleared { message } => Some(NotCleared {
                    path: d.worker.clone(),
                    message: message.clone(),
                }),
                DeletionState::Deleting | DeletionState::Failed { .. } | DeletionState::Clearing => None,
            })
            .collect())
    }

    fn deletion_at(&self, path: &Path) -> Option<WorkerDeletion> {
        lock(&self.deletions).of_worker(&canonical(path)).cloned()
    }

    /// The deletion of the worker a session is in, until it's over.
    pub(super) fn session_deletion(&self, record: &session::Record) -> Option<DeletionState> {
        match &record.placement {
            Placement::Worker {
                worker: WorkerPlacement::Active { name, .. },
            } => self.worker_deletion(&record.project, name).map(|d| d.state),
            Placement::Source { .. }
            | Placement::Worker {
                worker: WorkerPlacement::Pending { .. } | WorkerPlacement::Archived { .. },
            } => None,
        }
    }

    /// Whether the worker at `path` is being deleted.
    pub(super) fn deleting(&self, path: &Path) -> bool {
        self.running_deletion(&canonical(path)).is_some()
    }

    fn running_deletion(&self, path: &Path) -> Option<watch::Receiver<Outcome>> {
        lock(&self.deletions).running_for(path)
    }

    fn start_deletion(self: &Arc<Self>, deletions: &mut Deletions, asked: PathBuf) -> watch::Receiver<Outcome> {
        let (done, running) = watch::channel(None);
        deletions.running.insert(asked.clone(), running.clone());
        let daemon = self.clone();
        tokio::spawn(async move {
            let began = Instant::now();
            let outcome = daemon.carry_out(&asked).await;
            let took = began.elapsed().as_millis();
            match &outcome {
                Ok(Deleted { stopped }) => crate::log!(
                    "worker {}: deleted, {stopped} session(s) stopped ({took}ms)",
                    asked.display()
                ),
                Err(e) => crate::log!("worker {}: not deleted ({took}ms): {e}", asked.display()),
            }
            lock(&daemon.deletions).running.remove(&asked);
            done.send_replace(Some(outcome));
            let _ = daemon.list_changed.send(());
        });
        running
    }

    /// Carries out the deletion of `asked` and the workers that go with it. The first failure ends it: the workers not
    /// reached yet stay, their sessions stopped.
    async fn carry_out(self: &Arc<Self>, asked: &Path) -> Result<Deleted> {
        let targets = lock(&self.deletions).left_of(asked);
        // The pis first, so a launch going on ends soon; then each session's lock, so no step runs in a worker that's
        // moved; then any pi such a step still started. Nothing new launches there (`enter_worker`, the launch step).
        let mut stopped = self.stop_sessions_in(&targets).await;
        let mut held = Vec::new();
        for target in &targets {
            held.push(self.hold_worker_sessions(&target.source, &target.name).await);
        }
        stopped += self.stop_sessions_in(&targets).await;
        // Every folder is still the one agreed to, before any of them is touched.
        for target in &targets {
            let (worker, folder) = (target.worker.clone(), target.folder);
            let found = tokio::task::spawn_blocking(move || deletion::find_folder(&worker, folder))
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            if let Err(message) = found {
                return Err(self.target_failed(asked, target, message));
            }
        }
        // Work a session left behind while it stopped refuses, as before it was accepted: nothing is touched yet.
        // One moved already, before a restart, has nothing to check.
        let unforced = targets.iter().filter(|t| t.worker.is_dir() && !t.force);
        if let Err(refusal) = refuse_leftovers(asked, unforced, Vec::new()).await {
            self.end_deletion(asked, None);
            return Err(refusal);
        }
        let mise = match self.worker_mise() {
            Ok(mise) => mise.map(Arc::new),
            Err(refusal) => return Err(self.deletion_failed(asked, refusal.to_string())),
        };
        for (target, held) in targets.into_iter().zip(held) {
            let began = Instant::now();
            let moved = tokio::task::spawn_blocking({
                let (target, mise) = (target.clone(), mise.clone());
                move || deletion::move_aside(&target.worker, target.folder, &target.aside, mise.as_deref())
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            if let Err(message) = moved {
                return Err(self.target_failed(asked, &target, message));
            }
            crate::log!(
                "worker {}: moved aside ({}ms)",
                target.worker.display(),
                began.elapsed().as_millis()
            );
            self.worker_moved(target, held);
        }
        Ok(Deleted { stopped })
    }

    /// The worker's folder isn't at its place any more: its row goes, and its files are removed. Its sessions stay as
    /// they are until that's done. Their locks can go: nothing launches in a worker in deletion.
    fn worker_moved(self: &Arc<Self>, mut target: WorkerDeletion, held: HeldSessions) {
        self.worker_deleted(&target.worker);
        self.advance_deletion(&mut lock(&self.deletions), &mut target, DeletionEvent::MovedAside);
        drop(held);
        drop(self.start_clearing(target));
    }

    /// Removes again what couldn't be, in the background.
    fn clear_again(
        self: &Arc<Self>,
        deletions: &mut Deletions,
        mut deletion: WorkerDeletion,
    ) -> oneshot::Receiver<Cleared> {
        self.advance_deletion(deletions, &mut deletion, DeletionEvent::Retried);
        self.start_clearing(deletion)
    }

    /// Removes a moved worker's files in the background, then ends its deletion. When some can't be removed the deletion
    /// says so, until they're tried again.
    fn start_clearing(self: &Arc<Self>, mut deletion: WorkerDeletion) -> oneshot::Receiver<Cleared> {
        let (done, cleared) = oneshot::channel();
        let daemon = self.clone();
        tokio::spawn(async move {
            let began = Instant::now();
            let (aside, folder) = (deletion.aside.clone(), deletion.folder);
            let outcome =
                tokio::task::spawn_blocking(move || deletion::clear(&aside, folder).map_err(|e| e.to_string()))
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()));
            let (worker, took) = (deletion.worker.display().to_string(), began.elapsed().as_millis());
            match outcome {
                Ok(()) => {
                    crate::log!("worker {worker}: files removed ({took}ms)");
                    daemon.worker_cleared(&deletion).await;
                    let _ = done.send(Ok(()));
                    // A creation there may just have made the folder this removes when it's empty.
                    let _held = daemon.worker_locks.hold(&deletion.source).await;
                    let _ = tokio::task::spawn_blocking(move || deletion::tidy(&deletion.aside)).await;
                }
                Err(e) => {
                    let message = format!("what's left is in {}: {e}", deletion.aside.display());
                    crate::log!("worker {worker}: not all of its files were removed ({took}ms): {message}");
                    let event = DeletionEvent::NotCleared {
                        message: message.clone(),
                    };
                    daemon.advance_deletion(&mut lock(&daemon.deletions), &mut deletion, event);
                    let _ = daemon.list_changed.send(());
                    if let Some(key) = daemon.deletion_session(&deletion) {
                        let trigger = Trigger::ClearFailed {
                            message: message.clone(),
                        };
                        daemon.attention(key, Attention::Happened(trigger));
                    }
                    let _ = done.send(Err(message));
                }
            }
        });
        cleared
    }

    /// The worker's files are gone: its sessions are archived or deleted, a parent's chat goes to its project's History,
    /// and then its deletion is over, so they're never listed as anything but deleting meanwhile. Done again after a
    /// restart, it changes nothing.
    async fn worker_cleared(self: &Arc<Self>, deletion: &WorkerDeletion) {
        if deletion.holds_worker() {
            let held = self.hold_worker_sessions(&deletion.source, &deletion.name).await;
            // The parent's work is done: its chat goes with the worker's sessions. One that went on elsewhere since stays;
            // one whose session was discarded has none.
            let elsewhere = |key| self.records.get(key).is_some() && !held.has(key);
            let retiring = self
                .worker_parent_chat(&deletion.source, deletion.item.as_deref())
                .filter(|chat| !chat.session.is_some_and(elsewhere));
            self.archive_worker_sessions(deletion, held);
            if let Some(chat) = retiring {
                self.retire_chat(chat);
            }
            self.merge_queue_agents_gone();
        }
        self.forget_deletion(&mut lock(&self.deletions), &deletion.aside);
        let _ = self.list_changed.send(());
    }

    /// Takes `event` and saves the deletion.
    fn advance_deletion(&self, deletions: &mut Deletions, deletion: &mut WorkerDeletion, event: DeletionEvent) {
        match deletion.state.next(event) {
            Ok(state) => deletion.state = state,
            Err(e) => crate::log!("worker {}: {e}", deletion.worker.display()),
        }
        self.save_deletion(deletions, deletion);
    }

    /// [`Daemon::deletion_failed`] for `asked`, because of `target`, itself or a child's worker.
    fn target_failed(self: &Arc<Self>, asked: &Path, target: &WorkerDeletion, message: String) -> WorkerRefusal {
        let message = match target.worker == asked {
            true => message,
            false => format!("the child worker {} wasn't deleted: {message}", target.name),
        };
        self.deletion_failed(asked, message)
    }

    /// The deletion of `asked` failed: its worker says so until the user keeps it or deletes it again, and they're told.
    fn deletion_failed(self: &Arc<Self>, asked: &Path, message: String) -> WorkerRefusal {
        let failed = self.end_deletion(asked, Some(&message));
        if let Some(key) = failed.and_then(|deletion| self.deletion_session(&deletion)) {
            let trigger = Trigger::DeleteFailed {
                message: message.clone(),
            };
            self.attention(key, Attention::Happened(trigger));
        }
        WorkerRefusal::Failed { message }
    }

    /// Ends the deletion of `asked` with the workers that are still there: they stay. With a `failure`, the one asked
    /// for keeps it, and that deletion is the answer.
    fn end_deletion(&self, asked: &Path, failure: Option<&str>) -> Option<WorkerDeletion> {
        let mut deletions = lock(&self.deletions);
        let mut failed = None;
        for mut deletion in deletions.left_of(asked) {
            match failure {
                Some(message) if deletion.worker == asked => {
                    let event = DeletionEvent::Failed {
                        message: message.to_string(),
                    };
                    self.advance_deletion(&mut deletions, &mut deletion, event);
                    failed = Some(deletion);
                }
                Some(_) | None => self.forget_deletion(&mut deletions, &deletion.aside),
            }
        }
        failed
    }

    /// The session a failed deletion is told in: a parent's chat's when it runs in the worker, else the worker's most
    /// recently active one.
    fn deletion_session(&self, deletion: &WorkerDeletion) -> Option<SessionKey> {
        let mut there: Vec<session::Record> = self
            .records
            .in_worker(&deletion.source, &deletion.name)
            .into_iter()
            .filter(|r| r.workspace().is_some())
            .collect();
        there.sort_by_key(|r| (!standalone(r), r.message_at, r.updated_at, r.key));
        there.last().map(|r| r.key)
    }

    /// Stops every pi in the workers or in a folder inside them, at once; how many there were.
    async fn stop_sessions_in(&self, targets: &[WorkerDeletion]) -> usize {
        let handles: Vec<_> = lock(&self.sessions)
            .values()
            .filter(|s| {
                let workspace = s.snapshot().workspace;
                targets.iter().any(|t| workspace.starts_with(&t.worker))
            })
            .cloned()
            .collect();
        let count = handles.len();
        let mut stops = tokio::task::JoinSet::new();
        for handle in handles {
            stops.spawn(async move {
                let began = Instant::now();
                handle.stop(StopReason::Requested).await;
                let took = began.elapsed().as_millis();
                crate::log!("session {}: stopped for its worker's deletion ({took}ms)", handle.key);
            });
        }
        while stops.join_next().await.is_some() {}
        count
    }

    /// Replaces what's known of a deletion. A failed write is logged: this run goes on with what it knows.
    fn save_deletion(&self, deletions: &mut Deletions, deletion: &WorkerDeletion) {
        if let Some(known) = deletions.known.iter_mut().find(|d| d.aside == deletion.aside) {
            *known = deletion.clone();
        }
        if let Err(e) = lock(&self.state).put_worker_deletion(deletion) {
            crate::log!("worker {}: can't save its deletion: {e}", deletion.worker.display());
        }
    }

    fn forget_deletion(&self, deletions: &mut Deletions, aside: &Path) {
        deletions.known.retain(|d| d.aside != aside);
        if let Err(e) = lock(&self.state).drop_worker_deletion(aside) {
            crate::log!("{}: can't forget its deletion: {e}", aside.display());
        }
    }

    /// What the apps' confirmation shows for the worker at `path`.
    pub async fn worker_delete_reply(self: &Arc<Self>, path: PathBuf) -> Result<DeleteCheckReply> {
        match self.deletion_at(&path).map(|d| d.state) {
            Some(DeletionState::Deleting | DeletionState::Clearing | DeletionState::NotCleared { .. }) => {
                return Ok(DeleteCheckReply::Deleting);
            }
            Some(DeletionState::Failed { .. }) | None => {}
        }
        if crate::project::gone_worker_source(&path).is_some() {
            return Ok(DeleteCheckReply::Gone);
        }
        match self.worker_delete_check(path.clone()).await {
            Ok(check) => Ok(DeleteCheckReply::Ready(Box::new(check))),
            // Deleted while it was looked at.
            Err(_) if crate::project::gone_worker_source(&path).is_some() => Ok(DeleteCheckReply::Gone),
            Err(refusal) => Err(refusal),
        }
    }

    /// What deleting the worker at `path` would do: its sessions and the work it would lose, and each of its children's
    /// workers deleted with it (a parent's).
    pub async fn worker_delete_check(self: &Arc<Self>, path: PathBuf) -> Result<DeleteCheck> {
        let daemon = self.clone();
        let worker = blocking(move || daemon.worker_info(&path)).await?;
        let name = worker_name(&worker)?;
        let contents = self.worker_contents(&worker, &name).await?;
        let mut seen = DeleteSeen {
            contents: contents.seen(),
            children: Vec::new(),
        };
        let mut children = Vec::new();
        for child in self.child_workers(&worker).await? {
            let name = worker_name(&child.worker)?;
            let contents = self.worker_contents(&child.worker, &name).await?;
            seen.children.push(SeenWorker {
                path: child.worker.path.clone(),
                contents: contents.seen(),
            });
            children.push(DeleteCheckChild {
                chat: contents.chat,
                sessions: contents.sessions,
                leftovers: contents.leftovers,
                reference: child.reference,
                unfinished: child.unfinished,
                worker: DeleteCheckWorker {
                    name,
                    path: child.worker.path,
                    label: Some(child.worker.label).filter(|l| !l.is_empty()),
                },
            });
        }
        Ok(DeleteCheck {
            worker: DeleteCheckWorker {
                name,
                path: worker.path,
                label: Some(worker.label).filter(|l| !l.is_empty()),
            },
            sessions: contents.sessions,
            chat: contents.chat,
            leftovers: contents.leftovers,
            children,
            seen,
        })
    }

    async fn worker_contents(&self, worker: &WorkerInfo, name: &str) -> Result<WorkerContents> {
        let path = worker.path.clone();
        // The folder first: what's found after it is that folder's, or the deletion finds another one there.
        let (folder, leftovers) =
            blocking(move || Ok((folder_at(&path)?, crate::project::worker_leftovers(&path)))).await?;
        Ok(WorkerContents {
            folder,
            sessions: self.delete_check_sessions(worker, name),
            chat: self.delete_check_chat(worker),
            leftovers,
        })
    }

    /// What session `key` is doing, as the session list shows it.
    fn session_now(&self, key: SessionKey) -> SessionNow {
        self.session_entry(key)
            .map_or(SessionNow::Stopped, |entry| SessionNow::of(&entry.state))
    }

    /// The parent's chat that runs in `worker`, as a deletion's check names it.
    fn delete_check_chat(&self, worker: &WorkerInfo) -> Option<DeleteCheckChat> {
        self.worker_parent_chat(&worker.source, worker.item_id.as_deref())
            .map(|chat| DeleteCheckChat {
                chat: chat.id,
                name: crate::daemon::chats::chat_name(&chat.scope),
                now: chat.session.map_or(SessionNow::Stopped, |key| self.session_now(key)),
                flag: chat.session.and_then(|key| self.shown_flags().remove(&key)),
                session: chat.session,
            })
    }

    /// The user's own sessions in `source`'s worker `name` as it is now: not a chat's, and none that's archived.
    fn own_sessions(&self, source: &Path, name: &str) -> impl Iterator<Item = session::Record> {
        self.records
            .in_worker(source, name)
            .into_iter()
            .filter(standalone)
            .filter(|record| match record.placement {
                Placement::Worker {
                    worker: WorkerPlacement::Archived { .. },
                } => false,
                Placement::Source { .. } | Placement::Worker { .. } => true,
            })
    }

    /// Whether `deletion` lists every session its worker has now.
    fn lists_all_sessions(&self, deletion: &WorkerDeletion) -> bool {
        self.own_sessions(&deletion.source, &deletion.name)
            .all(|record| deletion.listed.contains(&record.key))
    }

    /// The user's sessions in `worker`, with what its deletion does to each. A chat's own session is the chat's: it goes
    /// to History with it, never deleted with the worker's.
    fn delete_check_sessions(&self, worker: &WorkerInfo, name: &str) -> Vec<DeleteCheckSession> {
        let mut flags = self.shown_flags();
        self.own_sessions(&worker.source, name)
            .map(|record| DeleteCheckSession {
                now: self.session_now(record.key),
                fate: match record.placement.file() {
                    Some(_) => SessionFate::Archived,
                    None => SessionFate::Removed,
                },
                flag: flags.remove(&record.key),
                key: record.key,
                title: record.title,
            })
            .collect()
    }

    /// The flagged sessions in `worker`, and its parent's chat when it's flagged, a line each: `Fix login: On Hold: waiting
    /// for the review`.
    fn flagged_in(&self, worker: &WorkerInfo, name: &str) -> Vec<String> {
        let chat = self.delete_check_chat(worker);
        self.delete_check_sessions(worker, name)
            .into_iter()
            .map(|s| (s.title.unwrap_or_else(|| format!("Session {}", s.key)), s.flag))
            .chain(chat.map(|chat| (chat.name, chat.flag)))
            .filter_map(|(title, flag)| Some(format!("{title}: {}", flag?)))
            .collect()
    }

    /// The workers of `worker`'s item's children, when it's a parent's: every child item the relations record under it
    /// (a nested parent Task's children too), each that has a worker of the same source, deepest first.
    async fn child_workers(self: &Arc<Self>, worker: &WorkerInfo) -> Result<Vec<ChildWorker>> {
        let Some(item) = worker
            .item_id
            .as_deref()
            .and_then(crate::relations::TrackerItemId::parse)
        else {
            return Ok(Vec::new());
        };
        let parents = self.parents(&worker.source);
        let daemon = self.clone();
        let from = worker.source.clone();
        let workers = blocking(move || daemon.source_workers(&from)).await?;
        let mut found = Vec::new();
        collect_children(&item, &parents, &mut Vec::new(), &mut found);
        Ok(found
            .into_iter()
            .filter_map(|child| {
                let id = child.to_string();
                let worker = workers
                    .iter()
                    .find(|w| w.item_id.as_deref() == Some(id.as_str()))?
                    .clone();
                let kept = self.kept_tracker_item(&child);
                let unfinished = match self.item_status(&worker.source, &child) {
                    Some(crate::relations::TrackerItemStatus::Lifecycle {
                        lifecycle: crate::relations::Lifecycle::Done | crate::relations::Lifecycle::Canceled,
                    }) => false,
                    Some(crate::relations::TrackerItemStatus::Lifecycle {
                        lifecycle:
                            crate::relations::Lifecycle::Backlog
                            | crate::relations::Lifecycle::Todo
                            | crate::relations::Lifecycle::InProgress
                            | crate::relations::Lifecycle::InReview,
                    })
                    | Some(crate::relations::TrackerItemStatus::Unmapped { .. })
                    | None => true,
                };
                Some(ChildWorker {
                    worker,
                    reference: kept.and_then(|view| view.item.reference),
                    unfinished,
                })
            })
            .collect())
    }

    /// Refuses a confirmed deletion when a worker changed since the user saw it: the parent's (`role`) against `seen`
    /// itself, a child's against its entry. A child's worker the confirmation didn't show is a change. Returns what's in
    /// the worker, all of it seen.
    async fn check_seen(
        &self,
        worker: &WorkerInfo,
        name: &str,
        role: DeleteRole,
        seen: &DeleteSeen,
    ) -> Result<SeenContents> {
        let shown = match role {
            DeleteRole::Parent => Some(&seen.contents),
            DeleteRole::Child => seen
                .children
                .iter()
                .find(|child| child.path == worker.path)
                .map(|child| &child.contents),
        };
        let now = self.worker_contents(worker, name).await?.seen();
        match shown {
            Some(shown) if shown.covers(&now) => Ok(now),
            Some(_) | None => Err(WorkerRefusal::Changed {
                path: worker.path.clone(),
            }),
        }
    }
}

/// `path` as the deletions name it, also once nothing is there any more.
fn canonical(path: &Path) -> PathBuf {
    let gone = || Some(std::fs::canonicalize(path.parent()?).ok()?.join(path.file_name()?));
    std::fs::canonicalize(path)
        .ok()
        .or_else(gone)
        .unwrap_or_else(|| path.to_path_buf())
}

/// Which worker of a deletion a check is about: the one the user asked to delete, or one of its children's.
#[derive(Debug, Clone, Copy)]
enum DeleteRole {
    Parent,
    Child,
}

/// A child's worker found under a parent's.
struct ChildWorker {
    worker: WorkerInfo,
    reference: Option<String>,
    /// Its item isn't Done or Canceled as last kept.
    unfinished: bool,
}

impl ChildWorker {
    /// How a refusal names it: its item's reference and its worker's folder, and whether its work may be unfinished.
    fn line(&self) -> String {
        let name = self
            .worker
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let reference = self.reference.as_deref().map(|r| format!("{r} ")).unwrap_or_default();
        match self.unfinished {
            true => format!("{reference}{name} (not done)"),
            false => format!("{reference}{name}"),
        }
    }
}

/// Adds `item`'s children to `found`, each nested parent's children before the parent itself, so a deletion removes the
/// deepest first. `seen` guards against a cycle in the records.
fn collect_children(
    item: &crate::relations::TrackerItemId,
    parents: &[crate::relations::ParentRecord],
    seen: &mut Vec<crate::relations::TrackerItemId>,
    found: &mut Vec<crate::relations::TrackerItemId>,
) {
    if seen.contains(item) {
        return;
    }
    seen.push(item.clone());
    let Some(parent) = parents.iter().find(|p| &p.item == item) else {
        return;
    };
    for child in &parent.children {
        collect_children(child, parents, seen, found);
        if !found.contains(child) && child != item {
            found.push(child.clone());
        }
    }
}

/// Whether a record is the user's own session, not a chat's: only those are in a deletion's confirmation.
fn standalone(record: &crate::session::Record) -> bool {
    match record.owner {
        crate::session::Owner::Standalone => true,
        crate::session::Owner::Chat { .. } => false,
    }
}

/// A worker's folder name: its name in its sessions.
fn worker_name(worker: &WorkerInfo) -> Result<String> {
    worker
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| WorkerRefusal::NotAWorker {
            path: worker.path.clone(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A confirmation holds while nothing the user didn't see is there: a session that began working is a change, one
    /// that finished isn't.
    #[test]
    fn a_confirmation_covers_what_it_showed() {
        let folder = FolderId::made_up(1, 7);
        let contents = |sessions: &[SessionKey], busy: &[SessionKey], leftovers: &str| SeenContents {
            folder,
            sessions: sessions.to_vec(),
            busy: busy.to_vec(),
            leftovers: leftovers.into(),
        };
        let shown = contents(&[1, 2], &[2], "a");
        assert!(shown.covers(&contents(&[2, 1], &[2], "a")));
        assert!(shown.covers(&contents(&[1, 2], &[], "a")), "it finished");
        assert!(!shown.covers(&contents(&[1, 2], &[1, 2], "a")), "another began");
        assert!(!shown.covers(&contents(&[1, 2, 3], &[2], "a")), "a new session");
        assert!(!shown.covers(&contents(&[1], &[], "a")), "one left");
        assert!(!shown.covers(&contents(&[1, 2], &[2], "b")), "other work");
        let elsewhere = SeenContents {
            folder: FolderId::made_up(1, 8),
            ..shown.clone()
        };
        assert!(!shown.covers(&elsewhere), "another folder");
    }

    #[test]
    fn an_answer_covers_the_folder_it_was_about() {
        let (asked, other) = (FolderId::made_up(1, 7), FolderId::made_up(1, 8));
        assert!(AskedFolder::Only(asked).covers(asked));
        assert!(!AskedFolder::Only(asked).covers(other));
        assert!(!AskedFolder::Gone.covers(asked));
        assert!(AskedFolder::Any.covers(asked));
    }

    /// A parent's children, a nested parent Task's before the nested parent, and none for an item that isn't a parent.
    #[test]
    fn a_parents_children_deepest_first() {
        let id = |n: u64| crate::relations::TrackerItemId::parse(&format!("github:o/r#{n}")).unwrap();
        let parent = |n: u64, kind, children: Vec<u64>| crate::relations::ParentRecord {
            item: id(n),
            reference: Some(format!("#{n}")),
            title: "P".into(),
            kind,
            children: children.into_iter().map(id).collect(),
            status: None,
        };
        // Epic #10: Task #11 and parent Task #12, whose children are #13 and #14.
        let parents = [
            parent(10, crate::relations::ParentKind::Epic, vec![11, 12]),
            parent(12, crate::relations::ParentKind::Task, vec![13, 14]),
        ];
        let children = |n| {
            let mut found = Vec::new();
            collect_children(&id(n), &parents, &mut Vec::new(), &mut found);
            found
        };
        assert_eq!(children(10), [id(11), id(13), id(14), id(12)]);
        assert_eq!(children(12), [id(13), id(14)]);
        assert!(children(11).is_empty(), "a Task isn't a parent");
    }
}
