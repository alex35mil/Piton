//! Worker operations, one function each, for every caller: the control socket (`piton worker`, so nvim) and a
//! session's channel (`agent/workers.rs`, after the user approves). Operations on one source run one at a time,
//! whoever asks: each create or delete holds its source's lock from its first check to its last change. Deleting a
//! parent's worker (an Epic's, a parent Task's) deletes its children's workers with it, nested parents' included: the
//! parent's work is done, so theirs is too.

use std::{path::PathBuf, sync::Arc};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::{Daemon, protocol::WorkerEntry};
use crate::{
    project::{
        CreateRequest, Relation, WorkerInfo, WorkerPhase, WorkerRefusal, Workspace,
        update::{DeleteUpdate, SourceGit},
    },
    session::{Lifecycle, Placement, SessionKey, StopReason, WorkerPlacement, lock},
};

/// A deleted worker: the sessions that were running in it and got stopped, and a warning when the worker's base branch
/// in the source wasn't brought up to date afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deleted {
    pub stopped: usize,
    pub warning: Option<String>,
}

/// How a worker deletion was agreed to.
#[derive(Debug, Clone)]
pub enum DeleteConsent {
    /// The control socket and an agent's `delete_worker`: leftovers refuse unless `force`, and a parent's worker with
    /// children's workers refuses unless `with_children` (the caller asked about them).
    Leftovers { force: bool, with_children: bool },
    /// The apps: the user saw `seen` (from [`Daemon::worker_delete_check`]) and confirmed it, with whether to delete the
    /// worker's sessions too.
    Confirmed {
        seen: DeleteSeen,
        sessions: crate::daemon::WorkerSessions,
    },
}

/// What a deletion's confirmation showed: every session in the worker and the leftovers, then each child worker's. A
/// deletion whose workers differ from it is refused, so the user never deletes what they didn't see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteSeen {
    pub sessions: Vec<SessionKey>,
    pub leftovers: Vec<String>,
    #[serde(default)]
    pub children: Vec<SeenWorker>,
}

/// One child worker as its deletion's confirmation showed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenWorker {
    pub path: PathBuf,
    pub sessions: Vec<SessionKey>,
    pub leftovers: Vec<String>,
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
    /// Uncommitted changes and unpushed commits, as lines.
    pub leftovers: Vec<String>,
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
    pub leftovers: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeleteCheckWorker {
    pub name: String,
    pub path: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// The parent's chat a worker deletion moves to History: its id and the name the apps show.
#[derive(Debug, Clone, Serialize)]
pub struct DeleteCheckChat {
    pub chat: crate::chat::ChatId,
    pub name: String,
}

/// A session in a worker being deleted.
#[derive(Debug, Clone, Serialize)]
pub struct DeleteCheckSession {
    pub key: SessionKey,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub fate: SessionFate,
}

/// What deleting the worker does to one of its sessions (without "delete all worker sessions").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionFate {
    /// Its pi or steps run: they stop first, then it's archived.
    Stops,
    /// Its conversation is kept in the project's History.
    Archived,
    /// It has no conversation (a draft, a first run that never saved one): removed.
    Removed,
}

type Result<T> = std::result::Result<T, WorkerRefusal>;

/// Runs blocking work off the runtime; a panic is a failed operation.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|e| Err(WorkerRefusal::Failed { message: e.to_string() }))
}

/// One lock per source checkout (canonical), made on first use.
#[derive(Debug, Default)]
pub struct SourceLocks(std::sync::Mutex<std::collections::HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>);

impl SourceLocks {
    /// Waits for `source`'s lock: held for a whole create or delete there.
    pub async fn hold(&self, source: &std::path::Path) -> tokio::sync::OwnedMutexGuard<()> {
        let slot = lock(&self.0)
            .entry(source.to_path_buf())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone();
        slot.lock_owned().await
    }
}

impl Daemon {
    /// The worker at `path`, its item and base from the recorded rows. Blocking: Git config and the layout.
    pub fn worker_info(&self, path: &std::path::Path) -> Result<WorkerInfo> {
        crate::project::worker_info(path, &|source| self.worker_rows(source))
    }

    /// The workers of `from`'s source, their items and bases from the recorded rows. Blocking.
    pub fn source_workers(&self, from: &std::path::Path) -> Result<Vec<WorkerInfo>> {
        crate::project::list_workers(from, &|source| self.worker_rows(source))
    }

    /// The folder name of `source`'s worker for `item`, when it has one: where a new session for the item runs (a
    /// parent's chat, an agent's start). Blocking.
    pub fn item_worker(
        &self,
        source: &std::path::Path,
        item: &crate::relations::TrackerItemId,
    ) -> Result<Option<String>> {
        let id = item.to_string();
        Ok(self
            .source_workers(source)?
            .into_iter()
            .find(|worker| worker.item_id.as_deref() == Some(id.as_str()))
            .and_then(|worker| worker.path.file_name().map(|n| n.to_string_lossy().into_owned())))
    }

    async fn source_lock(&self, source: &std::path::Path) -> tokio::sync::OwnedMutexGuard<()> {
        self.worker_locks.hold(source).await
    }

    /// Creates a worker of `request.source`'s source: clones its working tree as it is, then brings the clone to its
    /// base branch (the work item's, else the default branch) with Git in the worker's own sandbox. The source isn't
    /// changed. `phase` gets what it's doing.
    pub async fn create_worker(&self, request: CreateRequest, phase: watch::Sender<WorkerPhase>) -> Result<WorkerInfo> {
        let source = blocking({
            let from = request.source.clone();
            move || crate::project::source_of(&from)
        })
        .await?;
        let _held = self.source_lock(&source).await;
        phase.send_replace(WorkerPhase::Local);
        let mise = self.worker_mise()?;
        let paths = self.config().paths.clone();
        let filter = self.source_filter(&source);
        let found = request
            .item_id
            .as_deref()
            .and_then(crate::relations::TrackerItemId::parse)
            .and_then(|item| self.work_base(&source, &item));
        let cloned =
            blocking(move || crate::project::clone_worker(&request, found, mise.as_ref(), &paths, &filter)).await?;
        // As a launch in the worker resolves it, so the reset's sandbox is that launch's.
        let workspace = crate::project::resolve(&cloned.worker().path).map_err(WorkerRefusal::from);
        let git = match workspace {
            Ok(workspace) => self.checkout_git(&workspace).await,
            Err(refusal) => Err(refusal),
        };
        let git = match git {
            Ok(git) => git,
            Err(refusal) => {
                blocking(move || {
                    cloned.discard();
                    Ok(())
                })
                .await?;
                return Err(refusal);
            }
        };
        let worker = blocking(move || {
            cloned.reset(&git, &|now| {
                phase.send_replace(now);
            })
        })
        .await?;
        self.worker_created(&worker);
        Ok(worker)
    }

    /// The live sessions in `worker` or a folder inside it.
    pub fn sessions_in(&self, worker: &std::path::Path) -> Vec<crate::session::SessionKey> {
        lock(&self.sessions)
            .values()
            .filter(|s| s.snapshot().workspace.starts_with(worker))
            .map(|s| s.key)
            .collect()
    }

    /// The workers of `from`'s source, each with its live sessions.
    pub async fn list_workers(self: &Arc<Self>, from: PathBuf) -> Result<Vec<WorkerEntry>> {
        let daemon = self.clone();
        let workers = blocking(move || daemon.source_workers(&from)).await?;
        let sessions: Vec<_> = lock(&self.sessions).values().map(|s| s.snapshot().info()).collect();
        Ok(workers
            .into_iter()
            .map(|worker| WorkerEntry {
                sessions: sessions
                    .iter()
                    .filter(|s| s.workspace.starts_with(&worker.path))
                    .cloned()
                    .collect(),
                worker,
            })
            .collect())
    }

    /// What deleting the worker at `path` would do: its sessions and the work it would lose, and each of its children's
    /// workers deleted with it (a parent's).
    pub async fn worker_delete_check(self: &Arc<Self>, path: PathBuf) -> Result<DeleteCheck> {
        let daemon = self.clone();
        let worker = blocking(move || daemon.worker_info(&path)).await?;
        let name = worker_name(&worker)?;
        let chat = self.delete_check_chat(&worker);
        let sessions = self.delete_check_sessions(&worker, &name);
        let path = worker.path.clone();
        let leftovers = blocking(move || Ok(crate::project::worker_leftovers(&path))).await?;
        let mut children = Vec::new();
        for child in self.child_workers(&worker).await? {
            let name = worker_name(&child.worker)?;
            let path = child.worker.path.clone();
            children.push(DeleteCheckChild {
                chat: self.delete_check_chat(&child.worker),
                sessions: self.delete_check_sessions(&child.worker, &name),
                leftovers: blocking(move || Ok(crate::project::worker_leftovers(&path))).await?,
                reference: child.reference,
                unfinished: child.unfinished,
                worker: DeleteCheckWorker {
                    name,
                    path: child.worker.path,
                    label: Some(child.worker.label).filter(|l| !l.is_empty()),
                },
            });
        }
        let seen = DeleteSeen {
            sessions: sessions.iter().map(|s| s.key).collect(),
            leftovers: leftovers.clone(),
            children: children
                .iter()
                .map(|child| SeenWorker {
                    path: child.worker.path.clone(),
                    sessions: child.sessions.iter().map(|s| s.key).collect(),
                    leftovers: child.leftovers.clone(),
                })
                .collect(),
        };
        Ok(DeleteCheck {
            worker: DeleteCheckWorker {
                name,
                path: worker.path,
                label: Some(worker.label).filter(|l| !l.is_empty()),
            },
            sessions,
            chat,
            leftovers,
            children,
            seen,
        })
    }

    /// The parent's chat that runs in `worker`, as a deletion's check names it.
    fn delete_check_chat(&self, worker: &WorkerInfo) -> Option<DeleteCheckChat> {
        self.worker_parent_chat(&worker.source, worker.item_id.as_deref())
            .map(|chat| DeleteCheckChat {
                chat: chat.id,
                name: crate::daemon::chats::chat_name(&chat.scope),
            })
    }

    /// The user's sessions in `worker`, with what its deletion does to each. A chat's own session is the chat's: it goes
    /// to History with it, never deleted with the worker's.
    fn delete_check_sessions(&self, worker: &WorkerInfo, name: &str) -> Vec<DeleteCheckSession> {
        let live: std::collections::BTreeSet<SessionKey> = lock(&self.sessions).keys().copied().collect();
        self.records
            .in_worker(&worker.source, name)
            .into_iter()
            .filter(standalone)
            .filter_map(|record| {
                let fate = match &record.placement {
                    Placement::Worker {
                        worker: WorkerPlacement::Archived { .. },
                    } => return None,
                    Placement::Source { .. } | Placement::Worker { .. } => {
                        match (record.placement.lifecycle(), live.contains(&record.key)) {
                            (_, true) | (Some(Lifecycle::Creating { .. } | Lifecycle::Live { .. }), false) => {
                                SessionFate::Stops
                            }
                            (Some(_), false) if record.placement.file().is_some() => SessionFate::Archived,
                            (Some(_) | None, false) => SessionFate::Removed,
                        }
                    }
                };
                Some(DeleteCheckSession {
                    key: record.key,
                    title: record.title,
                    fate,
                })
            })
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
                let unfinished = match kept
                    .as_ref()
                    .and_then(|view| view.status.as_ref())
                    .map(|kept| &kept.value)
                {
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

    /// Checks a deletion and plans the source's update, so every question comes before anything changes; then stops
    /// the worker's sessions, deletes its files, and archives or deletes its sessions. A parent's worker takes its
    /// children's workers with it: each is checked and planned first, then deleted before the parent's.
    pub async fn delete_worker(
        self: &Arc<Self>,
        path: PathBuf,
        consent: DeleteConsent,
        update: DeleteUpdate,
    ) -> Result<Deleted> {
        let daemon = self.clone();
        let worker = blocking(move || daemon.worker_info(&path)).await?;
        let _held = self.source_lock(&worker.source).await;
        let children = self.child_workers(&worker).await?;
        let (force, sessions) = match &consent {
            DeleteConsent::Leftovers { force, with_children } => {
                if !children.is_empty() && !with_children {
                    return Err(WorkerRefusal::HasChildren {
                        path: worker.path.clone(),
                        children: children.iter().map(ChildWorker::line).collect(),
                    });
                }
                (*force, crate::daemon::WorkerSessions::Archive)
            }
            DeleteConsent::Confirmed { sessions, .. } => (true, *sessions),
        };
        // Every worker, its sessions held until they're archived: a running step ends first, and none starts meanwhile
        // (a launch would put a pi in a folder being deleted). Steps never wait for a source lock while holding a
        // session in these workers: only a pending worker's worker step does, and it isn't in them. The confirmation is
        // compared while the sessions are held, so nothing can change after it; stopping pis can't add or remove
        // sessions.
        let mut planned = Vec::new();
        for (target, role) in children
            .into_iter()
            .map(|child| (child.worker, DeleteRole::Child))
            .chain(std::iter::once((worker, DeleteRole::Parent)))
        {
            let name = worker_name(&target)?;
            let held = self.hold_worker_sessions(&target.source, &name).await;
            if let DeleteConsent::Confirmed { seen, .. } = &consent {
                self.check_seen(&target, &name, role, seen).await?;
            }
            planned.push((target, name, held));
        }
        if let DeleteConsent::Confirmed { seen, .. } = &consent
            && seen.children.len() + 1 != planned.len()
        {
            let path = planned.last().map(|(w, _, _)| w.path.clone()).unwrap_or_default();
            return Err(WorkerRefusal::Changed { path });
        }
        let mut deleted = Deleted {
            stopped: 0,
            warning: None,
        };
        let mut removals = Vec::new();
        let last = planned.len().saturating_sub(1);
        for (index, (target, name, held)) in planned.into_iter().enumerate() {
            // The children's base branches aren't brought up to date in the source: only the parent's is, as asked.
            let update = match index == last {
                true => update.clone(),
                false => DeleteUpdate::Skip,
            };
            removals.push((self.plan_worker_removal(target, force, update).await?, name, held));
        }
        for (removal, name, held) in removals {
            let child = self.remove_planned(removal, name, held, sessions).await?;
            deleted.stopped += child.stopped;
            deleted.warning = child.warning;
        }
        Ok(deleted)
    }

    /// Plans one worker's removal: its leftovers (unless `force`) and its source's update.
    async fn plan_worker_removal(
        &self,
        worker: WorkerInfo,
        force: bool,
        update: DeleteUpdate,
    ) -> Result<PlannedRemoval> {
        // Deletion doesn't depend on the source's sandbox: without it, the source is only left as it is.
        let workspace = Workspace {
            path: worker.source.clone(),
            checkout: worker.source.clone(),
            relation: Relation::Source,
        };
        let git: Arc<std::result::Result<crate::launch::git::CheckoutGit, String>> = Arc::new(
            self.checkout_git(&workspace)
                .await
                .map_err(|refusal| refusal.to_string()),
        );
        let paths = self.config().paths.clone();
        let filter = self.source_filter(&worker.source);
        let removal = blocking({
            let git = git.clone();
            move || crate::project::plan_removal(worker, force, &update, source_git(&git), &paths, &filter)
        })
        .await?;
        // Before any session stops: mise, for the worker's trust, enabled but not installed refuses the deletion.
        let mise = self.worker_mise()?;
        Ok(PlannedRemoval { removal, git, mise })
    }

    /// Carries out one planned removal: stops the worker's sessions, deletes its files, archives or deletes its
    /// sessions (`held`), and moves its parent's chat to History.
    async fn remove_planned(
        &self,
        planned: PlannedRemoval,
        name: String,
        held: super::route::HeldSessions,
        sessions: crate::daemon::WorkerSessions,
    ) -> Result<Deleted> {
        let PlannedRemoval { removal, git, mise } = planned;
        let worker = removal.worker.clone();
        let handles: Vec<_> = lock(&self.sessions)
            .values()
            // Sessions in the worker or in a folder inside it.
            .filter(|s| s.snapshot().workspace.starts_with(&worker.path))
            .cloned()
            .collect();
        let stopped = handles.len();
        let mut stops = tokio::task::JoinSet::new();
        for handle in handles {
            crate::log!("session {}: stopping for worker delete", handle.key);
            stops.spawn(async move { handle.stop(StopReason::Requested).await });
        }
        while stops.join_next().await.is_some() {}
        // Leftovers were checked above (or forced); the sessions just stopped can't have added commits worth keeping
        // without the user seeing them, but check again unless forced.
        let retiring = self.worker_parent_chat(&worker.source, worker.item_id.as_deref());
        let warning =
            blocking(move || crate::project::remove_worker(&removal, mise.as_ref(), source_git(&git))).await?;
        self.worker_deleted(&worker.path);
        self.archive_worker_sessions(&name, held, sessions);
        // The parent's work is done: its chat goes to the project's History with the worker's sessions.
        if let Some(chat) = retiring {
            self.retire_chat(chat);
        }
        Ok(Deleted { stopped, warning })
    }

    /// Refuses a confirmed deletion when a worker changed since the user saw it: the parent's (`role`) against `seen`
    /// itself, a child's against its entry. A child's worker the confirmation didn't show is a change.
    async fn check_seen(&self, worker: &WorkerInfo, name: &str, role: DeleteRole, seen: &DeleteSeen) -> Result<()> {
        let (sessions, leftovers) = match role {
            DeleteRole::Parent => (&seen.sessions, &seen.leftovers),
            DeleteRole::Child => match seen.children.iter().find(|child| child.path == worker.path) {
                Some(child) => (&child.sessions, &child.leftovers),
                None => {
                    return Err(WorkerRefusal::Changed {
                        path: worker.path.clone(),
                    });
                }
            },
        };
        let mut now: Vec<SessionKey> = self
            .records
            .in_worker(&worker.source, name)
            .into_iter()
            .filter(standalone)
            .filter(|r| {
                !matches!(
                    r.placement,
                    Placement::Worker {
                        worker: WorkerPlacement::Archived { .. }
                    }
                )
            })
            .map(|r| r.key)
            .collect();
        let mut shown = sessions.clone();
        now.sort_unstable();
        shown.sort_unstable();
        let path = worker.path.clone();
        let found = blocking(move || Ok(crate::project::worker_leftovers(&path))).await?;
        match now == shown && &found == leftovers {
            true => Ok(()),
            false => Err(WorkerRefusal::Changed {
                path: worker.path.clone(),
            }),
        }
    }

    /// Which of a source checkout's committed grants apply to work the daemon does there (worker Git, the update rule,
    /// `[workers.permissions]`), from the user's decision; none when it can't be read.
    pub(crate) fn source_filter(&self, source: &std::path::Path) -> crate::config::GrantFilter {
        crate::launch::resolve_workspace(source)
            .ok()
            .and_then(|ws| self.trust_state(&ws).ok())
            .map_or(crate::config::GrantFilter::None, |state| state.filter())
    }

    /// Git for a checkout (a new worker, or a source after a deletion), run in the sandbox a launch there gets, with
    /// the source's trust decision. Creation needs it; deletion goes on without it.
    async fn checkout_git(&self, workspace: &Workspace) -> Result<crate::launch::git::CheckoutGit> {
        let filter = self.source_filter(workspace.source());
        crate::launch::git::CheckoutGit::for_workspace(
            &self.config(),
            &self.integrations,
            &self.base_env,
            workspace,
            &filter,
        )
        .await
        .map_err(|e| WorkerRefusal::InvalidConfiguration {
            message: format!("can't sandbox Git for {}: {e}", workspace.checkout.display()),
        })
    }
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

/// A worker removal checked and planned, with what carrying it out needs.
struct PlannedRemoval {
    removal: crate::project::Removal,
    git: Arc<std::result::Result<crate::launch::git::CheckoutGit, String>>,
    mise: Option<crate::project::Mise>,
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

/// The sandboxed Git a deletion uses, or why there's none.
fn source_git(git: &std::result::Result<crate::launch::git::CheckoutGit, String>) -> SourceGit<'_> {
    match git {
        Ok(git) => SourceGit::Ready(git),
        Err(why) => SourceGit::Unavailable(why.clone()),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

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

    /// Two operations on one source run one after another; on two sources, at once.
    #[tokio::test]
    async fn one_operation_at_a_time_per_source() {
        let locks = SourceLocks::default();
        let (a, b) = (PathBuf::from("/p/a"), PathBuf::from("/p/b"));
        let held = locks.hold(&a).await;
        let same = tokio::time::timeout(Duration::from_millis(50), locks.hold(&a)).await;
        assert!(same.is_err(), "the same source waits");
        let other = tokio::time::timeout(Duration::from_millis(50), locks.hold(&b)).await;
        assert!(other.is_ok(), "another source doesn't");
        drop(held);
        let after = tokio::time::timeout(Duration::from_millis(50), locks.hold(&a)).await;
        assert!(after.is_ok(), "free once released");
    }
}
