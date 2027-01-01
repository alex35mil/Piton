//! Which project's checkout a path is: the one place in the daemon that decides it, for a path from a client, an agent, or a
//! saved record. Everything that launches, reads a project's settings or trust, or records a folder starts from the
//! [`CheckoutPlace`] it gives, never from a path. In doubt it refuses and says why.
//!
//! A path from outside is looked up now and made canonical once ([`Daemon::found_place`]). A path Piton kept has to be
//! exactly what it was ([`Daemon::record_place`], [`checkout_place`], [`CheckoutPlace::kept_source`]): what the user points at now is a
//! choice, what a record points at is a memory. The apps send back paths Piton gave them, so theirs is a kept one as soon as
//! a project has it ([`Daemon::chosen_source`]).

use std::path::{Path, PathBuf};

use super::{Caller, Daemon, RouteError};
use crate::{
    project::{
        Relation, WorkerInfo, WorkerRefusal,
        identity::ProjectId,
        place::{CheckoutPlace, PlaceRefusal},
    },
    session::{CheckoutOf, NewCheckout, Placement, Record, SessionKey, WorkerPlacement, lock},
};

impl From<PlaceRefusal> for RouteError {
    fn from(refusal: PlaceRefusal) -> Self {
        RouteError::Project {
            message: refusal.to_string(),
        }
    }
}

impl Daemon {
    /// The checkout at `path` now, which `caller` names: a source or a worker. The apps' are held to the roots.
    pub(super) fn found_place(&self, path: &Path, caller: Caller) -> Result<CheckoutPlace, RouteError> {
        self.under_roots(CheckoutPlace::at(path)?, caller)
    }

    /// The source checkout a new session or a chat is asked for in. The CLI may name a worker for its project. The apps name
    /// the source an opened project gave them, and the daemon's own callers one it kept: what's at such a path by now
    /// is refused when it's no longer that source.
    pub(super) fn chosen_source(&self, path: &Path, caller: Caller) -> Result<CheckoutPlace, RouteError> {
        // Asked before the match: `project_source` takes the state's lock itself.
        let known = lock(&self.state).source_known(path)?;
        let place = match caller {
            Caller::Cli => CheckoutPlace::at(path)?.of_its_project()?,
            Caller::Apps => match known {
                true => self.project_source(path)?,
                false => CheckoutPlace::kept_source(CheckoutPlace::at(path)?.checkout())?,
            },
            Caller::Chat { .. } | Caller::Agent { .. } => self.project_source(path)?,
        };
        self.under_roots(place, caller)
    }

    /// The source checkout of the project the apps name by its number, held to the roots.
    pub fn project_place(&self, project: ProjectId) -> Result<CheckoutPlace, RouteError> {
        let found = lock(&self.state).project(project)?.ok_or_else(|| RouteError::Project {
            message: format!("no project {project}"),
        })?;
        self.under_roots(self.project_source(&found.path)?, Caller::Apps)
    }

    pub(super) fn under_roots(&self, place: CheckoutPlace, caller: Caller) -> Result<CheckoutPlace, RouteError> {
        match caller {
            Caller::Apps => {
                let roots = crate::apps::workspace_roots(&self.config().roots);
                crate::apps::check_workspace(&roots, place.source())
                    .map_err(|e| RouteError::Project { message: e.to_string() })?;
            }
            Caller::Cli | Caller::Chat { .. } | Caller::Agent { .. } => {}
        }
        Ok(place)
    }

    /// The worker at `path` now, which the user or an agent names to delete it, with its recorded item and base.
    pub fn found_worker(&self, path: &Path) -> Result<WorkerInfo, WorkerRefusal> {
        let not_one = || WorkerRefusal::NotAWorker { path: path.into() };
        match CheckoutPlace::at(path) {
            Ok(place) => match place.relation() {
                Relation::Worker { .. } => self.worker_info(place.checkout()),
                Relation::Source => Err(not_one()),
            },
            Err(PlaceRefusal::Gone { .. } | PlaceRefusal::Inside { .. }) => Err(not_one()),
            Err(
                refusal @ (PlaceRefusal::Unreadable { .. }
                | PlaceRefusal::Another { .. }
                | PlaceRefusal::NotItsWorker { .. }
                | PlaceRefusal::SourceGone { .. }
                | PlaceRefusal::NoWorkers { .. }
                | PlaceRefusal::Misplaced { .. }),
            ) => Err(refusal.into()),
        }
    }

    /// [`record_place`] of session `key`; none once it's gone.
    pub fn session_place(&self, key: SessionKey) -> Option<Result<CheckoutPlace, PlaceRefusal>> {
        self.records.get(key).map(|record| self.record_place(&record))
    }

    /// Where `record`'s session runs, or ran, or, while it waits for its worker, its source: what a launch there, its trust,
    /// and its settings are read from. A project that was moved, with a link left in its place or above it, is followed when
    /// it's the same repository.
    pub(super) fn record_place(&self, record: &Record) -> Result<CheckoutPlace, PlaceRefusal> {
        let folder = record.workspace().unwrap_or_else(|| record.project.clone());
        self.followed(&record.project, &folder, |source| kept_place(record, source))
    }

    /// Where a project app a killed daemon left ran, followed as [`Daemon::record_place`] is.
    pub(super) fn left_run_place(&self, source: &Path, checkout: &Path) -> Result<CheckoutPlace, PlaceRefusal> {
        let kept = crate::session::checkout_of(source, checkout);
        self.followed(source, checkout, |source| match &kept {
            Some(CheckoutOf::Source) => CheckoutPlace::kept_source(source),
            Some(CheckoutOf::Worker { name }) => CheckoutPlace::kept_worker(source, name),
            None => kept_checkout(source, checkout),
        })
    }

    /// The place `find` gives in the kept `source`, or, once that was moved, in its new one: only the very folder that
    /// `folder`, a path kept with it, leads to now. Whatever else is found, or isn't, the first refusal stands: a worker
    /// that stayed behind when its source was moved isn't gone.
    fn followed(
        &self,
        source: &Path,
        folder: &Path,
        find: impl Fn(&Path) -> Result<CheckoutPlace, PlaceRefusal>,
    ) -> Result<CheckoutPlace, PlaceRefusal> {
        find(source).or_else(|refusal| {
            let moved = self.moved_source(source).and_then(|moved| find(moved.source()).ok());
            moved.filter(|place| place.is_at(folder)).ok_or(refusal)
        })
    }

    /// The kept `source`, also after it was moved, as [`Daemon::record_place`] follows it: for everything asked for a kept
    /// project, whoever asks.
    pub(super) fn project_source(&self, source: &Path) -> Result<CheckoutPlace, PlaceRefusal> {
        CheckoutPlace::kept_source(source).or_else(|refusal| self.moved_source(source).ok_or(refusal))
    }

    /// [`Daemon::project_source`], for a worker its session will look for beside the kept `source`: a source that was moved
    /// alone, away from the folder its workers are in, is refused.
    pub(super) fn project_source_with_workers(&self, source: &Path) -> Result<CheckoutPlace, PlaceRefusal> {
        let place = self.project_source(source)?;
        let beside = |source: &Path| Some(std::fs::canonicalize(source.parent()?).ok()?.join(source.file_name()?));
        match beside(source).as_deref() == Some(place.source()) {
            true => Ok(place),
            false => Err(PlaceRefusal::Another {
                path: source.into(),
                found: place.source().into(),
            }),
        }
    }

    fn moved_source(&self, source: &Path) -> Option<CheckoutPlace> {
        let mark = lock(&self.state).source_mark(source).ok()??;
        CheckoutPlace::moved_source(source, &mark).ok()
    }

    /// Keeps what tells `record`'s project from other repositories, now that a launch found it at `place`, and its
    /// remote's address, before an agent works there.
    pub(super) fn mark_project(&self, record: &Record, place: &CheckoutPlace) {
        self.remember_address(place.source());
        if let Some(mark) = place.mark()
            && let Err(e) = lock(&self.state).mark_source(&record.project, &mark)
        {
            crate::log!("{}: can't keep what tells it apart: {e}", record.project.display());
        }
    }

    /// Keeps the clone a launch found `record`'s session in as its folder. One found through a link the user left when they
    /// moved the project stays named by the place it was kept with.
    ///
    /// In [`Daemon::join_worker`]. One that can't be kept is an error: a deletion goes by it.
    pub(super) fn keep_folder(&self, record: &Record, place: &CheckoutPlace) -> Result<(), RouteError> {
        match &record.placement {
            Placement::Worker {
                worker: WorkerPlacement::Active { .. },
            } if place.source() == record.project && record.workspace().as_deref() == Some(place.checkout()) => {
                lock(&self.state).session_in_clone(record.key, place.source(), place.checkout())?;
                Ok(())
            }
            Placement::Worker { .. } | Placement::Source { .. } => Ok(()),
        }
    }

    /// Whether the apps can resume a pi file of the kept `source` that ran in `folder`: its project and its checkout pass
    /// what the resume checks.
    pub(super) fn resumable(&self, source: &Path, folder: &Path) -> bool {
        kept_checkout(source, folder).is_ok_and(|place| self.under_roots(place, Caller::Apps).is_ok())
    }

    /// [`checkout_place`] of an existing worker, which has its number from now on.
    pub(super) fn existing_worker(&self, source: &Path, name: &str) -> Result<CheckoutPlace, RouteError> {
        let worker = CheckoutPlace::kept_worker(source, name)?;
        lock(&self.state).clone_folder(worker.source(), worker.checkout())?;
        Ok(worker)
    }
}

/// `record`'s place in the project whose source is at `source`.
fn kept_place(record: &Record, source: &Path) -> Result<CheckoutPlace, PlaceRefusal> {
    match &record.placement {
        Placement::Source { .. }
        | Placement::Worker {
            worker: WorkerPlacement::Pending { .. },
        } => CheckoutPlace::kept_source(source),
        Placement::Worker {
            worker: WorkerPlacement::Active { name, .. } | WorkerPlacement::Archived { name, .. },
        } => CheckoutPlace::kept_worker(source, name),
    }
}

/// Whether nothing is where `record`'s session ran. What can't be looked at, or is another project's, is there: its session
/// stays, and doesn't launch meanwhile.
pub(super) fn place_gone(record: &Record) -> bool {
    match kept_place(record, &record.project) {
        Err(PlaceRefusal::Gone { .. }) => true,
        Ok(_)
        | Err(
            PlaceRefusal::Unreadable { .. }
            | PlaceRefusal::Inside { .. }
            | PlaceRefusal::Another { .. }
            | PlaceRefusal::NotItsWorker { .. }
            | PlaceRefusal::SourceGone { .. }
            | PlaceRefusal::NoWorkers { .. }
            | PlaceRefusal::Misplaced { .. },
        ) => false,
    }
}

/// The source whose worker was at `path`, where nothing is any more: a deletion asked for again.
pub fn deleted_workers_source(path: &Path) -> Option<PathBuf> {
    crate::project::gone_worker_source(path)
}

/// A worker's `path` as its deletion keeps it, also once nothing is there any more.
pub(super) fn worker_path(path: &Path) -> PathBuf {
    let gone = || Some(std::fs::canonicalize(path.parent()?).ok()?.join(path.file_name()?));
    std::fs::canonicalize(path)
        .ok()
        .or_else(gone)
        .unwrap_or_else(|| path.to_path_buf())
}

/// Where a session in `checkout` of the kept `source` would run, or, for a new worker, what it's cloned from.
pub(super) fn checkout_place(source: &Path, checkout: &NewCheckout) -> Result<CheckoutPlace, PlaceRefusal> {
    match checkout {
        NewCheckout::Source | NewCheckout::NewWorker => CheckoutPlace::kept_source(source),
        NewCheckout::Worker { name } => CheckoutPlace::kept_worker(source, name),
    }
}

/// The checkout of the kept `source` that `folder`, a path kept with it, is: the source itself or its worker there. Search
/// says by it whether a pi file can be resumed, and the resume decides by it.
pub(super) fn kept_checkout(source: &Path, folder: &Path) -> Result<CheckoutPlace, PlaceRefusal> {
    match crate::session::checkout_of(source, folder) {
        Some(CheckoutOf::Source) => CheckoutPlace::kept_source(source),
        Some(CheckoutOf::Worker { name }) => CheckoutPlace::kept_worker(source, &name),
        None => Err(PlaceRefusal::NotItsWorker {
            path: folder.into(),
            source_checkout: source.into(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::place::tests::Disk;

    /// What decides a path's project is this file and `project/place.rs`: nothing else that serves a request resolves one.
    #[test]
    fn nothing_else_in_the_daemon_resolves_a_path() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        // Each with why it may: the count is of the lines outside tests.
        let allowed = [
            // Protected files: where a write really lands. No project is read from it.
            ("agent/git.rs", 1),
            ("agent/protected.rs", 4),
            // The roots themselves, whether a folder is under one, and what the picker's folder tree shows.
            ("apps/workspaces.rs", 3),
            // The project folders in Settings, in the picker's order.
            ("apps/settings/mod.rs", 1),
            // A folder above projects, whose settings the user answers for: no checkout.
            ("daemon/mod.rs", 1),
            // An app's bundle inside its checkout.
            ("daemon/project_apps.rs", 2),
            // The Assistant's folder, made canonical where it enters.
            ("daemon/chats/mod.rs", 1),
            // Item and base of the worker at a place that was just checked.
            ("daemon/context.rs", 1),
            ("daemon/drafts.rs", 1),
            ("daemon/workers.rs", 2),
            // The favorites in the user's file, matched with the folder they star.
            ("daemon/projects.rs", 2),
            // A pi file and the folder it's in.
            ("daemon/route.rs", 2),
            // Configuration files.
            ("daemon/watch.rs", 2),
        ];
        let calls = [
            "resolve_workspace(",
            "project::resolve(",
            "source_of(",
            "worker_info(",
            "gone_worker_source(",
            "canonicalize(",
        ];
        let mut found = Vec::new();
        let mut folders = vec![
            src.join("daemon"),
            src.join("agent"),
            src.join("apps"),
            src.join("tracker"),
        ];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                let name = path.strip_prefix(&src).unwrap().to_string_lossy().into_owned();
                if name == "daemon/places.rs" || name.ends_with("tests.rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                // Not at the first `#[cfg(test)]`: a file can export something for tests far above its code.
                let code = text.split("#[cfg(test)]\nmod tests").next().unwrap_or_default();
                let count = code
                    .lines()
                    .filter(|line| !line.trim_start().starts_with("//"))
                    .filter(|line| calls.iter().any(|call| line.contains(call)))
                    .count();
                if count > 0 {
                    found.push((name, count));
                }
            }
        }
        found.sort();
        let mut allowed: Vec<(String, usize)> = allowed.iter().map(|(name, n)| (name.to_string(), *n)).collect();
        allowed.sort();
        assert_eq!(found, allowed);
    }

    #[test]
    fn a_pi_files_folder_is_the_sources_own() {
        let disk = Disk::new();
        let app = disk.repository("app");
        let fix = disk.worker(&app, "fix");
        assert_eq!(kept_checkout(&app, &app).unwrap().checkout(), app);
        assert_eq!(kept_checkout(&app, &fix).unwrap().checkout(), fix);
        assert!(kept_checkout(&app, &disk.repository("other")).is_err());
        std::fs::remove_dir_all(&fix).unwrap();
        disk.repository("app.workers/fix");
        assert!(kept_checkout(&app, &fix).is_err(), "another repository has its place");
    }
}
