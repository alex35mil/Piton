//! `piton project move`: the user moves a project to another folder, with its workers and its conversations, or says that
//! they moved the folders themselves. Only the control socket leads here, which no sandboxed agent reaches, and no app.
//!
//! What comes before the commit is undone when it fails, and can be done again: a move that's cut off isn't one yet, and the
//! same command makes it from wherever the folders are. So nothing is kept about one that goes on. It refuses rather than
//! handles: whatever still runs, and a place where something is.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use super::{Daemon, places, route::RouteError};
use crate::{
    pi::relocated::Conversations,
    project::{
        Relation,
        identity::{ProjectId, ProjectRef},
        place::{CheckoutPlace, PlaceRefusal},
        relocation::{NotAlong, Relocation, WorkerNow},
        repository::Repository,
    },
    session::{Lifecycle, PendingWorkerStatus, Placement, Record, SessionKey, WorkerPlacement, lock},
    state::{InUse, MovedProject, StateError, TrustRow},
};

/// A project that was moved.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProjectMoved {
    pub project: ProjectRef,
    /// The workers that came along.
    pub workers: usize,
    /// What didn't work once it was moved, for the user.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Why a project isn't moved. Nothing was changed.
#[derive(Debug, thiserror::Error)]
pub enum MoveRefusal {
    #[error(transparent)]
    Place(#[from] PlaceRefusal),
    #[error("{} is a worker of {}: name the project's own folder", path.display(), source_checkout.display())]
    Worker { path: PathBuf, source_checkout: PathBuf },
    #[error(
        "{} is there already. To change only big and small letters in its name, rename the folder in Finder, then run this again",
        to.display()
    )]
    NoMove { from: PathBuf, to: PathBuf },
    #[error(
        "the repository at {} isn't one Piton knows from {}. A new clone or another repository is a project of its own",
        to.display(), from.display()
    )]
    AnotherRepository { from: PathBuf, to: PathBuf },
    #[error("Piton knows no project at {}", from.display())]
    Unknown { from: PathBuf },
    #[error("the project at {} is there already, and nothing of it is left at {}", to.display(), from.display())]
    AlreadyThere { from: PathBuf, to: PathBuf },
    #[error("something is at {} already. Name a folder that isn't there yet", to.display())]
    Occupied { to: PathBuf },
    #[error("the project is at {} and at {}: one is a copy. Put the copy away first", from.display(), to.display())]
    Copied { from: PathBuf, to: PathBuf },
    #[error(
        "{} isn't in the folders the apps may use, and the project was. Add its \
         folder to `projects.folders` in Piton's settings first, or move the project into one of them",
        to.display()
    )]
    OutsideRoots { to: PathBuf },
    #[error("{} of the project: stop {} first", sessions(running), match running.len() { 1 => "it", _ => "them" })]
    Running { running: Vec<SessionKey> },
    #[error("an app of the project still runs. Stop it first")]
    AppRuns,
    #[error("a worker of the project is being deleted, or its deletion failed. Finish that first (`piton worker ls`)")]
    Deleting,
    #[error(transparent)]
    NotAlong(#[from] NotAlong),
    #[error("{} was opened in Piton already, and {in_use}", to.display())]
    InUse { to: PathBuf, in_use: InUse },
    #[error("can't have the worker at {} name its new place: {message}", path.display())]
    TakeOver { path: PathBuf, message: String },
    #[error("can't move its conversations: {message}")]
    Conversations { message: String },
    /// The one refusal after which something did change.
    #[error("{refusal}. And {left}. Put it back yourself, or run this again once the first is solved")]
    NotUndone { refusal: Box<MoveRefusal>, left: String },
    #[error(transparent)]
    State(#[from] StateError),
    #[error("{message}")]
    Failed { message: String },
}

fn sessions(running: &[SessionKey]) -> String {
    let keys: Vec<String> = running.iter().map(ToString::to_string).collect();
    match running.len() {
        1 => format!("session {} runs, or starts, and is one", keys.join("")),
        _ => format!("sessions {} run, or start, and are", keys.join(", ")),
    }
}

/// What a move was found to be.
struct Plan {
    relocation: Relocation,
    moved: MovedProject,
    /// The project is at its old place still: Piton moves it. Otherwise the user did.
    at_home: bool,
}

enum Planned {
    Move(Plan),
    /// It's there already: what a move that was cut off right at its end left is cleared up.
    Done {
        relocation: Relocation,
        project: ProjectId,
    },
}

/// Whether `record`'s session runs or starts.
fn runs(record: &Record) -> bool {
    match &record.placement {
        Placement::Source { lifecycle }
        | Placement::Worker {
            worker: WorkerPlacement::Active { lifecycle, .. },
        } => match lifecycle {
            Lifecycle::Creating { .. } | Lifecycle::Live { .. } => true,
            Lifecycle::Failed { .. } | Lifecycle::Stopped { .. } => false,
        },
        Placement::Worker {
            worker: WorkerPlacement::Pending { status, .. },
        } => match status {
            PendingWorkerStatus::Creating { .. } => true,
            PendingWorkerStatus::Failed { .. } => false,
        },
        Placement::Worker {
            worker: WorkerPlacement::Archived { .. },
        } => false,
    }
}

impl Daemon {
    /// Moves the project at `from` to `to`, with its workers folder, unless the user moved them already.
    pub(super) async fn move_project(self: &Arc<Self>, from: &Path, to: &Path) -> Result<ProjectMoved, MoveRefusal> {
        let plan = match self.planned_move(from, to)? {
            Planned::Move(plan) => plan,
            Planned::Done { relocation, project } => return self.clear_up_move(&relocation, project),
        };
        let keys = lock(&self.state).sessions_in_project(plan.moved.project)?;
        self.at_rest(plan.moved.project)?;
        // In the order of a session's step that makes a worker: its own lock, then the source's.
        let sessions = self.hold_sessions(keys).await;
        let source = self.worker_locks.hold(plan.moved.project).await;
        let daemon = self.clone();
        tokio::task::spawn_blocking(move || {
            let _held = (sessions, source);
            daemon.carry_out_move(&plan)
        })
        .await
        .unwrap_or_else(|e| Err(MoveRefusal::Failed { message: e.to_string() }))
    }

    /// Which project it is, where it is now, and whether it may be at `to`. Looks only.
    fn planned_move(&self, from: &Path, to: &Path) -> Result<Planned, MoveRefusal> {
        let to = places::place_for(to)?;
        let there = match to.symlink_metadata() {
            Ok(_) => Some(CheckoutPlace::at(&to)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(MoveRefusal::Failed {
                    message: format!("{}: {e}", to.display()),
                });
            }
        };
        for from in places::kept_paths(from) {
            let Ok(home) = CheckoutPlace::kept_source(&from) else {
                continue;
            };
            // Only what Piton had there: a folder nobody opened is no project yet.
            if !lock(&self.state).source_known(&from)? {
                continue;
            }
            self.project_of(&home)?;
            let Some(moved) = lock(&self.state).project_moved(&from, home.repository())? else {
                continue;
            };
            return match there {
                None => self.may_move(from, to, moved, home.repository(), true),
                Some(Ok(ref copy))
                    if copy.source() != from
                        && lock(&self.state).project_moved(&from, copy.repository())?.as_ref() == Some(&moved) =>
                {
                    Err(MoveRefusal::Copied { from, to })
                }
                // Another repository took the old place: the user may have moved the project that was there.
                Some(Ok(ref other)) if self.was_at(&from, other)?.is_some() => continue,
                Some(_) => Err(MoveRefusal::Occupied { to }),
            };
        }
        // It isn't at its old place.
        let Some(there) = there else {
            return Err(MoveRefusal::Unknown { from: from.into() });
        };
        let place = there?;
        match place.relation() {
            Relation::Source => {}
            Relation::Worker { source, .. } => {
                return Err(MoveRefusal::Worker {
                    path: place.checkout().into(),
                    source_checkout: source.clone(),
                });
            }
        }
        for from in places::kept_paths(from) {
            if let Some(moved) = self.was_at(&from, &place)? {
                return self.may_move(from, to, moved, place.repository(), false);
            }
        }
        let known = lock(&self.state).known_source(place.repository())?;
        let relocation = places::kept_paths(from)
            .iter()
            .rev()
            .find_map(|from| Relocation::new(from, &to));
        match (known.and_then(|known| known.found.project), relocation) {
            (Some(project), Some(relocation)) => Ok(Planned::Done { relocation, project }),
            (Some(_) | None, _) => Err(MoveRefusal::AnotherRepository { from: from.into(), to }),
        }
    }

    /// The project that was at `from` and is at `place` now.
    fn was_at(&self, from: &Path, place: &CheckoutPlace) -> Result<Option<MovedProject>, MoveRefusal> {
        Ok(lock(&self.state).project_moved(from, place.repository())?)
    }

    fn may_move(
        &self,
        from: PathBuf,
        to: PathBuf,
        moved: MovedProject,
        repository: &Repository,
        at_home: bool,
    ) -> Result<Planned, MoveRefusal> {
        let Some(relocation) = Relocation::new(&from, &to) else {
            return Err(MoveRefusal::NoMove { from, to });
        };
        let roots = crate::apps::workspace_roots(&self.config().roots);
        let inside = |path: &Path| roots.iter().any(|root| path.starts_with(root));
        // One of them may be the project's own old folder, which is gone.
        let config = self.config();
        let listed = config.roots.iter().flat_map(|root| {
            let root = crate::config::expand_home(root, &config.paths.home);
            places::kept_paths(&root)
        });
        let was_inside = inside(&from) || listed.into_iter().any(|root| from.starts_with(root));
        if was_inside && !inside(&to) {
            return Err(MoveRefusal::OutsideRoots { to });
        }
        if let Some(in_use) = lock(&self.state).place_in_use(&moved, &relocation, repository)? {
            return Err(MoveRefusal::InUse { to, in_use });
        }
        Ok(Planned::Move(Plan {
            relocation,
            moved,
            at_home,
        }))
    }

    /// Refuses while anything of `project` goes on.
    fn at_rest(&self, project: ProjectId) -> Result<(), MoveRefusal> {
        let keys = lock(&self.state).sessions_in_project(project)?;
        let running: Vec<SessionKey> = keys
            .into_iter()
            .filter(|key| self.session(*key).is_some() || self.records.get(*key).is_some_and(|record| runs(&record)))
            .collect();
        if !running.is_empty() {
            return Err(MoveRefusal::Running { running });
        }
        let state = lock(&self.state);
        if state.project_runs_apps(project)? {
            return Err(MoveRefusal::AppRuns);
        }
        match state.project_deletes_workers(project)? {
            true => Err(MoveRefusal::Deleting),
            false => Ok(()),
        }
    }

    /// The move, with the project's sessions and its source held.
    fn carry_out_move(self: &Arc<Self>, plan: &Plan) -> Result<ProjectMoved, MoveRefusal> {
        let (relocation, moved) = (&plan.relocation, &plan.moved);
        self.at_rest(moved.project)?;
        // Found by the folders' old places, and partly by settings in them.
        let files = self.files_along(plan)?;
        let brought = relocation.bring(plan.at_home)?;
        let (workers, left) = match self.take_along(plan, files) {
            Ok(done) => done,
            Err(refusal) => {
                return Err(match brought.back() {
                    Ok(()) => refusal,
                    Err(left) => MoveRefusal::NotUndone {
                        refusal: Box::new(refusal),
                        left,
                    },
                });
            }
        };
        crate::log!(
            "project {}: moved from {} to {}",
            moved.project,
            relocation.from().display(),
            relocation.to().display()
        );
        self.trust_answered(TrustRow::Source(moved.found), None);
        self.follow_moved_work(moved.project);
        let favorite = self.move_favorite(relocation.from(), relocation.to()).err();
        let _ = self.list_changed.send(());
        let notes = [
            left.map(|left| format!("an old conversation file is left: {left}. Run this again to clear it up")),
            favorite.map(|e: RouteError| format!("its favorite still names the old folder: {e}")),
        ];
        let notes: Vec<String> = notes.into_iter().flatten().collect();
        self.project_moved_to(moved.project, workers, (!notes.is_empty()).then(|| notes.join("; ")))
    }

    fn project_moved_to(
        &self,
        project: ProjectId,
        workers: usize,
        note: Option<String>,
    ) -> Result<ProjectMoved, MoveRefusal> {
        let found = lock(&self.state).project(project)?;
        Ok(ProjectMoved {
            project: found.ok_or_else(|| MoveRefusal::Failed {
                message: format!("project {project} vanished"),
            })?,
            workers,
            note,
        })
    }

    /// Everything that goes with the folders, which are at their new places, and the commit: how many workers, and what of
    /// the old conversation files couldn't be removed after it. A refusal undoes all of it but the folders.
    fn take_along(&self, plan: &Plan, files: Vec<PathBuf>) -> Result<(usize, Option<String>), MoveRefusal> {
        let (relocation, moved) = (&plan.relocation, &plan.moved);
        let place = CheckoutPlace::kept_source(relocation.to())?;
        if self.was_at(relocation.from(), &place)?.as_ref() != Some(moved) {
            return Err(PlaceRefusal::Replaced {
                path: relocation.to().into(),
            }
            .into());
        }
        let clones = lock(&self.state).kept_clones(moved.project)?;
        let mut workers = Vec::new();
        for clone in &clones {
            match relocation.worker(clone)? {
                WorkerNow::Along { path } => workers.push(path),
                // Removed by hand: the next launch there, or start, archives its sessions.
                WorkerNow::Gone => {}
            }
        }
        workers.extend(relocation.unrecorded(&workers));
        let conversations = Conversations::of(files, relocation);
        let written = conversations
            .write()
            .map_err(|e| MoveRefusal::Conversations { message: e.to_string() })?;
        let mut taken = Vec::new();
        let done = (|| {
            for path in &workers {
                taken.push(path);
                relocation.take_over(path).map_err(|message| MoveRefusal::TakeOver {
                    path: path.clone(),
                    message,
                })?;
            }
            place.confirm()?;
            self.commit_move(plan, &place, &conversations.paths())
        })();
        match done {
            Ok(()) => Ok((workers.len(), written.finish().err())),
            Err(refusal) => {
                written.undo();
                for path in taken {
                    if let Err(e) = relocation.give_back(path) {
                        crate::log!("{}: can't undo its move: {e}", path.display());
                    }
                }
                Err(refusal)
            }
        }
    }

    /// The pi files that go along: those of the project's sessions and chats, and the ones nobody has that ran in its folders.
    /// Not the latter when another project was at its old place too: nobody can tell whose they are.
    fn files_along(&self, plan: &Plan) -> Result<Vec<PathBuf>, MoveRefusal> {
        let from = plan.relocation.from();
        let taken = !plan.at_home
            && from.symlink_metadata().is_ok()
            && !CheckoutPlace::at(from).is_ok_and(|place| place.source() == plan.relocation.to());
        let (mut files, shared) = {
            let state = lock(&self.state);
            (
                state.project_conversations(plan.moved.project)?,
                state.path_shared(from)?,
            )
        };
        if !taken && !shared {
            files.extend(self.unrecorded_files(from)?);
        }
        Ok(files)
    }

    /// pi's files of the checkouts at `source`, there or not any more, that no session or chat has.
    fn unrecorded_files(&self, source: &Path) -> Result<Vec<PathBuf>, MoveRefusal> {
        let trusted = CheckoutPlace::kept_source(source)
            .ok()
            .and_then(|place| self.place_trust(&place).ok())
            .is_some_and(|trust| trust.pi_trusts());
        let home = self.config().paths.home.clone();
        let found = crate::pi::sessions::checkout_files(source, &self.base_env, &home, trusted);
        let recorded = lock(&self.state).conversation_files()?;
        let files = found.into_iter().map(|(file, _)| file);
        Ok(files.filter(|file| !recorded.contains(file)).collect())
    }

    /// The project is at its new place, and the move was cut off before the old conversation files were gone.
    fn clear_up_move(&self, relocation: &Relocation, project: ProjectId) -> Result<ProjectMoved, MoveRefusal> {
        let recorded = lock(&self.state).project_conversations(project)?;
        let mut conversations = Conversations::of(recorded, relocation);
        conversations.extend(Conversations::of(self.unrecorded_files(relocation.from())?, relocation).left_over());
        if conversations.len() == 0 {
            return Err(MoveRefusal::AlreadyThere {
                from: relocation.from().into(),
                to: relocation.to().into(),
            });
        }
        let failed = |message: String| MoveRefusal::Conversations { message };
        let written = conversations.write().map_err(|e| failed(e.to_string()))?;
        written.finish().map_err(failed)?;
        self.project_moved_to(project, 0, None)
    }

    /// The one step that moves it, and what's kept in memory with it: the locks in the order of `clone_members`. Something
    /// that joined the project since it was looked at, through a link left at its old place, refuses it.
    fn commit_move(
        &self,
        plan: &Plan,
        place: &CheckoutPlace,
        conversations: &[(PathBuf, PathBuf)],
    ) -> Result<(), MoveRefusal> {
        let (moved, relocation) = (&plan.moved, &plan.relocation);
        let _deletions = lock(&self.deletions);
        self.records.rewrite(|records| {
            let state = lock(&self.state);
            let keys = state.sessions_in_project(moved.project)?;
            let starts = |key: &SessionKey| records.get(key).is_some_and(runs);
            let running: Vec<SessionKey> = keys.iter().copied().filter(starts).collect();
            if !running.is_empty() {
                return Err(MoveRefusal::Running { running });
            }
            if state.project_deletes_workers(moved.project)? {
                return Err(MoveRefusal::Deleting);
            }
            let there = place.repository();
            if let Some(in_use) = state.place_in_use(moved, relocation, there)? {
                let to = relocation.to().to_path_buf();
                return Err(MoveRefusal::InUse { to, in_use });
            }
            state.move_project(moved, relocation, there, conversations)?;
            for record in state.sessions()? {
                if keys.contains(&record.key) {
                    records.insert(record.key, record);
                }
            }
            Ok(())
        })
    }
}
