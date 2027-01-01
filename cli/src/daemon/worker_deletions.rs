//! Deleting workers, for every caller. A deletion is accepted after quick local checks, kept, and carried out in the
//! background: its sessions stop, its clone is moved aside (`project/deletion.rs`), its files are removed, and then its
//! sessions leave the list. The apps don't wait for it: the session list shows it until its files are gone, and a failure
//! is a notification. The control socket and a session's agent run the same deletion and wait until the clone is moved
//! aside.
//!
//! What's deleted is what the user was shown ([`DeleteSeen`]): it's compared when a deletion is accepted, and the work again
//! once the sessions and their processes ended, right before the clones are moved. A difference refuses, and nothing is
//! deleted. A deletion is known by its clone's folder number, and takes the sessions that ran in that folder.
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
    clone_members::{self, ChatFate, ChatThere, CloneMembers, PlaceOf, Running},
    places,
    route::{HeldSessions, RouteError},
    workers::blocking,
};
use crate::{
    notifications::Trigger,
    project::{
        Leftovers, WorkerInfo, WorkerRefusal,
        deletion::{
            self, Agreed, CloneAt, DeleteSeen, DeletionEvent, DeletionState, FolderOnDisk, SeenChat, SeenContents,
            SeenPrompt, SeenSession, SeenWorker, Shown, WorkerDeletion, WorkerSessions,
        },
        identity::FolderId,
    },
    session::{
        self, ListedState, Placement, SessionKey, SessionStatus, StopReason, WorkerPlacement, flag::ShownFlag, lock,
    },
    state::StateError,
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

/// The deletions that aren't over, as saved, and the runs carrying them out, by the folder of the worker each was asked for.
#[derive(Default)]
pub(super) struct Deletions {
    known: Vec<WorkerDeletion>,
    /// The sessions each is about (`CloneMembers::of`), by its folder: none joins once it's accepted.
    sessions: HashMap<FolderId, Vec<SessionKey>>,
    running: HashMap<FolderId, watch::Receiver<Outcome>>,
    /// How often something joined a worker (`Daemon::join_worker`): what was looked at before one is looked at again.
    joined: u64,
}

impl Deletions {
    /// The run that deletes the clone `folder`, as the one asked for or with its parent's.
    fn running_for(&self, folder: FolderId) -> Option<watch::Receiver<Outcome>> {
        self.known
            .iter()
            .find(|d| d.folder == folder && matches!(d.state, DeletionState::Deleting))
            .and_then(|d| self.running.get(&d.asked))
            .cloned()
    }

    fn state_of(&self, folder: FolderId) -> Option<&DeletionState> {
        self.known.iter().find(|d| d.folder == folder).map(|d| &d.state)
    }

    /// The deletion that has the worker at `path`.
    fn of_worker(&self, path: &Path) -> Option<&WorkerDeletion> {
        self.known.iter().find(|d| d.worker == path && d.holds_worker())
    }

    /// The deletion that has `project`'s worker `name`: nothing may start there by that name.
    fn of_place(&self, project: &Path, name: &str) -> Option<&WorkerDeletion> {
        self.known
            .iter()
            .find(|d| d.source == project && d.name == name && d.holds_worker())
    }

    /// The deletion of the worker at `path` that failed.
    fn failed(&self, path: &Path) -> Option<&WorkerDeletion> {
        self.known
            .iter()
            .find(|d| d.worker == path && matches!(d.state, DeletionState::Failed { .. }))
    }

    /// What's left to do of the deletion of `asked`, in order: the deepest children first.
    fn left_of(&self, asked: FolderId) -> Vec<WorkerDeletion> {
        let mut left: Vec<WorkerDeletion> = self
            .known
            .iter()
            .filter(|d| d.asked == asked && matches!(d.state, DeletionState::Deleting))
            .cloned()
            .collect();
        left.sort_by_key(|d| d.position);
        left
    }

    /// Keeps `deletion` in place of what was known of its folder's.
    fn keep(&mut self, deletion: WorkerDeletion) {
        self.known.retain(|d| d.folder != deletion.folder);
        self.known.push(deletion);
    }

    fn forget(&mut self, folder: FolderId) {
        self.sessions.remove(&folder);
        self.known.retain(|d| d.folder != folder);
    }
}

/// How a worker deletion was agreed to.
#[derive(Debug, Clone)]
pub enum DeleteConsent {
    /// `piton worker delete` and an agent's `delete_worker`: a parent's worker with children's workers refuses unless
    /// `with_children`, and leftovers and flagged sessions refuse together unless `force`. Each refusal carries what it's
    /// about, which comes back as `seen` with the user's yes: what's there has to be that still. Without it, the flags mean
    /// whatever is there.
    Flags {
        with_children: bool,
        force: bool,
        seen: Option<DeleteSeen>,
    },
    /// The apps: the user saw `seen` (from [`Daemon::worker_delete_check`]) and confirmed it, with whether to delete the
    /// worker's sessions too.
    Confirmed { seen: DeleteSeen, sessions: WorkerSessions },
}

impl DeleteConsent {
    /// What the user was shown, and how much of it they answered.
    fn seen(&self) -> Option<(&DeleteSeen, Shown)> {
        match self {
            DeleteConsent::Flags { force: true, seen, .. } => Some((seen.as_ref()?, Shown::Everything)),
            DeleteConsent::Flags {
                with_children: true,
                seen,
                ..
            } => Some((seen.as_ref()?, Shown::Children)),
            DeleteConsent::Flags { seen, .. } => Some((seen.as_ref()?, Shown::Worker)),
            DeleteConsent::Confirmed { seen, .. } => Some((seen, Shown::Everything)),
        }
    }

    /// The work that may be lost of the worker at `path`.
    fn agreed(&self, path: &Path) -> Agreed {
        match self {
            DeleteConsent::Flags { force: false, .. } => Agreed::Nothing,
            DeleteConsent::Flags {
                force: true,
                seen: None,
                ..
            } => Agreed::Whatever,
            DeleteConsent::Flags {
                force: true,
                seen: Some(seen),
                ..
            }
            | DeleteConsent::Confirmed { seen, .. } => Agreed::Shown(seen.contents_of(path).work.clone()),
        }
    }

    fn sessions(&self) -> WorkerSessions {
        match self {
            DeleteConsent::Flags { .. } => WorkerSessions::Archive,
            DeleteConsent::Confirmed { sessions, .. } => *sessions,
        }
    }
}

/// What deleting a worker would do, for the apps' confirmation.
#[derive(Debug, Clone, Serialize)]
pub struct DeleteCheck {
    pub worker: DeleteCheckWorker,
    /// Every session in the worker, with what the deletion does to it.
    pub sessions: Vec<DeleteCheckSession>,
    /// The parent's chat that runs in the worker (its item's), which moves to the project's History with it. In a clone Piton
    /// has no record of, the chat whose session is there: that session is archived, and the chat stays.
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

/// A chat that runs in a worker being deleted: its id, the name the apps show, what its session is doing, and what becomes of
/// it.
#[derive(Debug, Clone, Serialize)]
pub struct DeleteCheckChat {
    pub chat: crate::chat::ChatId,
    pub name: String,
    pub now: SessionNow,
    pub fate: ChatFate,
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
    /// Its box has a prompt that was never sent, which nothing shows any more afterwards.
    #[serde(serialize_with = "whether_some")]
    pub unsent: Option<SeenPrompt>,
    /// pi's file it's on, and when its newest message came.
    #[serde(skip)]
    pub conversation: Option<PathBuf>,
    #[serde(skip)]
    pub newest: Option<u64>,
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
    clone: FolderOnDisk,
    sessions: Vec<DeleteCheckSession>,
    chat: Option<DeleteCheckChat>,
    leftovers: Leftovers,
}

impl WorkerContents {
    /// What each session in it is doing, its parent's chat's included.
    fn now(&self) -> impl Iterator<Item = (SessionKey, SessionNow)> {
        let chat = self.chat.iter().filter_map(|chat| Some((chat.session?, chat.now)));
        self.sessions.iter().map(|s| (s.key, s.now)).chain(chat)
    }

    /// Whether an agent works in it.
    fn working(&self) -> bool {
        self.now().any(|(_, now)| now == SessionNow::Working)
    }

    fn seen(&self) -> SeenContents {
        let chat = self.chat.iter().filter(|chat| chat.flag.is_some());
        let flagged = self.sessions.iter().filter(|s| s.flag.is_some()).map(|s| s.key);
        SeenContents {
            folder: self.clone,
            sessions: self.sessions.iter().map(DeleteCheckSession::seen).collect(),
            chat: self.chat.as_ref().map(|chat| SeenChat {
                chat: chat.chat,
                session: chat.session,
            }),
            busy: self.now().filter(|(_, now)| now.busy()).map(|(key, _)| key).collect(),
            flagged: flagged.chain(chat.filter_map(|chat| chat.session)).collect(),
            unsent: self.sessions.iter().filter_map(|s| s.unsent.clone()).collect(),
            work: self.leftovers.seen(self.working()),
        }
    }

    /// Its work that would be lost, a line each.
    fn lines(&self) -> Vec<String> {
        let mut lines = self.leftovers.lines();
        if !lines.is_empty() && self.working() {
            lines.push("An agent is still working in it: its further edits to these files are lost too.".into());
        }
        let unsent: Vec<String> = self
            .sessions
            .iter()
            .filter(|s| s.unsent.is_some())
            .map(|s| s.name())
            .collect();
        if !unsent.is_empty() {
            lines.push("Prompts that were never sent, in the boxes of:".into());
            lines.extend(unsent);
        }
        lines
    }

    /// Its flagged sessions, and its parent's chat when it's flagged, a line each: `Fix login: On Hold: waiting for the
    /// review`.
    fn flagged(&self) -> Vec<String> {
        let sessions = self.sessions.iter().map(|s| (s.name(), &s.flag));
        let chat = self.chat.iter().map(|chat| (chat.name.clone(), &chat.flag));
        sessions
            .chain(chat)
            .filter_map(|(title, flag)| Some(format!("{title}: {}", flag.as_ref()?)))
            .collect()
    }
}

/// The apps are told that there is one: what the confirmation sends back of it is in its `seen`.
fn whether_some<S: serde::Serializer>(
    prompt: &Option<SeenPrompt>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.serialize_bool(prompt.is_some())
}

impl DeleteCheckSession {
    fn name(&self) -> String {
        self.title.clone().unwrap_or_else(|| format!("Session {}", self.key))
    }

    fn seen(&self) -> SeenSession {
        SeenSession {
            key: self.key,
            conversation: self.conversation.clone(),
            newest: self.newest,
        }
    }
}

/// One worker of a deletion, looked at.
struct LookedAt {
    worker: WorkerInfo,
    name: String,
    contents: WorkerContents,
}

/// Everything a deletion would take: the worker it's asked for, and its children's.
struct Look {
    asked: LookedAt,
    /// In the order they're deleted, the deepest first.
    children: Vec<(ChildItem, LookedAt)>,
}

impl Look {
    /// Every worker, in the order they're deleted: the one asked for last.
    fn workers(&self) -> impl Iterator<Item = &LookedAt> {
        self.children
            .iter()
            .map(|(_, at)| at)
            .chain(std::iter::once(&self.asked))
    }

    /// What a confirmation or a refusal of it sends back.
    fn seen(&self) -> DeleteSeen {
        DeleteSeen {
            contents: self.asked.contents.seen(),
            children: self
                .children
                .iter()
                .map(|(_, at)| SeenWorker {
                    path: at.worker.path.clone(),
                    contents: at.contents.seen(),
                })
                .collect(),
        }
    }

    /// Refuses what `consent` doesn't cover: first when it isn't what the user was shown, then what they have to be asked
    /// about. Everything of a kind at once, each worker's work under its name when there are several, so a yes answers for
    /// nothing that wasn't shown.
    fn refuse(&self, consent: &DeleteConsent) -> Result<()> {
        let path = self.asked.worker.path.clone();
        let now = self.seen();
        if let Some((seen, shown)) = consent.seen()
            && !seen.covers(&now, shown, consent.sessions())
        {
            return Err(WorkerRefusal::Changed { path });
        }
        let (with_children, force) = match consent {
            DeleteConsent::Flags {
                with_children, force, ..
            } => (*with_children, *force),
            DeleteConsent::Confirmed { .. } => (true, true),
        };
        if !with_children && !self.children.is_empty() {
            return Err(WorkerRefusal::HasChildren {
                path,
                children: self.children.iter().map(|(item, at)| item.line(&at.name)).collect(),
                seen: now.encode(),
            });
        }
        if force {
            return Ok(());
        }
        let (mut lines, mut flagged) = (Vec::new(), Vec::new());
        for at in self.workers() {
            let work = at.contents.lines();
            if !work.is_empty() && !self.children.is_empty() {
                lines.push(format!("In worker {}:", at.name));
            }
            lines.extend(work);
            flagged.extend(at.contents.flagged());
        }
        match lines.is_empty() && flagged.is_empty() {
            true => Ok(()),
            false => Err(WorkerRefusal::Leftovers {
                path,
                lines,
                flagged,
                seen: now.encode(),
            }),
        }
    }
}

type Result<T> = std::result::Result<T, WorkerRefusal>;

fn refused(e: impl std::fmt::Display) -> WorkerRefusal {
    WorkerRefusal::Failed { message: e.to_string() }
}

impl Daemon {
    /// Reads the deletions that weren't over when the daemon stopped. Before the sessions: one whose worker is being
    /// deleted isn't resumed.
    pub(super) fn load_deletions(&self) -> std::result::Result<(), crate::state::StateError> {
        let known = lock(&self.state).worker_deletions()?;
        lock(&self.deletions).known = known;
        Ok(())
    }

    /// Whose sessions each of them is about, once the sessions are loaded.
    pub(super) fn load_deletion_sessions(&self) -> std::result::Result<(), StateError> {
        let mut deletions = lock(&self.deletions);
        let sessions = deletions
            .known
            .iter()
            .map(|deletion| Ok((deletion.folder, self.sessions_there(deletion)?)));
        deletions.sessions = sessions.collect::<std::result::Result<_, StateError>>()?;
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
                    self.deletion_over(&mut deletions, &deletion);
                }
                DeletionState::Failed { .. } => {}
            }
        }
        for asked in asked {
            crate::log!("folder {}: going on with its worker's deletion", asked.0);
            self.start_deletion(&mut deletions, asked);
        }
    }

    /// Deletes a worker and waits until its clone is moved aside; its files may still be going. For one whose files
    /// couldn't all be removed, tries again and waits for that.
    pub async fn delete_worker(self: &Arc<Self>, path: PathBuf, consent: DeleteConsent) -> Result<Deleted> {
        if let Some(cleared) = self.clear_worker(&path) {
            return cleared_at(path, cleared).await;
        }
        match self.accept_deletion(path, consent).await? {
            Accepted::Deleting(outcome) => moved(outcome).await,
            // Deleted already, from another client say: what was asked for.
            Accepted::Clearing | Accepted::Gone => Ok(Deleted { stopped: 0 }),
        }
    }

    /// Joins the deletion of a worker that was gone from `path` when it was asked for, or tries again to remove what's left
    /// of it. No other worker, made there since, is deleted.
    pub async fn finish_deletion(self: &Arc<Self>, path: PathBuf) -> Result<Deleted> {
        if let Some(cleared) = self.clear_worker(&path) {
            return cleared_at(path, cleared).await;
        }
        if let Some(outcome) = self.running_deletion(&places::worker_path(&path)) {
            return moved(outcome).await;
        }
        match self.moved_aside(&path) {
            Some(_) => Ok(Deleted { stopped: 0 }),
            None => Err(WorkerRefusal::Changed { path }),
        }
    }

    /// Tries again to remove what's left of the worker that was at `path`; what comes of it. `None` when its deletion
    /// left nothing to try again.
    pub fn clear_worker(self: &Arc<Self>, path: &Path) -> Option<oneshot::Receiver<Cleared>> {
        let mut deletions = lock(&self.deletions);
        let deletion = deletions.of_worker(&places::worker_path(path))?.clone();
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
            Err(refusal) => match self.running_deletion(&places::worker_path(&path)) {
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
                places::deleted_workers_source(path).map(|_| Accepted::Gone)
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
        let worker = blocking(move || daemon.found_worker(&path)).await?;
        if let Some(running) = self.running_deletion(&worker.path) {
            return Ok(running);
        }
        let look = self.look(worker).await?;
        look.refuse(&consent)?;
        let asked = look.asked.contents.folder;
        let now = session::now_ms();
        let mut accepted = Vec::new();
        for at in look.workers() {
            let info = at.worker.clone();
            let info = blocking(move || crate::project::check_removable(&info).map(|()| info)).await?;
            let aside = deletion::aside_of(&info.path, now).ok_or_else(|| WorkerRefusal::NotAWorker {
                path: info.path.clone(),
            })?;
            let listed = match consent.sessions() {
                WorkerSessions::Archive => Vec::new(),
                WorkerSessions::Delete => at.contents.sessions.iter().map(DeleteCheckSession::seen).collect(),
            };
            accepted.push(WorkerDeletion {
                folder: at.contents.folder,
                clone: at.contents.clone,
                agreed: consent.agreed(&info.path),
                worker: info.path,
                source: info.source,
                name: at.name.clone(),
                item: info.item_id,
                aside,
                asked,
                // Given once it's settled which of them go (`in_order`).
                position: 0,
                sessions: consent.sessions(),
                listed,
                state: DeletionState::Deleting,
            });
        }
        // mise, for the workers' trust, enabled but not installed refuses the deletion.
        self.worker_mise()?;

        // What the disk says, before anything is held. When something joined a worker meanwhile, it's looked at again.
        let (mut deletions, running) = loop {
            let joined = lock(&self.deletions).joined;
            let running = self.running();
            let deletions = lock(&self.deletions);
            if deletions.joined == joined {
                break (deletions, running);
            }
        };
        // Another request may have been accepted meanwhile.
        if let Some(running) = deletions.running_for(asked) {
            return Ok(running);
        }
        // A child being deleted on its own goes on so.
        accepted.retain(|d| deletions.running_for(d.folder).is_none());
        in_order(&mut accepted);
        // Files are left of an earlier one: its record is all that knows where.
        for deletion in &accepted {
            if let Some(DeletionState::Clearing | DeletionState::NotCleared { .. }) =
                deletions.state_of(deletion.folder)
            {
                return Err(refused(format!(
                    "an earlier deletion of {} isn't over: some of its files are still to be removed. Try again after Piton's \
                     next start",
                    deletion.worker.display()
                )));
            }
        }
        // Looked at once more, in one step with saving it: nothing joins these workers, and no chat or flag changes, in
        // between. Checking them all may have taken a while. Their work is compared again once their sessions ended.
        let sessions = self.members(|members| -> Result<Vec<_>> {
            let changed = || WorkerRefusal::Changed {
                path: look.asked.worker.path.clone(),
            };
            if let Some((seen, shown)) = consent.seen() {
                let now = accepted.iter().try_fold(seen.clone(), |now, deletion| {
                    let contents = contents_now(members, &running, deletion, seen.contents_of(&deletion.worker))?;
                    Ok::<_, WorkerRefusal>(now.with(&deletion.worker, contents))
                })?;
                if !seen.covers(&now, shown, consent.sessions()) {
                    return Err(changed());
                }
            }
            let mut sessions = Vec::new();
            for deletion in &accepted {
                // Nobody was asked about a flag or an unsent prompt that came since, whoever asks.
                if let DeleteConsent::Flags { force: false, .. } = consent {
                    let there = members.active(deletion, PlaceOf::Deletion).map_err(refused)?;
                    let flagged = members.flagged(&there).map_err(refused)?;
                    let unsent = members.unsent(deletion.folder).map_err(refused)?;
                    if !flagged.is_empty() || !unsent.is_empty() {
                        return Err(changed());
                    }
                }
                // Nor of a session that isn't the worker's, and it would lose its folder.
                if let Some(key) = members.stranger(deletion, &running).map_err(refused)? {
                    return Err(refused(format!(
                        "session {key} runs in {}, but isn't this worker's: it's from an earlier one of the same name. Stop \
                         it, then delete the worker again",
                        deletion.worker.display()
                    )));
                }
                sessions.push((deletion.folder, members.of(deletion, PlaceOf::Deletion).map_err(refused)?));
            }
            // One that failed, which couldn't be saved then, is replaced. Any other has its folder's row against it.
            let failed: Vec<FolderId> = accepted
                .iter()
                .map(|deletion| deletion.folder)
                .filter(|folder| matches!(deletions.state_of(*folder), Some(DeletionState::Failed { .. })))
                .collect();
            members.state.accept_worker_deletions(&accepted, &failed).map_err(refused)?;
            Ok(sessions)
        })?;
        crate::log!(
            "worker {}: deletion accepted, {} worker(s) ({}ms)",
            look.asked.worker.path.display(),
            accepted.len(),
            began.elapsed().as_millis()
        );
        for deletion in accepted {
            // An earlier try that failed there is over, also when it was for another folder.
            if let Some(failed) = deletions.failed(&deletion.worker).cloned()
                && failed.folder != deletion.folder
            {
                self.deletion_over(&mut deletions, &failed);
            }
            deletions.keep(deletion);
        }
        deletions.sessions.extend(sessions);
        let running = self.start_deletion(&mut deletions, asked);
        drop(deletions);
        let _ = self.list_changed.send(());
        Ok(running)
    }

    /// The user keeps a worker whose deletion failed: its sessions are as they were, stopped. Nothing to do for any
    /// other. When that can't be saved, the deletion stays failed: a restart would go on with it.
    pub fn keep_worker(&self, path: &Path) -> std::result::Result<(), StateError> {
        let mut deletions = lock(&self.deletions);
        // The path as it was saved first: a link may be there by now.
        let failed = deletions
            .failed(path)
            .or_else(|| deletions.failed(&places::worker_path(path)));
        let Some(deletion) = failed.cloned() else {
            return Ok(());
        };
        self.keep_failed(&mut deletions, &deletion)?;
        drop(deletions);
        let _ = self.list_changed.send(());
        Ok(())
    }

    fn keep_failed(&self, deletions: &mut Deletions, deletion: &WorkerDeletion) -> std::result::Result<(), StateError> {
        lock(&self.state).drop_worker_deletion(deletion.folder)?;
        deletions.forget(deletion.folder);
        crate::log!("worker {}: kept after its deletion failed", deletion.worker.display());
        Ok(())
    }

    /// The source of the worker that was at `path` when its deletion failed, whatever is there now.
    pub fn failed_deletion_source(&self, path: &Path) -> Option<PathBuf> {
        lock(&self.deletions).failed(path).map(|d| d.source.clone())
    }

    /// The user runs something in `project`'s worker `name`: refused while it's being deleted, until its files are gone.
    /// After a deletion that failed before anything was removed, using the worker keeps it.
    pub(super) fn enter_worker(&self, project: &Path, name: &str) -> std::result::Result<(), RouteError> {
        self.join_worker(project, name, || Ok(()))
    }

    /// [`Daemon::enter_worker`], then `work` before any deletion of the worker is accepted. Everything that puts a session into a
    /// worker's clone does it in here (a new session, one whose worker was just made, a file that's resumed, and a launch, which
    /// takes the clone it found), so a deletion is accepted for all of them or before any.
    pub(super) fn join_worker<T>(
        &self,
        project: &Path,
        name: &str,
        work: impl FnOnce() -> std::result::Result<T, RouteError>,
    ) -> std::result::Result<T, RouteError> {
        let mut deletions = lock(&self.deletions);
        deletions.joined += 1;
        if let Some(deletion) = deletions.of_place(project, name).cloned() {
            match &deletion.state {
                DeletionState::Deleting | DeletionState::Clearing => {
                    return Err(RouteError::WrongState {
                        state: "deleting",
                        message: format!("the worker {name} is being deleted"),
                    });
                }
                DeletionState::Failed { .. } => {
                    self.keep_failed(&mut deletions, &deletion)?;
                    let _ = self.list_changed.send(());
                }
                DeletionState::NotCleared { message } => {
                    return Err(RouteError::WrongState {
                        state: "deleted",
                        message: format!("the worker {name} was deleted, but not all of its files: {message}"),
                    });
                }
            }
        }
        // A clone that's there although the last one was moved aside.
        self.earlier_deletion_saved(&deletions, project, name)?;
        work()
    }

    /// Saves again that the clone that was `source`'s worker `name` is moved aside, when its files are still going. Until
    /// that's saved, the database has its folder's number for the place, and a clone put there by hand would be taken for the
    /// old one: its sessions would go with the old one's. Nearly always there's no such deletion, and nothing to do.
    fn earlier_deletion_saved(
        &self,
        deletions: &Deletions,
        source: &Path,
        name: &str,
    ) -> std::result::Result<(), StateError> {
        let there = deletions.known.iter().filter(|d| d.source == source && d.name == name);
        for deletion in there {
            match deletion.state {
                DeletionState::Clearing | DeletionState::NotCleared { .. } => {
                    lock(&self.state).put_worker_deletion(deletion)?;
                }
                DeletionState::Deleting | DeletionState::Failed { .. } => {}
            }
        }
        Ok(())
    }

    /// [`Daemon::enter_worker`], for the worker session `key` is in.
    pub fn enter_session_worker(&self, key: SessionKey) -> std::result::Result<(), RouteError> {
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
        lock(&self.deletions).of_place(project, name).cloned()
    }

    /// Why a new worker of `source` can't be named `name`: the last one's deletion isn't over. One whose deletion failed is
    /// there, which is the creation's to refuse.
    pub(super) fn name_in_deletion(&self, source: &Path, name: &str) -> Option<WorkerRefusal> {
        let deletion = self.worker_deletion(source, name)?;
        let path = deletion.worker;
        match deletion.state {
            DeletionState::Deleting | DeletionState::Clearing => Some(WorkerRefusal::BeingDeleted { path }),
            DeletionState::NotCleared { message } => Some(WorkerRefusal::NotCleared { path, message }),
            DeletionState::Failed { .. } => None,
        }
    }

    /// The deleted workers of `source` whose files couldn't all be removed.
    pub(super) fn not_cleared(&self, source: &Path) -> Vec<NotCleared> {
        lock(&self.deletions)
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
            .collect()
    }

    fn deletion_at(&self, path: &Path) -> Option<WorkerDeletion> {
        lock(&self.deletions).of_worker(&places::worker_path(path)).cloned()
    }

    /// The deletion that has `record`'s session, until it's over: what the list shows on it. One of another clone of that name
    /// isn't shown another's.
    pub(super) fn session_deletion(&self, record: &session::Record) -> Option<DeletionState> {
        let deletions = lock(&self.deletions);
        let deletion = deletions.of_place(&record.project, record.placement.worker_name()?)?;
        let its = deletions.sessions.get(&deletion.folder)?;
        (record.workspace().is_some() && its.contains(&record.key)).then(|| deletion.state.clone())
    }

    /// The deletion that has the place of the worker `record`'s session is in, until it's over: nothing of it starts there,
    /// whether or not the session is one of the deletion's.
    pub(super) fn place_deletion(&self, record: &session::Record) -> Option<DeletionState> {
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
        self.running_deletion(&places::worker_path(path)).is_some()
    }

    fn running_deletion(&self, path: &Path) -> Option<watch::Receiver<Outcome>> {
        let deletions = lock(&self.deletions);
        let folder = deletions.of_worker(path)?.folder;
        deletions.running_for(folder)
    }

    fn start_deletion(self: &Arc<Self>, deletions: &mut Deletions, asked: FolderId) -> watch::Receiver<Outcome> {
        let (done, running) = watch::channel(None);
        deletions.running.insert(asked, running.clone());
        // The one asked for is the last.
        let path = deletions.left_of(asked).pop().map(|d| d.worker).unwrap_or_default();
        let daemon = self.clone();
        tokio::spawn(async move {
            let began = Instant::now();
            let outcome = daemon.carry_out(asked).await;
            let took = began.elapsed().as_millis();
            match &outcome {
                Ok(Deleted { stopped }) => crate::log!(
                    "worker {}: deleted, {stopped} session(s) stopped ({took}ms)",
                    path.display()
                ),
                Err(e) => crate::log!("worker {}: not deleted ({took}ms): {e}", path.display()),
            }
            lock(&daemon.deletions).running.remove(&asked);
            done.send_replace(Some(outcome));
            let _ = daemon.list_changed.send(());
        });
        running
    }

    /// Carries out the deletion of `asked` and the workers that go with it. The first failure ends it: the workers not
    /// reached yet stay, their sessions stopped.
    async fn carry_out(self: &Arc<Self>, asked: FolderId) -> Result<Deleted> {
        // What a daemon that stopped had moved already is kept as moved first: nothing that fails from here on gives it up.
        let left = lock(&self.deletions).left_of(asked);
        // The children's workers that are gone, which a failure from here on names.
        let mut gone = Gone {
            earlier: left.first().is_some_and(|first| first.position > 0),
            workers: Vec::new(),
        };
        for target in left {
            let (worker, clone, aside) = (target.worker.clone(), target.clone, target.aside.clone());
            let found = off_runtime(move || deletion::find_clone(&worker, clone, &aside)).await;
            if let Ok(CloneAt::Aside) = found {
                crate::log!("worker {}: was moved aside already", target.worker.display());
                let held = self.hold_sessions(Vec::new()).await;
                gone.workers.push(target.name.clone());
                self.worker_moved(target, held);
            }
        }
        let targets = lock(&self.deletions).left_of(asked);
        // The pis first, so a launch going on ends soon; then each session's lock, so no step runs in a worker that's
        // moved; then any pi such a step still started. Nothing new launches there (`enter_worker`, the launch step).
        let mut keys = Vec::new();
        for target in &targets {
            match self.sessions_there(target) {
                Ok(there) => keys.push(there),
                Err(e) => return Err(self.target_failed(asked, target, e.to_string(), &gone)),
            }
        }
        let every = keys.concat();
        let mut stopped = self.stop_sessions(&every).await;
        let mut held = Vec::new();
        for keys in keys {
            held.push(self.hold_sessions(keys).await);
        }
        stopped += self.stop_sessions(&every).await;
        // Every clone is still the one agreed to, with nothing running in it, before any of them is touched.
        let mut there = Vec::new();
        for target in &targets {
            let found = match self.still_running_in(target) {
                Err(message) => Err(message),
                Ok(()) => {
                    let (worker, clone, aside) = (target.worker.clone(), target.clone, target.aside.clone());
                    off_runtime(move || deletion::find_clone(&worker, clone, &aside)).await
                }
            };
            match found {
                Ok(CloneAt::ItsPlace) => there.push(target),
                // Moved already, before a restart: nothing of it is left to look at.
                Ok(CloneAt::Aside) => {}
                Err(message) => return Err(self.target_failed(asked, target, message, &gone)),
            }
        }
        // And still has only the work agreed to: a session may have left more while it stopped, and a restart may have taken
        // long.
        for target in there {
            let (worker, source) = (target.worker.clone(), target.source.clone());
            let agreed = target.agreed.clone();
            if let Err(message) = off_runtime(move || only_agreed(&worker, &source, &agreed)).await {
                return Err(self.target_failed(asked, target, message, &gone));
            }
        }
        let mise = match self.worker_mise() {
            Ok(mise) => mise.map(Arc::new),
            Err(refusal) => return Err(self.deletion_failed(asked, refusal.to_string(), &gone)),
        };
        for (target, held) in targets.into_iter().zip(held) {
            let began = Instant::now();
            // Its work once more, with only the rename after it: the others were looked at, and moved, meanwhile.
            let moved = off_runtime({
                let (target, mise) = (target.clone(), mise.clone());
                move || {
                    let mut looked = Instant::now();
                    let unchanged = || {
                        looked = Instant::now();
                        only_agreed(&target.worker, &target.source, &target.agreed)
                    };
                    deletion::move_aside(&target.worker, target.clone, &target.aside, mise.as_deref(), unchanged)
                        .map(|()| looked.elapsed())
                }
            })
            .await;
            let looked = match moved {
                Ok(looked) => looked,
                Err(message) => return Err(self.target_failed(asked, &target, message, &gone)),
            };
            crate::log!(
                "worker {}: moved aside ({}ms; its work was looked at from {}ms before the move)",
                target.worker.display(),
                began.elapsed().as_millis(),
                looked.as_millis()
            );
            gone.workers.push(target.name.clone());
            self.worker_moved(target, held);
        }
        Ok(Deleted { stopped })
    }

    /// What still runs of `target`'s sessions after they were stopped: a process that wouldn't end may write in the worker
    /// at any time, so nobody can say what would be lost. Whoever agreed to lose whatever is there isn't held up.
    fn still_running_in(&self, target: &WorkerDeletion) -> std::result::Result<(), String> {
        match target.agreed {
            Agreed::Whatever => return Ok(()),
            Agreed::Nothing | Agreed::Shown(_) => {}
        }
        let left = self
            .members(|members| members.active(target, PlaceOf::Deletion))
            .map_err(|e| e.to_string())?
            .into_iter()
            .find_map(|record| self.processes.survivors(record.key).into_iter().next());
        match left {
            None => Ok(()),
            Some(left) => Err(format!(
                "{} (pid {}), which session {} started, is still running and can't be ended. End it, then delete the \
                 worker again",
                left.name, left.pid, left.session
            )),
        }
    }

    /// The worker's folder isn't at its place any more: that's kept, with its row, and then its files are removed. Its
    /// sessions stay as they are until that's done. Their locks can go: nothing launches in a worker in deletion.
    fn worker_moved(self: &Arc<Self>, mut target: WorkerDeletion, held: HeldSessions) {
        let kept = self.advance_deletion(&mut lock(&self.deletions), &mut target, DeletionEvent::MovedAside);
        drop(held);
        match kept {
            Ok(()) => drop(self.start_clearing(target)),
            Err(e) => {
                let message = format!(
                    "what's left is in {}: can't save its deletion: {e}",
                    target.aside.display()
                );
                drop(self.not_cleared_yet(&mut target, message));
            }
        }
    }

    /// Removes again what couldn't be, in the background.
    fn clear_again(
        self: &Arc<Self>,
        deletions: &mut Deletions,
        mut deletion: WorkerDeletion,
    ) -> oneshot::Receiver<Cleared> {
        match self.advance_deletion(deletions, &mut deletion, DeletionEvent::Retried) {
            Ok(()) => self.start_clearing(deletion),
            Err(e) => {
                let message = format!("can't save its deletion: {e}");
                let event = DeletionEvent::NotCleared {
                    message: message.clone(),
                };
                let _ = self.advance_deletion(deletions, &mut deletion, event);
                let (done, cleared) = oneshot::channel();
                let _ = done.send(Err(message));
                cleared
            }
        }
    }

    /// Files of `deletion`'s clone are left, and why: its session says so until they're tried again. The message.
    fn not_cleared_yet(self: &Arc<Self>, deletion: &mut WorkerDeletion, message: String) -> String {
        let event = DeletionEvent::NotCleared {
            message: message.clone(),
        };
        let _ = self.advance_deletion(&mut lock(&self.deletions), deletion, event);
        let _ = self.list_changed.send(());
        if let Some(key) = self.deletion_session(deletion) {
            let trigger = Trigger::ClearFailed {
                message: message.clone(),
            };
            self.attention(key, Attention::Happened(trigger));
        }
        message
    }

    /// Removes a moved worker's files in the background, then ends its deletion. When some can't be removed the deletion
    /// says so, until they're tried again.
    fn start_clearing(self: &Arc<Self>, mut deletion: WorkerDeletion) -> oneshot::Receiver<Cleared> {
        let (done, cleared) = oneshot::channel();
        let daemon = self.clone();
        tokio::spawn(async move {
            let began = Instant::now();
            let (aside, clone) = (deletion.aside.clone(), deletion.clone);
            let cleared = off_runtime(move || deletion::clear(&aside, clone).map_err(|e| e.to_string())).await;
            let outcome = match cleared {
                Ok(()) => {
                    let done = daemon.worker_cleared(&deletion).await;
                    done.map_err(|e| {
                        format!("its files are removed, but not everything of its sessions is put away: {e}")
                    })
                }
                Err(e) => Err(format!("what's left is in {}: {e}", deletion.aside.display())),
            };
            let (worker, took) = (deletion.worker.display().to_string(), began.elapsed().as_millis());
            match outcome {
                Ok(()) => {
                    crate::log!("worker {worker}: files removed ({took}ms)");
                    let _ = done.send(Ok(()));
                    // A creation there may just have made the folder this removes when it's empty.
                    match daemon.source_lock(&deletion.source).await {
                        Ok(_held) => {
                            let _ = tokio::task::spawn_blocking(move || deletion::tidy(&deletion.aside)).await;
                        }
                        // An empty folder left behind is harmless.
                        Err(e) => crate::log!("worker {worker}: its folder isn't tidied: {e}"),
                    }
                }
                Err(e) => {
                    let message = daemon.not_cleared_yet(&mut deletion, e);
                    crate::log!("worker {worker}: its deletion isn't over ({took}ms): {message}");
                    let _ = done.send(Err(message));
                }
            }
        });
        cleared
    }

    /// The worker's files are gone: its sessions are archived or deleted, a parent's chat goes to its project's History,
    /// and then its deletion is over, so they're never listed as anything but deleting meanwhile. Done again, after a
    /// restart or an error, it goes on with what's left.
    async fn worker_cleared(self: &Arc<Self>, deletion: &WorkerDeletion) -> std::result::Result<(), RouteError> {
        let held = self.hold_sessions(self.sessions_there(deletion)?).await;
        // Looked up again under their locks: one that was resumed in another folder meanwhile is there now.
        let ran_there = self.sessions_there(deletion)?;
        // The parent's work is done: its chat goes with the worker's sessions. One that went on elsewhere since stays; one
        // whose session was discarded has none, and goes unless another folder has the worker's place by now.
        let goes = |chat: &crate::chat::Chat| match chat.session.filter(|key| self.records.get(*key).is_some()) {
            Some(key) => ran_there.contains(&key),
            None => deletion.holds_worker(),
        };
        let retiring = self
            .members(|members| members.parent_chat(&deletion.source, deletion.item.as_deref()))?
            .filter(goes);
        // The chat first: until the sessions are archived, they're listed, and show why the deletion isn't over.
        if let Some(chat) = retiring {
            self.retire_chat(chat)?;
        }
        self.archive_worker_sessions(deletion, &ran_there, held)?;
        self.merge_queue_agents_gone();
        self.deletion_over(&mut lock(&self.deletions), deletion);
        let _ = self.list_changed.send(());
        Ok(())
    }

    /// [`CloneMembers::of`].
    fn sessions_there(&self, deletion: &WorkerDeletion) -> std::result::Result<Vec<SessionKey>, StateError> {
        let place = PlaceOf::look(deletion);
        self.members(|members| members.of(deletion, place))
    }

    /// Takes `event` and saves the deletion. An error when it can't be saved: this run knows where the deletion is, and a
    /// restart won't.
    fn advance_deletion(
        &self,
        deletions: &mut Deletions,
        deletion: &mut WorkerDeletion,
        event: DeletionEvent,
    ) -> std::result::Result<(), StateError> {
        match deletion.state.next(event) {
            Ok(state) => deletion.state = state,
            Err(e) => crate::log!("worker {}: {e}", deletion.worker.display()),
        }
        deletions.keep(deletion.clone());
        let saved = lock(&self.state).put_worker_deletion(deletion);
        if let Err(e) = &saved {
            crate::log!("worker {}: can't save its deletion: {e}", deletion.worker.display());
        }
        saved
    }

    /// [`Daemon::deletion_failed`] for `asked`, because of `target`, itself or a child's worker.
    fn target_failed(
        self: &Arc<Self>,
        asked: FolderId,
        target: &WorkerDeletion,
        message: String,
        gone: &Gone,
    ) -> WorkerRefusal {
        let message = match target.folder == asked {
            true => message,
            false => format!("the child worker {} wasn't deleted: {message}", target.name),
        };
        self.deletion_failed(asked, message, gone)
    }

    /// The deletion of `asked` failed: its worker says so until the user keeps it or deletes it again, and they're told, with
    /// which workers are gone and which were kept.
    fn deletion_failed(self: &Arc<Self>, asked: FolderId, message: String, gone: &Gone) -> WorkerRefusal {
        let kept = lock(&self.deletions).left_of(asked);
        let message = gone.told(&message, kept.iter().map(|deletion| deletion.name.as_str()));
        let failed = self.end_deletion(asked, &message);
        if let Some(key) = failed.and_then(|deletion| self.deletion_session(&deletion)) {
            let trigger = Trigger::DeleteFailed {
                message: message.clone(),
            };
            self.attention(key, Attention::Happened(trigger));
        }
        WorkerRefusal::Failed { message }
    }

    /// Ends the deletion of `asked` with the workers that are still there: they stay. The one asked for keeps
    /// the `failure`, and is the answer.
    fn end_deletion(&self, asked: FolderId, failure: &str) -> Option<WorkerDeletion> {
        let mut deletions = lock(&self.deletions);
        let mut failed = None;
        for mut deletion in deletions.left_of(asked) {
            let message = match deletion.folder == asked {
                true => failure.to_string(),
                false => {
                    let Err(e) = lock(&self.state).drop_worker_deletion(deletion.folder) else {
                        deletions.forget(deletion.folder);
                        continue;
                    };
                    // A restart would go on with it: the user has to see it, and keep the worker or delete it again.
                    format!("it wasn't deleted, and that can't be saved: {e}")
                }
            };
            let event = DeletionEvent::Failed { message };
            let _ = self.advance_deletion(&mut deletions, &mut deletion, event);
            if deletion.folder == asked {
                failed = Some(deletion);
            }
        }
        failed
    }

    /// The session a failed deletion is told in: a parent's chat's when it runs in the worker, else the worker's most
    /// recently active one.
    fn deletion_session(&self, deletion: &WorkerDeletion) -> Option<SessionKey> {
        // One that can't be read has nobody to tell; the log has it.
        let place = PlaceOf::look(deletion);
        let mut there = self.members(|members| members.active(deletion, place)).ok()?;
        there.sort_by_key(|r| (!standalone(r), r.message_at, r.updated_at, r.key));
        there.last().map(|r| r.key)
    }

    /// Stops the pis of sessions `keys`, at once; how many there were.
    async fn stop_sessions(&self, keys: &[SessionKey]) -> usize {
        let handles: Vec<_> = keys.iter().filter_map(|key| self.session(*key)).collect();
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

    /// The deletion is over. When that can't be saved, the next start finds nothing left to do and ends it again.
    fn deletion_over(&self, deletions: &mut Deletions, deletion: &WorkerDeletion) {
        deletions.forget(deletion.folder);
        if let Err(e) = lock(&self.state).drop_worker_deletion(deletion.folder) {
            crate::log!("worker {}: can't forget its deletion: {e}", deletion.worker.display());
        }
    }

    /// A worker is about to be made at `path`, where nothing is: a deletion that failed there has no worker left to keep.
    pub(super) fn failed_deletion_over(&self, path: &Path) {
        let mut deletions = lock(&self.deletions);
        if let Some(deletion) = deletions.failed(path).cloned() {
            self.deletion_over(&mut deletions, &deletion);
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
        if places::deleted_workers_source(&path).is_some() {
            return Ok(DeleteCheckReply::Gone);
        }
        match self.worker_delete_check(path.clone()).await {
            Ok(check) => Ok(DeleteCheckReply::Ready(Box::new(check))),
            // Deleted while it was looked at.
            Err(_) if places::deleted_workers_source(&path).is_some() => Ok(DeleteCheckReply::Gone),
            Err(refusal) => Err(refusal),
        }
    }

    /// What deleting the worker at `path` would do: its sessions and the work it would lose, and each of its children's
    /// workers deleted with it (a parent's).
    pub async fn worker_delete_check(self: &Arc<Self>, path: PathBuf) -> Result<DeleteCheck> {
        let daemon = self.clone();
        let worker = blocking(move || daemon.found_worker(&path)).await?;
        let look = self.look(worker).await?;
        let seen = look.seen();
        let shown = |at: &LookedAt| DeleteCheckWorker {
            name: at.name.clone(),
            path: at.worker.path.clone(),
            label: Some(at.worker.label.clone()).filter(|l| !l.is_empty()),
        };
        let worker = shown(&look.asked);
        let children = look.children.into_iter().map(|(item, at)| DeleteCheckChild {
            worker: shown(&at),
            reference: item.reference,
            unfinished: item.unfinished,
            sessions: at.contents.sessions,
            chat: at.contents.chat,
            leftovers: at.contents.leftovers,
        });
        Ok(DeleteCheck {
            children: children.collect(),
            worker,
            sessions: look.asked.contents.sessions,
            chat: look.asked.contents.chat,
            leftovers: look.asked.contents.leftovers,
            seen,
        })
    }

    /// What's in the worker at `path` now, for an agent's questions about deleting it.
    pub async fn seen_in_worker(self: &Arc<Self>, worker: WorkerInfo) -> Result<DeleteSeen> {
        self.look(worker).await.map(|look| look.seen())
    }

    /// Looks at everything a deletion of `worker` would take.
    async fn look(self: &Arc<Self>, worker: WorkerInfo) -> Result<Look> {
        let mut children = Vec::new();
        for (item, child) in self.child_workers(&worker).await? {
            children.push((item, self.look_at(child).await?));
        }
        Ok(Look {
            asked: self.look_at(worker).await?,
            children,
        })
    }

    async fn look_at(self: &Arc<Self>, worker: WorkerInfo) -> Result<LookedAt> {
        let (daemon, path, source) = (self.clone(), worker.path.clone(), worker.source.clone());
        let name = worker_name(&worker)?;
        // The folder first: what's found after it is that folder's, or the deletion finds another one there.
        let (clone, folder, leftovers) = blocking(move || {
            let clone = FolderOnDisk::of(&path).map_err(|e| refused(format!("can't read {}: {e}", path.display())))?;
            daemon
                .earlier_deletion_saved(&lock(&daemon.deletions), &source, &name)
                .map_err(refused)?;
            let folder = lock(&daemon.state).clone_folder(&source, &path).map_err(refused)?;
            Ok((clone, folder, crate::project::worker_leftovers(&path, &source)))
        })
        .await?;
        let chat = self
            .members(|members| members.chat(&worker.source, worker.item_id.as_deref(), folder))
            .map_err(refused)?;
        Ok(LookedAt {
            name: worker_name(&worker)?,
            contents: WorkerContents {
                folder,
                clone,
                sessions: self.delete_check_sessions(folder).map_err(refused)?,
                chat: chat.map(|chat| self.delete_check_chat(chat)),
                leftovers,
            },
            worker,
        })
    }

    /// What session `key` is doing, as the session list shows it.
    fn session_now(&self, key: SessionKey) -> SessionNow {
        self.session_entry(key)
            .map_or(SessionNow::Stopped, |entry| SessionNow::of(&entry.state))
    }

    /// A chat that runs in a worker, as a deletion's check names it.
    fn delete_check_chat(&self, ChatThere { chat, session, fate }: ChatThere) -> DeleteCheckChat {
        DeleteCheckChat {
            fate,
            chat: chat.id,
            name: crate::daemon::chats::chat_name(&chat.scope),
            now: session.map_or(SessionNow::Stopped, |key| self.session_now(key)),
            flag: session.and_then(|key| self.shown_flags().remove(&key)),
            session,
        }
    }

    /// The user's sessions in the clone `folder`, with what its deletion does to each. A chat's own session is the chat's:
    /// it goes to History with it, never deleted with the worker's.
    fn delete_check_sessions(&self, folder: FolderId) -> std::result::Result<Vec<DeleteCheckSession>, StateError> {
        let mut flags = self.shown_flags();
        let running = self.running();
        let (own, unsent) = self.members(|members| -> std::result::Result<_, StateError> {
            Ok((members.own(folder)?, members.unsent(folder)?))
        })?;
        let sessions = own.into_iter().map(|record| DeleteCheckSession {
            unsent: unsent.iter().find(|prompt| prompt.session == record.key).cloned(),
            conversation: clone_members::conversation(&record, &running),
            newest: record.message_at,
            now: self.session_now(record.key),
            fate: match record.placement.file() {
                Some(_) => SessionFate::Archived,
                None => SessionFate::Removed,
            },
            flag: flags.remove(&record.key),
            key: record.key,
            title: record.title,
        });
        Ok(sessions.collect())
    }

    /// The workers of `worker`'s item's children, when it's a parent's: every child item the relations record under it
    /// (a nested parent Task's children too), each that has a worker of the same source, deepest first.
    async fn child_workers(self: &Arc<Self>, worker: &WorkerInfo) -> Result<Vec<(ChildItem, WorkerInfo)>> {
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
                let item = ChildItem {
                    reference: kept.and_then(|view| view.item.reference),
                    unfinished,
                };
                Some((item, worker))
            })
            .collect())
    }
}

/// Runs blocking work off the runtime; a panic is its failure.
async fn off_runtime<T: Send + 'static>(
    work: impl FnOnce() -> std::result::Result<T, String> + Send + 'static,
) -> std::result::Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
}

fn daemon_stopped() -> WorkerRefusal {
    refused("the daemon stopped before the deletion ended")
}

/// Waits until a deletion's clones are moved aside.
async fn moved(mut outcome: watch::Receiver<Outcome>) -> Result<Deleted> {
    let done = outcome.wait_for(Option::is_some).await.map(|done| done.clone());
    match done {
        Ok(Some(done)) => done,
        Ok(None) | Err(_) => Err(daemon_stopped()),
    }
}

/// Waits until what was left of the worker that was at `path` is removed.
async fn cleared_at(path: PathBuf, cleared: oneshot::Receiver<Cleared>) -> Result<Deleted> {
    match cleared.await {
        Ok(Ok(())) => Ok(Deleted { stopped: 0 }),
        Ok(Err(message)) => Err(WorkerRefusal::NotCleared { path, message }),
        Err(_) => Err(daemon_stopped()),
    }
}

/// The item a child's worker is for.
struct ChildItem {
    reference: Option<String>,
    /// It isn't Done or Canceled as last kept.
    unfinished: bool,
}

impl ChildItem {
    /// How a refusal names it with its worker: its reference and the worker's name, and whether its work may be unfinished.
    fn line(&self, worker: &str) -> String {
        let reference = self.reference.as_deref().map(|r| format!("{r} ")).unwrap_or_default();
        match self.unfinished {
            true => format!("{reference}{worker} (not done)"),
            false => format!("{reference}{worker}"),
        }
    }
}

/// What's in `deletion`'s worker right now, as far as the records say. For its folder on disk stands the one that was looked at,
/// which the move compares again, and for its work what was `shown`, which is compared once the sessions ended.
fn contents_now(
    members: &CloneMembers<'_>,
    running: &[Running],
    deletion: &WorkerDeletion,
    shown: &SeenContents,
) -> Result<SeenContents> {
    let chat = members
        .chat(&deletion.source, deletion.item.as_deref(), deletion.folder)
        .map_err(refused)?
        .map(|there| SeenChat {
            chat: there.chat.id,
            session: there.session,
        });
    let chats_own = chat.and_then(|chat| chat.session);
    let there = members.active(deletion, PlaceOf::Deletion).map_err(refused)?;
    let busy = |record: &&session::Record| running.iter().any(|one| one.key == record.key && one.busy);
    Ok(SeenContents {
        folder: deletion.clone,
        sessions: there
            .iter()
            .filter(|record| Some(record.key) != chats_own)
            .map(|record| SeenSession {
                key: record.key,
                conversation: clone_members::conversation(record, running),
                newest: record.message_at,
            })
            .collect(),
        unsent: members.unsent(deletion.folder).map_err(refused)?,
        chat,
        busy: there.iter().filter(busy).map(|r| r.key).collect(),
        flagged: members.flagged(&there).map_err(refused)?,
        work: shown.work.clone(),
    })
}

/// Numbers the workers of one deletion from 0, in the order they're deleted. Without those that aren't part of it: after a
/// restart, a first one above 0 means that others went before (`Gone::earlier`).
fn in_order(accepted: &mut [WorkerDeletion]) {
    for (position, deletion) in accepted.iter_mut().enumerate() {
        deletion.position = position;
    }
}

/// The children's workers that are gone when their parent's deletion fails.
struct Gone {
    /// Some went before this run, which doesn't know their names: Piton restarted since.
    earlier: bool,
    workers: Vec<String>,
}

impl Gone {
    /// `message`, why the deletion failed, with what became of each worker.
    fn told<'a>(&self, message: &str, kept: impl Iterator<Item = &'a str>) -> String {
        let end = match message.ends_with('.') {
            true => "",
            false => ".",
        };
        let gone = match (self.workers.is_empty(), self.earlier) {
            (true, false) => return format!("{message}{end} Nothing was deleted"),
            (true, true) => "some of its children's workers".to_string(),
            (false, false) => self.workers.join(", "),
            (false, true) => format!("{}, and some other children's workers", self.workers.join(", ")),
        };
        let kept = kept.collect::<Vec<_>>().join(", ");
        format!("{message}{end} Deleted already: {gone}. Kept: {kept}")
    }
}

/// Whether the worker at `path` has only work that may be lost by what was `agreed`, or why it stays.
fn only_agreed(path: &Path, source: &Path, agreed: &Agreed) -> std::result::Result<(), String> {
    match agreed {
        Agreed::Whatever => return Ok(()),
        Agreed::Nothing | Agreed::Shown(_) => {}
    }
    match agreed.covers(&crate::project::worker_leftovers(path, source)) {
        true => Ok(()),
        false => Err(
            "there's work in it that you weren't shown. Its sessions are stopped and can be resumed. Delete it again to see \
             what would be lost"
                .into(),
        ),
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

    /// What puts a session, or a pi, into a worker's clone. Each of these places is in [`Daemon::join_worker`], or comes after one
    /// that is. Another one fails here: it has to join too, or a deletion could be accepted in the middle of it.
    #[test]
    fn every_way_into_a_clone_is_known() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let ways = [
            // A new session's record and a resumed file's, each once for a worker (joined) and once for anything else.
            ("self.insert(&record", "daemon/route.rs", 4),
            // A session whose worker was just made (joined).
            ("Event::WorkerCreated {", "daemon/route.rs", 1),
            // A launch takes the clone it found (joined), and its pi starts after that.
            ("self.keep_folder(", "daemon/route.rs", 1),
            (".session_in_clone(", "daemon/places.rs", 1),
            (".launch_in(", "daemon/route.rs", 1),
        ];
        let mut found: HashMap<(&str, String), usize> = HashMap::new();
        let mut folders = vec![src.join("daemon"), src.join("apps"), src.join("agent")];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                let name = path.strip_prefix(&src).unwrap().to_string_lossy().into_owned();
                let text = std::fs::read_to_string(&path).unwrap();
                let code = text.split("#[cfg(test)]\nmod tests").next().unwrap_or_default();
                for (way, ..) in ways {
                    let count = code.lines().filter(|line| line.contains(way)).count();
                    if count > 0 {
                        found.insert((way, name.clone()), count);
                    }
                }
            }
        }
        let expected = ways.map(|(way, file, count)| ((way, file.to_string()), count));
        assert_eq!(found, HashMap::from(expected));
    }

    #[test]
    fn a_failure_says_what_is_gone_and_what_was_kept() {
        let told = |workers: &[&str], earlier| {
            let workers = workers.iter().map(|name| name.to_string()).collect();
            Gone { earlier, workers }.told("the disk is full", ["b", "epic"].into_iter())
        };
        assert_eq!(told(&[], false), "the disk is full. Nothing was deleted");
        assert_eq!(
            told(&["a"], false),
            "the disk is full. Deleted already: a. Kept: b, epic"
        );
        assert_eq!(
            told(&["a"], true),
            "the disk is full. Deleted already: a, and some other children's workers. Kept: b, epic"
        );
        assert!(!told(&[], true).contains("Nothing"));
    }

    /// Which sessions a deletion is about, and which chat, is worked out in `clone_members` alone.
    #[test]
    fn one_place_says_whose_sessions_a_deletion_takes() {
        let asks = [".sessions_in_folder(", "worker_name() =="];
        assert_eq!(
            crate::processes::open_files::sources_with(&asks),
            ["daemon/clone_members.rs"]
        );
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
