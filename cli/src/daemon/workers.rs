//! Creating and listing workers, for every caller: the control socket (`piton worker`, so nvim), the creation route, and
//! a session's channel (`agent/workers.rs`). Creations and updates in one source run one at a time, whoever asks: each
//! holds its source's lock from its first check to its last change. Deleting them is `worker_deletions.rs`'s.

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use tokio::sync::watch;

use super::{Daemon, protocol::WorkerEntry};
use crate::{
    project::{CreateRequest, WorkerInfo, WorkerPhase, WorkerRefusal, identity::ProjectId, place::CheckoutPlace},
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
    async fn hold(&self, project: ProjectId) -> tokio::sync::OwnedMutexGuard<()> {
        let slot = lock(&self.0).entry(project).or_default().clone();
        slot.lock_owned().await
    }
}

impl Daemon {
    /// The worker at `path`, its item and base from the recorded rows. Blocking: Git config and the layout.
    pub fn worker_info(&self, path: &std::path::Path) -> Result<WorkerInfo> {
        crate::project::worker_info(path, &|source| self.worker_rows(source))
    }

    /// The workers of the kept `source`, their items and bases from the recorded rows. Blocking.
    pub fn source_workers(&self, source: &std::path::Path) -> Result<Vec<WorkerInfo>> {
        let place = self.project_source(source)?;
        crate::project::list_workers(place.source(), &|source| self.worker_rows(source))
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
        let _held = self.source_lock(&source).await?;
        // It may have waited long for the lock.
        CheckoutPlace::kept_source(&source)?;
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
        let made = self.make_worker(source, request, phase).await;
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
        source: PathBuf,
        request: CreateRequest,
        phase: watch::Sender<WorkerPhase>,
    ) -> Result<WorkerInfo> {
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
        // As a launch in the worker finds it, so the reset's sandbox is that launch's: a worker of `source`, or nothing.
        let made = cloned
            .worker()
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        let git = match CheckoutPlace::kept_worker(&source, &made.unwrap_or_default()) {
            Ok(worker) => self.checkout_git(&worker).await,
            Err(refusal) => Err(refusal.into()),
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

    /// Which grants of a source checkout's settings apply to work the daemon does there (worker Git, the update rule,
    /// `[workers.permissions]`), from the user's decision; none when it can't be read.
    pub(crate) fn source_filter(&self, source: &std::path::Path) -> crate::config::KeptGrants {
        self.project_source(source)
            .ok()
            .and_then(|place| self.trust_state(&place.workspace()).ok())
            .map_or_else(crate::config::KeptGrants::none, |trust| trust.filter())
    }

    /// Git for a checkout (a new worker, or a source after shipping), run in the sandbox a launch there gets, with the
    /// source's trust decision.
    pub(super) async fn checkout_git(&self, place: &CheckoutPlace) -> Result<crate::launch::git::CheckoutGit> {
        let workspace = &place.workspace();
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
