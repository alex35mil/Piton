//! Which project's checkout a path is: the one place in the daemon that decides it, for a path from a client, an agent, or a
//! saved record. Everything that launches, reads a project's settings or trust, or records a folder starts from the
//! [`CheckoutPlace`] it gives, never from a path. In doubt it refuses and says why.
//!
//! A path from outside is looked up now and made canonical once ([`Daemon::found_place`]). A path Piton kept has to be
//! exactly what it was ([`Daemon::record_place`], [`checkout_place`], [`CheckoutPlace::kept_source`]): what the user points at now is a
//! choice, what a record points at is a memory. The apps send back paths Piton gave them, so theirs is a kept one as soon as
//! a project has it ([`Daemon::chosen_source`]).
//!
//! A path can have had several repositories, so a place is also asked whose it is ([`Daemon::project_of`]): what belongs to a
//! project by its number, such as a session, is refused where another project's repository is ([`Daemon::belongs`]).

use std::path::{Path, PathBuf};

use super::{Caller, Daemon, RouteError};
use crate::{
    project::{
        Relation, WorkerInfo, WorkerRefusal,
        identity::{FolderId, ProjectId, ProjectOnHost, ProjectRef},
        place::{CheckoutPlace, PlaceRefusal, look},
        repository::Repository,
    },
    session::{CheckoutOf, DraftProject, NewCheckout, Owner, Placement, Record, SessionKey, WorkerPlacement, lock},
    state::{FoundSource, StateError},
};

impl From<PlaceRefusal> for RouteError {
    fn from(refusal: PlaceRefusal) -> Self {
        RouteError::Project {
            message: refusal.to_string(),
        }
    }
}

impl Daemon {
    /// The project of the repository at `place`'s source, which has its path from now on: one that's known there, else the
    /// same project's or a new one's (`State::record_source`).
    pub(super) fn project_of(&self, place: &CheckoutPlace) -> Result<FoundSource, PlaceRefusal> {
        self.project_of_repository(place.source_repository()?)
    }

    pub(super) fn project_of_repository(&self, repository: &Repository) -> Result<FoundSource, PlaceRefusal> {
        let failed = |e: StateError| unreadable(repository.path(), &e);
        if let Some(known) = lock(&self.state).known_source(repository).map_err(failed)? {
            if known.read_commits {
                self.read_first_commits(known.found.folder, repository.clone());
            }
            return Ok(known.found);
        }
        // Git may take a while in a large repository: the database isn't held meanwhile.
        let first_commits = repository.first_commits();
        if !look(repository.path())?.continues(repository) {
            return Err(PlaceRefusal::Replaced {
                path: repository.path().into(),
            });
        }
        let state = lock(&self.state);
        match state.known_source(repository).map_err(failed)? {
            Some(known) => Ok(known.found),
            None => state.record_source(repository, first_commits.as_ref()).map_err(failed),
        }
    }

    /// Reads `repository`'s first commits again, off the caller's way: one read at a time for its `folder`, and once more when
    /// its history went on meanwhile.
    fn read_first_commits(&self, folder: FolderId, mut repository: Repository) {
        if !lock(&self.reading_commits).insert(folder) {
            return;
        }
        let (state, reading) = (self.state.clone(), self.reading_commits.clone());
        std::thread::spawn(move || {
            loop {
                let commits = repository.first_commits();
                // They were read at its path: another one may be there by now.
                let same = look(repository.path()).is_ok_and(|now| now.continues(&repository));
                if let Some(commits) = commits.filter(|_| same)
                    && let Err(e) = lock(&state).keep_first_commits(&repository, &commits)
                {
                    crate::log!("{}: can't keep its first commits: {e}", repository.path().display());
                }
                // Looked at while nobody can ask for a read: whoever asked until now was told that one goes on.
                let mut reading = lock(&reading);
                match look(repository.path()) {
                    Ok(now) if now.continues(&repository) && now.mark() != repository.mark() => repository = now,
                    Ok(_) | Err(_) => {
                        reading.remove(&folder);
                        return;
                    }
                }
            }
        });
    }

    /// Refuses `place` when its source's repository is another project's than `project`, or when it's a worker, but not the
    /// clone Piton made there for the project that's at its source. One Piton has no record of making is let through, and
    /// shares no trust (`crate::trust`). So is one put where a deleted one was: whether anything starts there is
    /// [`Daemon::join_worker`]'s to say.
    pub(super) fn belongs(
        &self,
        place: CheckoutPlace,
        project: Option<ProjectId>,
    ) -> Result<CheckoutPlace, PlaceRefusal> {
        let found = self.project_of(&place)?;
        if project.is_some() && found.project != project {
            return Err(PlaceRefusal::AnotherProject {
                path: place.source().into(),
            });
        }
        match place.relation() {
            Relation::Source => Ok(place),
            Relation::Worker { .. } => {
                let made = lock(&self.state)
                    .clone_made(place.checkout())
                    .map_err(|e| unreadable(place.checkout(), &e))?;
                match made.is_none_or(|made| made.allows(&place.repository().id(), found.project)) {
                    true => Ok(place),
                    false => Err(PlaceRefusal::NotItsClone {
                        path: place.checkout().into(),
                    }),
                }
            }
        }
    }

    /// The source of the `project` a chat is about, as its sessions' is found.
    pub(super) fn chat_source(&self, project: &ProjectRef) -> Result<CheckoutPlace, PlaceRefusal> {
        self.source_of(&project.path, Some(project.id))
    }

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
            // A worker another project's repository left behind doesn't name the one that's at its source now.
            Caller::Cli => self.belongs(CheckoutPlace::at(path)?.of_its_project()?, None)?,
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
        self.numbered_place(project, Caller::Apps)
    }

    fn numbered_place(&self, project: ProjectId, caller: Caller) -> Result<CheckoutPlace, RouteError> {
        let found = lock(&self.state).project(project)?.ok_or_else(|| RouteError::Project {
            message: format!("no project {project}"),
        })?;
        self.under_roots(self.source_of(&found.path, Some(project))?, caller)
    }

    /// The source checkout a new session's target names, looked at now, and whose it is. What goes on from here takes these,
    /// never the path again.
    pub(super) fn target_source(
        &self,
        project: &DraftProject,
        caller: Caller,
    ) -> Result<(CheckoutPlace, FoundSource), RouteError> {
        let place = match (project, caller) {
            (DraftProject::Known(project), _) => self.numbered_place(self.own_project(project)?, caller)?,
            // Only an earlier app names one by its path: the project it can have meant, whatever is there by now.
            (DraftProject::Path { path }, Caller::Apps) => {
                let known = lock(&self.state).only_project_at(path)?;
                match known {
                    Some(project) => self.numbered_place(project, caller)?,
                    None if lock(&self.state).path_shared(path)? => {
                        return Err(PlaceRefusal::Shared { path: path.clone() }.into());
                    }
                    None => self.chosen_source(path, caller)?,
                }
            }
            (DraftProject::Path { path }, Caller::Cli | Caller::Chat { .. } | Caller::Agent { .. }) => {
                self.chosen_source(path, caller)?
            }
        };
        let found = self.project_of(&place)?;
        Ok((place, found))
    }

    /// The number of `project`, one of this host's.
    pub(super) fn own_project(&self, project: &ProjectOnHost) -> Result<ProjectId, RouteError> {
        match project.host == self.host_id {
            true => Ok(project.id),
            false => Err(RouteError::Project {
                message: "this was written for a project on another Mac".into(),
            }),
        }
    }

    pub(super) fn on_this_host(&self, id: ProjectId) -> ProjectOnHost {
        ProjectOnHost {
            id,
            host: self.host_id.clone(),
        }
    }

    /// The project an app's first save is for, also when its repository isn't there now. `Path` is what an earlier app kept:
    /// it gets its project here, once. One that nobody can tell is a project of its own (`State::unplaced_project`). None
    /// for a path the apps may not name.
    pub(super) fn written_for(&self, project: &DraftProject) -> Result<Option<ProjectOnHost>, RouteError> {
        let path = match project {
            DraftProject::Known(project) => {
                let id = self.own_project(project)?;
                let kept = lock(&self.state).project(id)?;
                return Ok(kept
                    .filter(|kept| self.may_be_under_roots(&kept.path))
                    .map(|_| project.clone()));
            }
            DraftProject::Path { path } => path,
        };
        if !self.may_be_under_roots(path) {
            return Ok(None);
        }
        let (only, shared) = {
            let state = lock(&self.state);
            (state.only_project_at(path)?, state.path_shared(path)?)
        };
        let found = match (only, shared) {
            (Some(only), _) => Some(only),
            (None, true) => None,
            // Nobody had it: whoever is there now, as far as there is one.
            (None, false) => match self.chosen_source(path, Caller::Apps) {
                Ok(place) => self.project_of(&place)?.project,
                Err(RouteError::Project { .. }) => None,
                Err(other) => return Err(other),
            },
        };
        let id = match found {
            Some(found) => found,
            None => lock(&self.state).unplaced_project(path)?,
        };
        Ok(Some(self.on_this_host(id)))
    }

    /// Whether `path` is written as one under the roots: for what is only kept, where nothing may be any more.
    fn may_be_under_roots(&self, path: &Path) -> bool {
        let plain = path
            .components()
            .all(|part| !matches!(part, std::path::Component::ParentDir));
        plain
            && crate::apps::workspace_roots(&self.config().roots)
                .iter()
                .any(|root| path.starts_with(root))
    }

    /// The source of `place`'s project, the very one `place` was found with: whose trust and settings a new session has.
    pub(super) fn source_place(&self, place: &CheckoutPlace) -> Result<CheckoutPlace, PlaceRefusal> {
        CheckoutPlace::kept_source(place.source())?.still(place.source_repository()?)
    }

    /// Whether `place`, whose source is `found`'s, is where `project` is: it has the number, or it's the new place of one
    /// that was moved with a link left behind, which has a number of its own.
    pub(super) fn is_place_of(&self, project: &ProjectOnHost, place: &CheckoutPlace, found: FoundSource) -> bool {
        self.own_project(project).is_ok_and(|id| {
            found.project == Some(id)
                || self
                    .numbered_place(id, Caller::Cli)
                    .is_ok_and(|its| its.source() == place.source())
        })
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
        match CheckoutPlace::layout_at(path) {
            Ok((checkout, Relation::Worker { .. })) => self.worker_info(&checkout),
            Ok((_, Relation::Source)) => Err(not_one()),
            Err(PlaceRefusal::Gone { .. } | PlaceRefusal::Inside { .. }) => Err(not_one()),
            Err(
                refusal @ (PlaceRefusal::Unreadable { .. }
                | PlaceRefusal::Another { .. }
                | PlaceRefusal::NotItsWorker { .. }
                | PlaceRefusal::SourceGone { .. }
                | PlaceRefusal::NoWorkers { .. }
                | PlaceRefusal::Misplaced { .. }
                | PlaceRefusal::Replaced { .. }
                | PlaceRefusal::AnotherProject { .. }
                | PlaceRefusal::NotItsClone { .. }
                | PlaceRefusal::Shared { .. }),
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
        let project = self.record_project(record)?;
        self.followed(&record.project, project, &folder, |source| kept_place(record, source))
    }

    /// The project `record`'s session was made in. None for the Assistant's.
    pub(super) fn record_project(&self, record: &Record) -> Result<Option<ProjectId>, PlaceRefusal> {
        lock(&self.state)
            .session_project(record.key)
            .map_err(|e| unreadable(&record.project, &e))
    }

    /// The project the agent of `record`'s session works for: its chat's, when it runs one, else the one the session was made in.
    /// They're one, but for a chat of a project that was moved with a link left behind: its new sessions are made in the new
    /// place, which has a number of its own. So whoever starts, finds, or writes to something for an agent asks here. None for
    /// the Assistant's.
    pub(super) fn agents_project(&self, record: &Record) -> Result<Option<ProjectRef>, PlaceRefusal> {
        let failed = |e: StateError| unreadable(&record.project, &e);
        let state = lock(&self.state);
        match record.owner {
            Owner::Chat { chat } => {
                let chat = state.chat(chat).map_err(failed)?;
                Ok(chat.and_then(|chat| chat.subject.project().cloned()))
            }
            Owner::Standalone => match state.session_project(record.key).map_err(failed)? {
                Some(id) => Ok(state.project(id).map_err(failed)?.map(|its| ProjectRef {
                    path: record.project.clone(),
                    ..its
                })),
                None => Ok(None),
            },
        }
    }

    /// The projects whose agents that agent reaches: the one it works for, and, where that's another, the one its session was
    /// made in, which is the same repository.
    pub(super) fn reached_projects(&self, record: &Record) -> Result<Vec<ProjectId>, PlaceRefusal> {
        let works_for = self.agents_project(record)?.map(|project| project.id);
        let mut projects: Vec<ProjectId> = works_for.into_iter().chain(self.record_project(record)?).collect();
        projects.dedup();
        Ok(projects)
    }

    /// Which of the sessions kept with the path `source` are `project`'s: all, unless two projects' repositories have been
    /// there. What can't be read is nobody's.
    pub(super) fn sessions_of(&self, source: &Path, project: Option<ProjectId>) -> Vec<Record> {
        let records = self.records.standalone();
        let state = lock(&self.state);
        let shared = state.path_shared(source).unwrap_or(true);
        records
            .into_iter()
            .filter(|record| record.project == source)
            .filter(|record| match (shared, project) {
                (false, _) => true,
                (true, None) => false,
                (true, Some(_)) => state.session_project(record.key).is_ok_and(|its| its == project),
            })
            .collect()
    }

    /// Whether what's kept only with the path `source`, as workflow entities are, may be another project's than the one that's
    /// asking.
    pub(super) fn ambiguous(&self, source: &Path) -> bool {
        lock(&self.state).path_shared(source).unwrap_or(true)
    }

    /// The source of `record`'s project, where its title is found and its worker made from.
    pub(super) fn record_source(&self, record: &Record) -> Result<CheckoutPlace, PlaceRefusal> {
        self.source_of(&record.project, self.record_project(record)?)
    }

    /// Where a project app a killed daemon left ran, followed as [`Daemon::record_place`] is. Only the very `folder` it
    /// ran in: its `stop` is that one's. Moved, a source was recognized on the way, and a clone Piton made is compared.
    pub(super) fn left_run_place(
        &self,
        folder: FolderId,
        source: &Path,
        checkout: &Path,
    ) -> Result<CheckoutPlace, PlaceRefusal> {
        let kept = crate::session::checkout_of(source, checkout);
        let place = self.followed(source, None, checkout, |source| match &kept {
            Some(CheckoutOf::Source) => CheckoutPlace::kept_source(source),
            Some(CheckoutOf::Worker { name }) => CheckoutPlace::kept_worker(source, name),
            None => kept_checkout(source, checkout),
        })?;
        let replaced = || PlaceRefusal::Replaced {
            path: place.checkout().into(),
        };
        if place.checkout() != checkout {
            let made = lock(&self.state).made_repository(folder);
            return match made.map_err(|e| unreadable(checkout, &e))? {
                Some(made) if made != place.repository().id() => Err(replaced()),
                Some(_) | None => Ok(place),
            };
        }
        let found = self.project_of(&place)?;
        let there = lock(&self.state).checkout_folder(&place, found);
        match there.map_err(|e| unreadable(checkout, &e))? == folder {
            true => Ok(place),
            false => Err(replaced()),
        }
    }

    /// The place `find` gives in the kept `source`, or, once that was moved, in its new one: only the very folder that
    /// `folder`, a path kept with it, leads to now. Whatever else is found, or isn't, the first refusal stands: a worker
    /// that stayed behind when its source was moved isn't gone.
    fn followed(
        &self,
        source: &Path,
        project: Option<ProjectId>,
        folder: &Path,
        find: impl Fn(&Path) -> Result<CheckoutPlace, PlaceRefusal>,
    ) -> Result<CheckoutPlace, PlaceRefusal> {
        match find(source) {
            Ok(place) => self.belongs(place, project),
            Err(refusal) => {
                let moved = self
                    .moved_source(source, project)
                    .and_then(|moved| find(moved.source()).ok());
                moved.filter(|place| place.is_at(folder)).ok_or(refusal)
            }
        }
    }

    /// The kept `source`, also after it was moved, as [`Daemon::record_place`] follows it: for everything asked for a kept
    /// project, whoever asks.
    pub(super) fn project_source(&self, source: &Path) -> Result<CheckoutPlace, PlaceRefusal> {
        self.source_of(source, None)
    }

    /// The kept `source`, `project`'s when it's known whose it is.
    pub(super) fn source_of(&self, source: &Path, project: Option<ProjectId>) -> Result<CheckoutPlace, PlaceRefusal> {
        match (CheckoutPlace::kept_source(source), project) {
            (Ok(place), None) => Ok(place),
            (Ok(place), Some(_)) => self.belongs(place, project),
            (Err(refusal), _) => self.moved_source(source, project).ok_or(refusal),
        }
    }

    /// Whether `record`'s project is at the very path it was kept with.
    pub(super) fn source_at_home(&self, record: &Record) -> bool {
        self.record_source(record)
            .is_ok_and(|place| place.source() == record.project)
    }

    /// [`Daemon::record_source`], for a worker its session will look for beside it: a source that was moved alone, away from
    /// the folder its workers are in, is refused.
    pub(super) fn record_source_with_workers(&self, record: &Record) -> Result<CheckoutPlace, PlaceRefusal> {
        let place = self.record_source(record)?;
        let source = record.project.as_path();
        let beside = |source: &Path| Some(std::fs::canonicalize(source.parent()?).ok()?.join(source.file_name()?));
        match beside(source).as_deref() == Some(place.source()) {
            true => Ok(place),
            false => Err(PlaceRefusal::Another {
                path: source.into(),
                found: place.source().into(),
            }),
        }
    }

    fn moved_source(&self, source: &Path, project: Option<ProjectId>) -> Option<CheckoutPlace> {
        let mark = lock(&self.state).source_mark(source, project).ok()??;
        CheckoutPlace::moved_source(source, &mark).ok()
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
                lock(&self.state).session_in_clone(record.key, place.checkout())?;
                Ok(())
            }
            Placement::Worker { .. } | Placement::Source { .. } => Ok(()),
        }
    }

    /// Whether the apps can resume a pi file of the kept `source` that ran in `folder`: its project and its checkout pass
    /// what the resume checks.
    pub(super) fn resumable(&self, source: &Path, folder: &Path) -> bool {
        self.file_checkout(source, folder)
            .is_ok_and(|place| self.under_roots(place, Caller::Apps).is_ok())
    }

    /// [`kept_checkout`], for a pi file that ran in `folder`.
    pub(super) fn file_checkout(&self, source: &Path, folder: &Path) -> Result<CheckoutPlace, PlaceRefusal> {
        self.belongs(kept_checkout(source, folder)?, None)
    }

    /// Where a session in `checkout` of the kept `source` would run, or, for a new worker, what it's cloned from. `project`'s,
    /// when it's known whose the source was found to be.
    pub(super) fn checkout_place(
        &self,
        source: &Path,
        project: Option<ProjectId>,
        checkout: &NewCheckout,
    ) -> Result<CheckoutPlace, PlaceRefusal> {
        let place = match checkout {
            NewCheckout::Source | NewCheckout::NewWorker => CheckoutPlace::kept_source(source),
            NewCheckout::Worker { name } => CheckoutPlace::kept_worker(source, name),
        }?;
        self.belongs(place, project)
    }

    /// [`Daemon::checkout_place`] of an existing worker, which has its number from now on.
    pub(super) fn existing_worker(
        &self,
        source: &Path,
        project: Option<ProjectId>,
        name: &str,
    ) -> Result<CheckoutPlace, RouteError> {
        let worker = self.belongs(CheckoutPlace::kept_worker(source, name)?, project)?;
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
            | PlaceRefusal::Misplaced { .. }
            | PlaceRefusal::Replaced { .. }
            | PlaceRefusal::AnotherProject { .. }
            | PlaceRefusal::NotItsClone { .. }
            | PlaceRefusal::Shared { .. },
        ) => false,
    }
}

/// How Piton may have kept the project that was at `path`, which the user names by where it was: as written, or with the links
/// in what's left of it followed.
pub(super) fn kept_paths(path: &Path) -> Vec<PathBuf> {
    let left = path.ancestors().skip(1).find_map(|folder| {
        let real = std::fs::canonicalize(folder).ok()?;
        Some(real.join(path.strip_prefix(folder).ok()?))
    });
    let mut paths = vec![path.to_path_buf()];
    paths.extend(left.filter(|left| left != path));
    paths
}

/// Where the user wants a folder, as Piton keeps it: the folder it's in has to be there, and it itself not yet.
pub(super) fn place_for(path: &Path) -> Result<PathBuf, PlaceRefusal> {
    if let Ok(real) = std::fs::canonicalize(path) {
        return Ok(real);
    }
    let gone = |path: &Path| PlaceRefusal::Gone { path: path.into() };
    let (folder, name) = path.parent().zip(path.file_name()).ok_or_else(|| gone(path))?;
    let folder = std::fs::canonicalize(folder).map_err(|_| gone(folder))?;
    Ok(folder.join(name))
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

/// What the database can't say about `path` isn't guessed.
fn unreadable(path: &Path, error: &StateError) -> PlaceRefusal {
    PlaceRefusal::Unreadable {
        path: path.into(),
        message: error.to_string(),
    }
}

/// The checkout of the kept `source` that `folder`, a path kept with it, is: the source itself or its worker there. Search
/// says by it whether a pi file can be resumed, and the resume decides by it.
fn kept_checkout(source: &Path, folder: &Path) -> Result<CheckoutPlace, PlaceRefusal> {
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
