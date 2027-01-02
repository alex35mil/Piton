//! Creating and listing workers, for every caller: the control socket (`piton worker`, so nvim), the creation route, and
//! a session's channel (`agent/workers.rs`). Creations and updates in one source run one at a time, whoever asks: each
//! holds its source's lock from its first check to its last change. Deleting them is `worker_deletions.rs`'s.

use std::{collections::HashMap, sync::Arc};

use tokio::sync::watch;

use super::{Daemon, protocol::WorkerEntry};
use crate::{
    project::{
        CreateRequest, WorkerInfo, WorkerPhase, WorkerRefusal,
        identity::ProjectId,
        place::{CheckoutPlace, PlaceRefusal},
    },
    session::lock,
};

type Result<T> = std::result::Result<T, WorkerRefusal>;

/// Runs blocking work off the runtime; a panic is a failed operation.
pub(super) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|e| Err(WorkerRefusal::Failed { message: e.to_string() }))
}

/// One lock per project, for its source checkout, made on first use.
#[derive(Debug, Default)]
pub struct SourceLocks(std::sync::Mutex<HashMap<ProjectId, Arc<tokio::sync::Mutex<()>>>>);

impl SourceLocks {
    /// Waits for the lock of `project`'s source: held for a whole creation or update there.
    pub(super) async fn hold(&self, project: ProjectId) -> tokio::sync::OwnedMutexGuard<()> {
        let slot = lock(&self.0).entry(project).or_default().clone();
        slot.lock_owned().await
    }
}

impl Daemon {
    /// The worker at `path`, its item and base from the recorded rows. Blocking: Git config and the layout.
    pub fn worker_info(&self, path: &std::path::Path) -> Result<WorkerInfo> {
        crate::project::worker_info(path, &|source| self.worker_rows(source))
    }

    /// The workers of the project at the kept `source`, their items and bases from the recorded rows. Blocking.
    pub fn source_workers(&self, source: &std::path::Path) -> Result<Vec<WorkerInfo>> {
        let place = self.project_source(source)?;
        self.workers_of(place.source(), self.project_of(&place)?.project)
    }

    /// The workers of `project` beside `source`. Another project's source may have been there, and its workers stay its own.
    /// Blocking.
    fn workers_of(&self, source: &std::path::Path, project: Option<ProjectId>) -> Result<Vec<WorkerInfo>> {
        let failed = |e: crate::state::StateError| WorkerRefusal::Failed { message: e.to_string() };
        let rows = match project {
            Some(project) => lock(&self.state).project_workers(project).map_err(failed)?,
            None => Vec::new(),
        };
        let mut workers = Vec::new();
        for worker in crate::project::list_workers(source, &|_| rows.clone())? {
            match lock(&self.state).clone_made(&worker.path).map_err(failed)? {
                Some(made) if Some(made.project) != project => {}
                Some(_) | None => workers.push(worker),
            }
        }
        Ok(workers)
    }

    /// The workers of the project `worker` was made for, also when another one is at its source's path by now. Blocking.
    pub(super) fn workers_beside(&self, worker: &WorkerInfo) -> Result<Vec<WorkerInfo>> {
        let made = lock(&self.state)
            .clone_made(&worker.path)
            .map_err(|e| WorkerRefusal::Failed { message: e.to_string() })?;
        match made {
            Some(made) => self.workers_of(&worker.source, Some(made.project)),
            None => self.source_workers(&worker.source),
        }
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

    /// The source of `place`'s project with its lock held, for work that changes it. It may have waited long for the lock:
    /// only for the repository `place` was found with.
    pub(super) async fn held_source(
        &self,
        place: &CheckoutPlace,
    ) -> Result<(CheckoutPlace, ProjectId, tokio::sync::OwnedMutexGuard<()>)> {
        let project = self.project_of(place)?.project.ok_or_else(|| WorkerRefusal::Failed {
            message: format!("{} is the Assistant's folder", place.source().display()),
        })?;
        let held = self.worker_locks.hold(project).await;
        let source = CheckoutPlace::kept_source(place.source())?.still(place.source_repository()?)?;
        Ok((source, project, held))
    }

    /// Waits for the lock of the project whose source is at `source`.
    pub(super) async fn source_lock(&self, source: &std::path::Path) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        let failed = |message: String| WorkerRefusal::Failed { message };
        let project = lock(&self.state)
            .project_at(source)
            .map_err(|e| failed(e.to_string()))?
            .ok_or_else(|| failed(format!("{} is the Assistant's folder", source.display())))?;
        Ok(self.worker_locks.hold(project.id).await)
    }

    /// Creates a worker of `place`'s source, `request`'s from now on: clones its working tree as it is, then brings the clone to its
    /// base branch (the work item's, else the default branch) with Git in the worker's own sandbox. The source isn't
    /// changed. `phase` gets what it's doing.
    pub async fn create_worker(
        &self,
        place: &CheckoutPlace,
        request: CreateRequest,
        phase: watch::Sender<WorkerPhase>,
    ) -> Result<WorkerInfo> {
        let source = place.source().to_path_buf();
        let request = CreateRequest {
            source: source.clone(),
            ..request
        };
        let (place, project, _held) = self.held_source(place).await?;
        // The sessions of the last worker of that name are still listed, in it.
        if let Some(refusal) =
            crate::project::name::slug(&request.name).and_then(|name| self.name_in_deletion(&source, name.as_str()))
        {
            return Err(refusal);
        }
        phase.send_replace(WorkerPhase::Local);
        // Only where nothing is. A path that can't be read may still have its worker: the creation refuses it, and its
        // row stays.
        let path = crate::project::name::slug(&request.name)
            .and_then(|name| Some(crate::project::workers_dir(&source)?.join(name.as_str())))
            .filter(|path| matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound));
        let recorded = |change: std::result::Result<(), crate::state::StateError>, path: &std::path::Path| {
            if let Err(e) = change {
                crate::log!("worker {}: can't record it: {e}", path.display());
            }
        };
        if let Some(path) = &path {
            self.failed_deletion_over(path);
            recorded(lock(&self.state).making_clone(path, crate::session::now_ms()), path);
        }
        let made = self.make_worker(&place, project, request, phase).await;
        // One that failed was removed again, whoever had listed it meanwhile.
        if let (Err(_), Some(path)) = (&made, &path) {
            let gone = lock(&self.state).worker_deleted(path, crate::session::now_ms());
            recorded(gone.map(drop), path);
        }
        made
    }

    /// Makes the worker, with its source's lock held.
    async fn make_worker(
        &self,
        place: &CheckoutPlace,
        project: ProjectId,
        request: CreateRequest,
        phase: watch::Sender<WorkerPhase>,
    ) -> Result<WorkerInfo> {
        let source = place.source().to_path_buf();
        let mise = self.worker_mise()?;
        let paths = self.config().paths.clone();
        // Opened first: a remote it can't sign in to is refused before anything is made.
        let opened = self.open_depot(place).await?;
        // It may have waited for the user's login: what follows is decided for the repository that's asked for, now.
        place.confirm()?;
        let filter = self
            .place_trust(place)
            .map_or_else(|_| crate::config::KeptGrants::none(), |trust| trust.filter());
        // What it's cloned by, and which files may be written, is decided by this one; its Git by a later look.
        let decided = filter.clone();
        let found = request
            .item_id
            .as_deref()
            .and_then(crate::relations::TrackerItemId::parse)
            .and_then(|item| self.work_base(&source, &item));
        let of = place.source_repository()?.clone();
        let cloned =
            blocking(move || crate::project::clone_worker(&request, &of, found, mise.as_ref(), &paths, &filter))
                .await?;
        // As a launch in the worker finds it, so the reset's sandbox is that launch's: a worker of `source`, or nothing.
        let made = cloned
            .worker()
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        let git = match cloned.from().continues(place.repository()) {
            true => match CheckoutPlace::kept_worker(&source, &made.unwrap_or_default())
                .and_then(|worker| worker.still(place.repository()))
            {
                Ok(worker) => self.checkout_git(&worker, opened).await,
                Err(refusal) => Err(refusal.into()),
            },
            false => Err(PlaceRefusal::Replaced { path: source }.into()),
        };
        let (git, depot) = match git {
            Ok((git, depot, filter)) if filter == decided => (git, depot),
            Ok(_) => {
                blocking(move || {
                    cloned.discard();
                    Ok(())
                })
                .await?;
                return Err(WorkerRefusal::Failed {
                    message: "what you trust in this project changed while the worker was made: try again".into(),
                });
            }
            Err(refusal) => {
                blocking(move || {
                    cloned.discard();
                    Ok(())
                })
                .await?;
                return Err(refusal);
            }
        };
        let made = blocking(move || {
            cloned.reset(&git, &depot, &|now| {
                phase.send_replace(now);
            })
        })
        .await?;
        self.worker_created(project, &made);
        Ok(made.worker)
    }

    /// The live sessions in `worker` or a folder inside it.
    pub fn sessions_in(&self, worker: &std::path::Path) -> Vec<crate::session::SessionKey> {
        lock(&self.sessions)
            .values()
            .filter(|s| s.snapshot().workspace.starts_with(worker))
            .map(|s| s.key)
            .collect()
    }

    /// The workers of `place`'s source, each with its live sessions.
    pub async fn list_workers(self: &Arc<Self>, place: &CheckoutPlace) -> Result<Vec<WorkerEntry>> {
        let daemon = self.clone();
        let source = place.source().to_path_buf();
        let workers = blocking(move || daemon.source_workers(&source)).await?;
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

    /// The trust that decides the work the daemon does at `place`'s source (worker Git, the update rule,
    /// `[workers.permissions]`), about the very repository it was found with. None when it can't be read: then no grant of
    /// its settings applies.
    pub(super) fn source_trust(&self, place: &CheckoutPlace) -> Option<crate::trust::WorkspaceTrust> {
        CheckoutPlace::kept_source(place.source())
            .and_then(|source| source.still(place.source_repository()?))
            .ok()
            .and_then(|source| self.place_trust(&source).ok())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// Two operations on one source run one after another; on two sources, at once.
    #[tokio::test]
    async fn one_operation_at_a_time_per_source() {
        let locks = SourceLocks::default();
        let (a, b) = (ProjectId(1), ProjectId(2));
        let held = locks.hold(a).await;
        let same = tokio::time::timeout(Duration::from_millis(50), locks.hold(a)).await;
        assert!(same.is_err(), "the same source waits");
        let other = tokio::time::timeout(Duration::from_millis(50), locks.hold(b)).await;
        assert!(other.is_ok(), "another source doesn't");
        drop(held);
        let after = tokio::time::timeout(Duration::from_millis(50), locks.hold(a)).await;
        assert!(after.is_ok(), "free once released");
    }
}
