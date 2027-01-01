//! Projects and their folders (`projects`, `project_folders`), with the machine and the scope they're in (`machines`,
//! `scopes`: one of each, made with the database). The only place that turns a path into a number: a project is the one
//! whose source is at that path, made here the first time it's seen.
//!
//! A worker's clone has a row from its creation on, with the item it's for and its base branch, which are read from here
//! (`project::worker` takes the rows), never from its Git config. The row outlives the clone, so a session that ran there
//! still names it. A clone Piton has no record of gets a row without a base when something has to name it: it's still
//! unrecorded to everyone who asks for its item or base.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use super::{StateError, db::State, sqlite};
use crate::{
    project::{
        Relation, WorkerInfo,
        identity::{FolderId, ProjectId, ProjectRef},
        place::{CheckoutPlace, Mark},
    },
    relations::{TrackerItemId, WorkerRow},
    session::{Placement, Record, WorkerPlacement},
};

/// The host's machine and the default scope, unless they're there. Part of what makes a database this host's.
pub(super) fn ensure_places(conn: &Connection, now: u64) -> rusqlite::Result<()> {
    let system = match cfg!(target_os = "macos") {
        true => "macos",
        false => "linux",
    };
    conn.execute(
        "INSERT INTO machines (role, name, system, added_at) SELECT 'host', 'host', ?1, ?2 \
         WHERE NOT EXISTS (SELECT 1 FROM machines WHERE role = 'host')",
        params![system, now as i64],
    )?;
    conn.execute("INSERT OR IGNORE INTO scopes (key) VALUES ('default')", [])?;
    Ok(())
}

/// The host's machine and the default scope, in a statement.
pub(super) const HOST: &str = "(SELECT id FROM machines WHERE role = 'host')";
const DEFAULT_SCOPE: &str = "(SELECT id FROM scopes WHERE key = 'default')";

fn project_ref(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectRef> {
    Ok(ProjectRef {
        id: ProjectId(row.get::<_, i64>(0)? as u64),
        name: row.get(1)?,
        path: PathBuf::from(row.get::<_, String>(2)?),
    })
}

fn now() -> i64 {
    crate::session::now_ms() as i64
}

/// What holds a path now.
enum Occupant {
    Source,
    Clone {
        folder: FolderId,
        project: ProjectId,
        /// Whether Piton has a record of making it.
        recorded: bool,
    },
    Assistant {
        folder: FolderId,
    },
}

/// Where a folder is, as its row says: nobody looked whether it's still there (`daemon/places.rs` does).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderCheckout {
    /// Its project's source checkout: the folder itself, unless it's a clone.
    pub source: PathBuf,
    pub checkout: PathBuf,
}

/// What a session's folder is to it.
pub(super) enum SessionFolder {
    /// Its project's source, or the Assistant's folder.
    Source,
    /// A worker's clone, there or not any more.
    Clone { name: String },
    /// A worker's clone that isn't made yet.
    Planned,
}

impl SessionFolder {
    /// From a row's kind, state, and name. None for a kind or state this version doesn't know, or that don't go together.
    pub(super) fn read(kind: &str, state: &str, name: &str) -> Option<SessionFolder> {
        match (kind, state) {
            ("source" | "assistant", "present" | "deleting" | "deleted") => Some(SessionFolder::Source),
            ("clone", "present" | "deleting" | "deleted") => Some(SessionFolder::Clone { name: name.into() }),
            ("clone", "planned") => Some(SessionFolder::Planned),
            _ => None,
        }
    }
}

impl State {
    pub(super) fn sql<T>(&self, result: rusqlite::Result<T>) -> Result<T, StateError> {
        result.map_err(|source| sqlite(self.path(), source))
    }

    /// The project whose source checkout is or was at `source` (canonical), made now when none was ever there. None for the
    /// Assistant's folder, which is no project's. For a path the caller only keeps (a draft's, a session's): a worker's
    /// clone there now neither answers for its own project nor loses its place. [`State::project_here`] is for a source
    /// that was just found there.
    pub fn project_at(&self, source: &Path) -> Result<Option<ProjectRef>, StateError> {
        match self.source_at(source)? {
            Some((_, project)) => self.project(project),
            None => match self.occupant(source)? {
                Some(Occupant::Assistant { .. }) => Ok(None),
                Some(Occupant::Source | Occupant::Clone { .. }) | None => {
                    let (_, project) = self.add_project(source)?;
                    self.project(project)
                }
            },
        }
    }

    /// The project whose source checkout the caller just found at `source` (canonical): it's there, whatever had its place
    /// before. None for the Assistant's folder.
    pub fn project_here(&self, source: &Path) -> Result<Option<ProjectRef>, StateError> {
        let Some(project) = self.project_at(source)? else {
            return Ok(None);
        };
        match self.occupant(source)? {
            Some(Occupant::Source) => {}
            Some(Occupant::Clone { .. } | Occupant::Assistant { .. }) | None => self.together(|conn| {
                vacate(conn, source, now())?;
                conn.execute(
                    "UPDATE project_folders SET state = 'present', deleted_at = NULL \
                     WHERE project = ?1 AND kind = 'source' AND path = ?2",
                    params![project.id.0 as i64, source.to_string_lossy()],
                )
                .map(drop)
            })?,
        }
        Ok(Some(project))
    }

    /// A project with its source's path. None for a number no project has.
    pub fn project(&self, id: ProjectId) -> Result<Option<ProjectRef>, StateError> {
        let found = self.conn().query_row(
            "SELECT p.id, p.name, f.path FROM projects p JOIN project_folders f ON f.project = p.id \
             WHERE p.id = ?1 AND f.kind = 'source' ORDER BY f.state = 'present' DESC, f.id DESC LIMIT 1",
            params![id.0 as i64],
            project_ref,
        );
        self.sql(found.optional())
    }

    /// Keeps what tells the source at `path` from other repositories (`CheckoutPlace::mark`), as it is now.
    pub fn mark_source(&self, path: &Path, mark: &Mark) -> Result<(), StateError> {
        let Some((folder, _)) = self.source_at(path)? else {
            return Ok(());
        };
        let kept = self.conn().execute(
            "UPDATE project_folders SET mark = ?2 WHERE id = ?1 AND mark IS NOT ?2",
            params![folder.0 as i64, mark.0],
        );
        self.sql(kept).map(drop)
    }

    /// What told the source that is or was at `path` from other repositories when it was last used.
    pub fn source_mark(&self, path: &Path) -> Result<Option<Mark>, StateError> {
        let Some((folder, _)) = self.source_at(path)? else {
            return Ok(None);
        };
        let mark = self.conn().query_row(
            "SELECT mark FROM project_folders WHERE id = ?1",
            params![folder.0 as i64],
            |row| row.get::<_, Option<String>>(0),
        );
        self.sql(mark).map(|mark| mark.map(Mark))
    }

    /// Whether a project's source is or was at `path`: Piton made that path canonical and kept it.
    pub fn source_known(&self, path: &Path) -> Result<bool, StateError> {
        self.source_at(path).map(|found| found.is_some())
    }

    /// The source at `path`, also one whose place something else took, and its project.
    pub(super) fn source_at(&self, path: &Path) -> Result<Option<(FolderId, ProjectId)>, StateError> {
        let found = self.conn().query_row(
            &format!(
                "SELECT id, project FROM project_folders WHERE machine = {HOST} AND path = ?1 AND kind = 'source' \
                 ORDER BY state = 'present' DESC, id DESC LIMIT 1"
            ),
            params![path.to_string_lossy()],
            |row| {
                Ok((
                    FolderId(row.get::<_, i64>(0)? as u64),
                    ProjectId(row.get::<_, i64>(1)? as u64),
                ))
            },
        );
        self.sql(found.optional())
    }

    /// What's at `path` as far as the rows know.
    fn occupant(&self, path: &Path) -> Result<Option<Occupant>, StateError> {
        let found = self.conn().query_row(
            &format!(
                "SELECT id, kind, ifnull(project, 0), base IS NOT NULL FROM project_folders \
                 WHERE machine = {HOST} AND path = ?1 AND state IN ('present', 'deleting')"
            ),
            params![path.to_string_lossy()],
            |row| {
                Ok((
                    FolderId(row.get::<_, i64>(0)? as u64),
                    row.get::<_, String>(1)?,
                    ProjectId(row.get::<_, i64>(2)? as u64),
                    row.get::<_, bool>(3)?,
                ))
            },
        );
        let Some((folder, kind, project, recorded)) = self.sql(found.optional())? else {
            return Ok(None);
        };
        match kind.as_str() {
            "source" => Ok(Some(Occupant::Source)),
            "clone" => Ok(Some(Occupant::Clone {
                folder,
                project,
                recorded,
            })),
            "assistant" => Ok(Some(Occupant::Assistant { folder })),
            other => Err(self.corrupt(format!("folder kind {other:?}"))),
        }
    }

    pub(super) fn corrupt(&self, reason: String) -> StateError {
        StateError::Encoding {
            path: self.path().to_path_buf(),
            reason,
        }
    }

    /// A new project with its source at `source`, named for its folder. Where something else is now, the source is one
    /// that was there.
    fn add_project(&self, source: &Path) -> Result<(FolderId, ProjectId), StateError> {
        let name = source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| source.display().to_string());
        let (state, deleted_at) = match self.occupant(source)? {
            None => ("present", None),
            Some(Occupant::Source | Occupant::Clone { .. } | Occupant::Assistant { .. }) => ("deleted", Some(now())),
        };
        self.together(|conn| {
            conn.execute(
                &format!("INSERT INTO projects (scope, name) VALUES ({DEFAULT_SCOPE}, ?1)"),
                params![name],
            )?;
            let project = conn.last_insert_rowid();
            conn.execute(
                &format!(
                    "INSERT INTO project_folders (project, machine, kind, name, path, state, created_at, deleted_at) \
                     VALUES (?1, {HOST}, 'source', ?2, ?3, ?4, ?5, ?6)"
                ),
                params![project, name, source.to_string_lossy(), state, now(), deleted_at],
            )?;
            Ok((FolderId(conn.last_insert_rowid() as u64), ProjectId(project as u64)))
        })
    }

    /// Runs `work` whole or not at all, also inside a transaction someone else began.
    fn together<T>(&self, work: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T, StateError> {
        self.whole(|| self.sql(work(self.conn())))
    }

    /// [`State::together`] for work made of the state's own operations.
    pub(super) fn whole<T>(&self, work: impl FnOnce() -> Result<T, StateError>) -> Result<T, StateError> {
        let conn = self.conn();
        self.sql(conn.execute_batch("SAVEPOINT whole"))?;
        let done = work().and_then(|value| self.sql(conn.execute_batch("RELEASE whole")).map(|()| value));
        if done.is_err() {
            self.sql(conn.execute_batch("ROLLBACK TO whole; RELEASE whole"))?;
        }
        done
    }

    /// Makes `path` the Assistant's folder, unless it is one.
    pub fn use_assistant_folder(&self, path: &Path) -> Result<(), StateError> {
        match self.occupant(path)? {
            Some(Occupant::Assistant { .. } | Occupant::Source | Occupant::Clone { .. }) => return Ok(()),
            None => {}
        }
        let added = self.conn().execute(
            &format!(
                "INSERT INTO project_folders (machine, kind, name, path, state, created_at) \
                 VALUES ({HOST}, 'assistant', 'Assistant', ?1, 'present', ?2)"
            ),
            params![path.to_string_lossy(), now()],
        );
        self.sql(added).map(drop)
    }

    /// Records that the user started a session in the source just found at `source`.
    pub fn use_project(&self, source: &Path, at: u64) -> Result<(), StateError> {
        let Some(project) = self.project_here(source)? else {
            return Ok(());
        };
        let used = self.conn().execute(
            "UPDATE projects SET last_used_at = ?2 WHERE id = ?1",
            params![project.id.0 as i64, at as i64],
        );
        self.sql(used).map(drop)
    }

    /// Whether the user ever started a session in `source`. One that's only known (a favorite's, a chat's) isn't used.
    pub fn project_used(&self, source: &Path) -> Result<bool, StateError> {
        let used = self.conn().query_row(
            &format!(
                "SELECT 1 FROM projects p JOIN project_folders f ON f.project = p.id \
                 WHERE f.kind = 'source' AND f.machine = {HOST} AND f.path = ?1 AND p.last_used_at IS NOT NULL"
            ),
            params![source.to_string_lossy()],
            |_| Ok(()),
        );
        self.sql(used.optional()).map(|found| found.is_some())
    }

    /// The `limit` most recently used projects, newest first.
    pub fn recent_projects(&self, limit: usize) -> Result<Vec<ProjectRef>, StateError> {
        let rows = self
            .conn()
            .prepare(
                "SELECT p.id, p.name, f.path FROM projects p JOIN project_folders f ON f.project = p.id \
                 WHERE f.kind = 'source' AND f.state = 'present' AND p.last_used_at IS NOT NULL \
                 ORDER BY p.last_used_at DESC, f.path LIMIT ?1",
            )
            .and_then(|mut statement| {
                statement
                    .query_map(params![limit as i64], project_ref)?
                    .collect::<rusqlite::Result<Vec<_>>>()
            });
        self.sql(rows)
    }

    /// A clone is about to be made at `path`, where nothing is: what was there was removed without Piton, and its row
    /// says so from now on. So whoever names the clone while it's being made gives it the number it keeps.
    pub fn making_clone(&self, path: &Path, at: u64) -> Result<(), StateError> {
        self.sql(vacate(self.conn(), path, at as i64)).map(drop)
    }

    /// Records a clone the daemon made: what it's for and its base. It keeps the number it got while it was being made.
    pub fn worker_made(&self, worker: &WorkerInfo, at: u64) -> Result<FolderId, StateError> {
        let (item, base) = (worker.item_id.as_deref(), worker.base.branch());
        let project = self.clones_project(&worker.source)?;
        match self.occupant(&worker.path)? {
            Some(Occupant::Clone {
                folder,
                project: its,
                recorded: false,
            }) if its == project => {
                let recorded = self.conn().execute(
                    "UPDATE project_folders SET item = ?2, base = ?3 WHERE id = ?1",
                    params![folder.0 as i64, item, base],
                );
                self.sql(recorded).map(|_| folder)
            }
            Some(Occupant::Clone { .. } | Occupant::Source | Occupant::Assistant { .. }) | None => {
                self.add_clone(project, &worker.path, item, Some(base), at)
            }
        }
    }

    /// The project `source`'s clones are of.
    fn clones_project(&self, source: &Path) -> Result<ProjectId, StateError> {
        let project = self.project_at(source)?;
        project.map(|project| project.id).ok_or_else(|| {
            self.corrupt(format!(
                "{} is the Assistant's folder, which has no workers",
                source.display()
            ))
        })
    }

    fn add_clone(
        &self,
        project: ProjectId,
        path: &Path,
        item: Option<&str>,
        base: Option<&str>,
        at: u64,
    ) -> Result<FolderId, StateError> {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        self.together(|conn| {
            vacate(conn, path, at as i64)?;
            conn.execute(
                &format!(
                    "INSERT INTO project_folders (project, machine, kind, name, path, base, item, state, created_at) \
                     VALUES (?1, {HOST}, 'clone', ?2, ?3, ?4, ?5, 'present', ?6)"
                ),
                params![
                    project.0 as i64,
                    name.unwrap_or_default(),
                    path.to_string_lossy(),
                    base,
                    item,
                    at as i64
                ],
            )?;
            Ok(FolderId(conn.last_insert_rowid() as u64))
        })
    }

    /// The number of `source`'s clone at `path`, which the caller found to be one. One Piton has no record of gets a row
    /// that says only that.
    pub fn clone_folder(&self, source: &Path, path: &Path) -> Result<FolderId, StateError> {
        let project = self.clones_project(source)?;
        match self.occupant(path)? {
            Some(Occupant::Clone {
                folder, project: its, ..
            }) if its == project => Ok(folder),
            Some(Occupant::Clone { .. } | Occupant::Source | Occupant::Assistant { .. }) | None => {
                self.add_clone(project, path, None, None, now() as u64)
            }
        }
    }

    /// The number of the checkout the caller just looked at.
    pub fn checkout_folder(&self, place: &CheckoutPlace) -> Result<FolderId, StateError> {
        match place.relation() {
            Relation::Worker { source, .. } => self.clone_folder(source, place.checkout()),
            Relation::Source => match self.occupant(place.checkout())? {
                Some(Occupant::Assistant { folder }) => Ok(folder),
                Some(Occupant::Source | Occupant::Clone { .. }) | None => {
                    self.project_here(place.checkout())?;
                    let found = self.source_at(place.checkout())?;
                    found
                        .map(|(folder, _)| folder)
                        .ok_or_else(|| self.corrupt(format!("{} has no folder", place.checkout().display())))
                }
            },
        }
    }

    /// Whether `folder` is still a checkout: not deleted, nor in deletion.
    pub fn folder_present(&self, folder: FolderId) -> Result<bool, StateError> {
        let present = self.conn().query_row(
            "SELECT state = 'present' FROM project_folders WHERE id = ?1",
            [folder.0 as i64],
            |row| row.get(0),
        );
        Ok(self.sql(present.optional())?.unwrap_or(false))
    }

    /// Where `folder` is, or was before it was deleted.
    pub fn folder_checkout(&self, folder: FolderId) -> Result<FolderCheckout, StateError> {
        let (kind, project, path) = self.sql(self.conn().query_row(
            "SELECT kind, project, path FROM project_folders WHERE id = ?1",
            params![folder.0 as i64],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        ))?;
        let nowhere = || self.corrupt(format!("folder {} is nowhere", folder.0));
        let checkout = PathBuf::from(path.ok_or_else(nowhere)?);
        let source = match (kind.as_str(), project) {
            ("clone", Some(project)) => self.project(ProjectId(project as u64))?.ok_or_else(nowhere)?.path,
            ("source" | "assistant", _) => checkout.clone(),
            (other, _) => return Err(self.corrupt(format!("folder kind {other:?}"))),
        };
        Ok(FolderCheckout { source, checkout })
    }

    /// The number of the clone a session of `source` keeps as its place, which nobody looked for now: where something else
    /// is, it's one that was there, and what is there keeps its place.
    fn kept_clone(&self, source: &Path, path: &Path) -> Result<FolderId, StateError> {
        let project = self.clones_project(source)?;
        match self.occupant(path)? {
            Some(Occupant::Clone {
                folder, project: its, ..
            }) if its == project => Ok(folder),
            None => self.clone_folder(source, path),
            Some(Occupant::Clone { .. } | Occupant::Source | Occupant::Assistant { .. }) => {
                self.gone_clone(project, path)
            }
        }
    }

    /// A row for a clone of `project` that was at `path` and that no row names.
    fn gone_clone(&self, project: ProjectId, path: &Path) -> Result<FolderId, StateError> {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let added = self.conn().execute(
            &format!(
                "INSERT INTO project_folders (project, machine, kind, name, path, state, created_at, deleted_at) \
                 VALUES (?1, {HOST}, 'clone', ?2, ?3, 'deleted', ?4, ?4)"
            ),
            params![
                project.0 as i64,
                name.unwrap_or_default(),
                path.to_string_lossy(),
                now()
            ],
        );
        self.sql(added)?;
        Ok(FolderId(self.conn().last_insert_rowid() as u64))
    }

    /// The folder of a session that waits for a new worker of `source`: planned until the session has its clone, whose own
    /// row it takes then.
    fn plan_clone(&self, source: &Path) -> Result<FolderId, StateError> {
        let project = self.clones_project(source)?;
        let added = self.conn().execute(
            &format!(
                "INSERT INTO project_folders (project, machine, kind, name, state, created_at) \
                 VALUES (?1, {HOST}, 'clone', 'new worker', 'planned', ?2)"
            ),
            params![project.0 as i64, now()],
        );
        self.sql(added)?;
        Ok(FolderId(self.conn().last_insert_rowid() as u64))
    }

    /// What `folder` is to the session that's in it.
    fn session_folder_at(&self, folder: FolderId) -> Result<SessionFolder, StateError> {
        let row = self.conn().query_row(
            "SELECT kind, state, name FROM project_folders WHERE id = ?1",
            params![folder.0 as i64],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        );
        let (kind, state, name) = self.sql(row)?;
        SessionFolder::read(&kind, &state, &name)
            .ok_or_else(|| self.corrupt(format!("a session in a {state} {kind} folder")))
    }

    /// Removes `folder` when it's only planned: its session has its clone, or is gone.
    pub(super) fn drop_planned(&self, folder: FolderId) -> Result<(), StateError> {
        let dropped = self.conn().execute(
            "DELETE FROM project_folders WHERE id = ?1 AND state = 'planned'",
            params![folder.0 as i64],
        );
        self.sql(dropped).map(drop)
    }

    /// Makes the worker at `path` the one for `item`, whatever it was for. Whether Piton has a record of it. One that's being
    /// deleted stays what it was: its parent's chat goes by that.
    pub fn set_worker_item(&self, path: &Path, item: &TrackerItemId) -> Result<bool, StateError> {
        let set = self.conn().execute(
            &format!(
                "UPDATE project_folders SET item = ?2 WHERE machine = {HOST} AND path = ?1 AND kind = 'clone' \
                 AND state = 'present' AND base IS NOT NULL"
            ),
            params![path.to_string_lossy(), item.to_string()],
        );
        self.sql(set).map(|n| n > 0)
    }

    /// The worker at `path` was deleted: its row stays, as a deleted one's. Whether there was one.
    pub fn worker_deleted(&self, path: &Path, at: u64) -> Result<bool, StateError> {
        let deleted = self.conn().execute(
            &format!(
                "UPDATE project_folders SET state = 'deleted', deleted_at = ?2 \
                 WHERE machine = {HOST} AND path = ?1 AND kind = 'clone' AND state <> 'deleted'"
            ),
            params![path.to_string_lossy(), at as i64],
        );
        self.sql(deleted).map(|n| n > 0)
    }

    /// `source`'s workers that aren't deleted, by path.
    pub fn workers(&self, source: &Path) -> Result<Vec<WorkerRow>, StateError> {
        workers(self.conn(), self.path(), source)
    }

    /// The folder `record`'s session runs in or, archived, ran in: the `kept` one it was saved with, unless it only waited
    /// there for its worker, which it has now. One that waits for its worker gets a planned one.
    pub(super) fn folder_of(&self, record: &Record, kept: Option<FolderId>) -> Result<FolderId, StateError> {
        let clone_path = |name: &str| {
            crate::project::workers_dir(&record.project)
                .map(|dir| dir.join(name))
                .ok_or_else(|| self.corrupt(format!("{} can't have workers", record.project.display())))
        };
        match (&record.placement, kept) {
            (Placement::Source { .. }, Some(kept)) => Ok(kept),
            (Placement::Source { .. }, None) => match self.occupant(&record.project)? {
                Some(Occupant::Assistant { folder }) => Ok(folder),
                Some(Occupant::Source | Occupant::Clone { .. }) | None => match self.source_at(&record.project)? {
                    Some((folder, _)) => Ok(folder),
                    None => self.add_project(&record.project).map(|(folder, _)| folder),
                },
            },
            (Placement::Worker { worker }, kept) => match (worker, kept) {
                (WorkerPlacement::Pending { .. } | WorkerPlacement::Archived { .. }, Some(kept)) => Ok(kept),
                (WorkerPlacement::Pending { .. }, None) => self.plan_clone(&record.project),
                (WorkerPlacement::Archived { name, .. }, None) => {
                    self.gone_clone(self.clones_project(&record.project)?, &clone_path(name)?)
                }
                (WorkerPlacement::Active { name, .. }, Some(kept)) => match self.session_folder_at(kept)? {
                    SessionFolder::Clone { .. } => Ok(kept),
                    SessionFolder::Planned => self.kept_clone(&record.project, &clone_path(name)?),
                    SessionFolder::Source => Err(self.corrupt(format!(
                        "session {} is in a worker, but its folder is a source",
                        record.key
                    ))),
                },
                (WorkerPlacement::Active { name, .. }, None) => self.kept_clone(&record.project, &clone_path(name)?),
            },
        }
    }
}

/// Whatever the rows have at `path` isn't there any more.
fn vacate(conn: &Connection, path: &Path, at: i64) -> rusqlite::Result<usize> {
    conn.execute(
        &format!(
            "UPDATE project_folders SET state = 'deleted', deleted_at = ?2 \
             WHERE machine = {HOST} AND path = ?1 AND state <> 'deleted'"
        ),
        params![path.to_string_lossy(), at],
    )
}

/// `source`'s worker rows on `conn` (the database at `path`), by path.
pub(super) fn workers(conn: &Connection, path: &Path, source: &Path) -> Result<Vec<WorkerRow>, StateError> {
    conn.prepare(&format!(
        "SELECT c.path, c.item, c.base FROM project_folders c \
         JOIN project_folders s ON s.project = c.project AND s.kind = 'source' \
         WHERE c.kind = 'clone' AND c.state IN ('present', 'deleting') AND s.machine = {HOST} AND c.machine = {HOST} \
         AND s.path = ?1 ORDER BY c.path"
    ))
    .and_then(|mut statement| {
        statement
            .query_map(params![source.to_string_lossy()], |row| {
                Ok(WorkerRow {
                    path: PathBuf::from(row.get::<_, String>(0)?),
                    item: row.get(1)?,
                    base: row.get(2)?,
                })
            })?
            .collect()
    })
    .map_err(|e| sqlite(path, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Base, place::tests::Disk};

    fn open(dir: &tempfile::TempDir) -> State {
        State::open(&dir.path().join("piton.db")).unwrap()
    }

    fn worker(name: &str, item: Option<&str>) -> WorkerInfo {
        WorkerInfo {
            path: PathBuf::from(format!("/p/app.workers/{name}")),
            source: "/p/app".into(),
            label: name.into(),
            item_id: item.map(str::to_string),
            base: Base::Recorded { branch: "main".into() },
        }
    }

    fn row(name: &str, item: Option<&str>) -> WorkerRow {
        WorkerRow {
            path: PathBuf::from(format!("/p/app.workers/{name}")),
            item: item.map(str::to_string),
            base: Some("main".into()),
        }
    }

    fn count(state: &State, table: &str) -> i64 {
        state
            .conn()
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn a_database_has_one_machine_and_one_scope() {
        let dir = tempfile::tempdir().unwrap();
        drop(open(&dir));
        let state = open(&dir);
        assert_eq!((count(&state, "machines"), count(&state, "scopes")), (1, 1));
        assert_eq!(
            state.tables_with_state().unwrap(),
            [""; 0],
            "they're the host's identity"
        );
    }

    #[test]
    fn a_project_is_recognized_by_its_folder_and_keeps_its_number() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let app = state.project_at(Path::new("/p/app")).unwrap().unwrap();
        assert_eq!((app.name.as_str(), app.path.as_path()), ("app", Path::new("/p/app")));
        let other = state.project_at(Path::new("/q/app")).unwrap().unwrap();
        assert_ne!(
            app.id, other.id,
            "a folder of the same name elsewhere is another project"
        );
        let clone = state.worker_made(&worker("fix", None), 1).unwrap();
        drop(state);
        let state = open(&dir);
        assert_eq!(state.project_at(Path::new("/p/app")).unwrap(), Some(app.clone()));
        assert_eq!(state.project(ProjectId(99)).unwrap(), None);
        let session = "INSERT INTO sessions (project, folder, runtime, state, started_by, gates, reviewers, created_at, updated_at) \
                       VALUES (?1, ?2, 'host', 'stopped', 'user', '{}', '{}', 1, 1)";
        state
            .conn()
            .execute(session, [app.id.0 as i64, clone.0 as i64])
            .unwrap();
        // A path is a fact about a folder: it can change, and the folder, its project, and its sessions stay who they are.
        for (from, to) in [("/p/app", "/new/app"), ("/p/app.workers/fix", "/new/app.workers/fix")] {
            state
                .conn()
                .execute("UPDATE project_folders SET path = ?2 WHERE path = ?1", [from, to])
                .unwrap();
        }
        let moved = state.project_at(Path::new("/new/app")).unwrap().unwrap();
        assert_eq!(moved.id, app.id);
        let at = state
            .clone_folder(Path::new("/new/app"), Path::new("/new/app.workers/fix"))
            .unwrap();
        assert_eq!(at, clone);
        let ran = "SELECT f.id, f.path FROM sessions s JOIN project_folders f ON f.id = s.folder";
        let ran: (i64, String) = state.conn().query_row(ran, [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(ran, (clone.0 as i64, "/new/app.workers/fix".into()));
        assert_ne!(state.project_at(Path::new("/p/app")).unwrap().unwrap().id, app.id);
    }

    #[test]
    fn a_folder_keeps_its_kind_and_project() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        state.project_at(Path::new("/p/app")).unwrap();
        for change in ["kind = 'clone'", "machine = 9", "project = 9"] {
            let changed = state
                .conn()
                .execute(&format!("UPDATE project_folders SET {change}"), [])
                .unwrap_err();
            assert!(changed.to_string().contains("a folder keeps its kind"), "{changed}");
        }
    }

    /// A project that can't be made whole leaves nothing, inside another transaction too.
    #[test]
    fn a_project_is_made_with_its_folder_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        state
            .conn()
            .execute_batch(
                "CREATE TRIGGER full BEFORE INSERT ON project_folders BEGIN SELECT RAISE (ABORT, 'full'); END; BEGIN;",
            )
            .unwrap();
        assert!(state.project_at(Path::new("/p/app")).is_err());
        state.conn().execute_batch("COMMIT").unwrap();
        assert_eq!(count(&state, "projects"), 0);
    }

    #[test]
    fn only_used_projects_are_recent_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        state.project_at(Path::new("/known")).unwrap();
        assert!(!state.project_used(Path::new("/a")).unwrap());
        state.use_project(Path::new("/a"), 1).unwrap();
        state.use_project(Path::new("/b"), 2).unwrap();
        state.use_project(Path::new("/a"), 3).unwrap();
        assert!(state.project_used(Path::new("/a")).unwrap());
        assert!(!state.project_used(Path::new("/known")).unwrap());
        let recent: Vec<_> = state.recent_projects(10).unwrap().into_iter().map(|p| p.path).collect();
        assert_eq!(recent, [PathBuf::from("/a"), PathBuf::from("/b")]);
        assert_eq!(state.recent_projects(1).unwrap().len(), 1);
    }

    #[test]
    fn the_assistants_folder_is_no_project() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let folder = Path::new("/data/chat");
        state.use_assistant_folder(folder).unwrap();
        state.use_assistant_folder(folder).unwrap();
        assert_eq!(state.project_at(folder).unwrap(), None);
        state.use_project(folder, 1).unwrap();
        assert_eq!((count(&state, "projects"), count(&state, "project_folders")), (0, 1));
    }

    #[test]
    fn workers_are_made_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        state.worker_made(&worker("b", None), 7).unwrap();
        state.worker_made(&worker("a", Some("github:o/r#1")), 7).unwrap();
        assert_eq!(
            state.workers(Path::new("/p/app")).unwrap(),
            [row("a", Some("github:o/r#1")), row("b", None)]
        );
        assert_eq!(state.workers(Path::new("/p/other")).unwrap(), []);
        // A worker whose session became a parent's chat is the parent's, whatever it was for.
        let epic: TrackerItemId = "github:o/r#9".parse().unwrap();
        for name in ["a", "b"] {
            let path = PathBuf::from(format!("/p/app.workers/{name}"));
            assert!(state.set_worker_item(&path, &epic).unwrap());
        }
        assert!(!state.set_worker_item(Path::new("/p/app.workers/c"), &epic).unwrap());
        assert_eq!(
            state.workers(Path::new("/p/app")).unwrap(),
            [row("a", Some("github:o/r#9")), row("b", Some("github:o/r#9"))]
        );
        state.worker_made(&worker("b", None), 8).unwrap();
        assert!(state.worker_deleted(Path::new("/p/app.workers/a"), 9).unwrap());
        assert!(!state.worker_deleted(Path::new("/p/app.workers/a"), 9).unwrap());
        assert_eq!(state.workers(Path::new("/p/app")).unwrap(), [row("b", None)]);
        drop(state);
        assert_eq!(
            super::super::read_workers(&dir.path().join("piton.db"), Path::new("/p/app")).unwrap(),
            [row("b", None)],
            "read-only, as `piton worker info` reads them"
        );
        assert_eq!(
            super::super::read_workers(&dir.path().join("none.db"), Path::new("/p/app")).unwrap(),
            [],
            "no database: no rows"
        );
    }

    /// A deleted clone keeps what it was for, and one made later at its path is another.
    #[test]
    fn a_deleted_clones_row_stays() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let path = Path::new("/p/app.workers/fix");
        let first = state.worker_made(&worker("fix", Some("github:o/r#1")), 1).unwrap();
        state.worker_deleted(path, 2).unwrap();
        let second = state.worker_made(&worker("fix", Some("github:o/r#2")), 3).unwrap();
        // This one's folder vanished without Piton, and a third takes its place.
        let third = state.worker_made(&worker("fix", None), 4).unwrap();
        // Its number, item, base, state, and when it was deleted.
        type Clone = (i64, Option<String>, Option<String>, String, Option<i64>);
        let rows: Vec<Clone> = state
            .conn()
            .prepare("SELECT id, item, base, state, deleted_at FROM project_folders WHERE kind = 'clone' ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let main = || Some("main".to_string());
        assert_eq!(
            rows,
            [
                (
                    first.0 as i64,
                    Some("github:o/r#1".into()),
                    main(),
                    "deleted".into(),
                    Some(2)
                ),
                (
                    second.0 as i64,
                    Some("github:o/r#2".into()),
                    main(),
                    "deleted".into(),
                    Some(4)
                ),
                (third.0 as i64, None, main(), "present".into(), None),
            ]
        );
        assert_eq!(state.workers(Path::new("/p/app")).unwrap(), [row("fix", None)]);
        assert_eq!(state.clone_folder(Path::new("/p/app"), path).unwrap(), third);
    }

    /// Another checkout where a worker's clone was is a project of its own, and one's clone where another's project was is
    /// that one's: a path never answers with somebody else's number.
    #[test]
    fn what_was_at_a_path_never_answers_for_what_is() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let (app, path) = (Path::new("/p/app"), Path::new("/p/app.workers/fix"));
        let clone = state.worker_made(&worker("fix", Some("github:o/r#1")), 1).unwrap();
        let apps = state.project_at(app).unwrap().unwrap();
        // What's only kept of a repository that was there is another project's, and the clone keeps its place.
        let own = state.project_at(path).unwrap().unwrap();
        assert_ne!(own.id, apps.id);
        assert_eq!(state.workers(app).unwrap(), [row("fix", Some("github:o/r#1"))]);
        assert_eq!(state.clone_folder(app, path).unwrap(), clone);
        // The clone was removed by hand, and the repository is there now.
        assert_eq!(state.project_here(path).unwrap(), Some(own.clone()));
        assert_eq!((own.name.as_str(), own.path.as_path()), ("fix", path));
        assert_eq!(state.workers(app).unwrap(), []);
        assert_eq!(state.project_at(path).unwrap().unwrap().id, own.id);
        // It goes, and a worker is made there again. What the project left still finds it, and doesn't take the clone's
        // place back.
        state.making_clone(path, 2).unwrap();
        let again = state.worker_made(&worker("fix", None), 2).unwrap();
        assert_ne!(again, clone);
        assert_eq!(state.project_at(path).unwrap().unwrap().id, own.id);
        assert_eq!(state.workers(app).unwrap(), [row("fix", None)]);
        assert_eq!(state.recent_projects(9).unwrap(), []);
        // The user starts a session in the repository there once more: it's the project it was.
        state.use_project(path, 3).unwrap();
        assert_eq!(state.workers(app).unwrap(), []);
        assert_eq!(state.recent_projects(9).unwrap(), [own]);
        // A session's kept clone takes nobody's place.
        let kept = state.kept_clone(app, path).unwrap();
        assert!(![clone, again].contains(&kept));
        assert_eq!(state.recent_projects(9).unwrap().len(), 1, "the source is still there");
        // The same path under another source is another clone.
        let other = state.clone_folder(Path::new("/q/app"), path).unwrap();
        assert!(![clone, again].contains(&other));
    }

    /// A clone that something names while it's being made keeps that number once it's recorded.
    #[test]
    fn a_clone_has_one_number_from_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let (app, path) = (Path::new("/p/app"), Path::new("/p/app.workers/fix"));
        // An unrecorded one was there, and vanished.
        let vanished = state.clone_folder(app, path).unwrap();
        state.making_clone(path, 1).unwrap();
        let listed = state.clone_folder(app, path).unwrap();
        assert_ne!(listed, vanished);
        assert_eq!(
            state.worker_made(&worker("fix", Some("github:o/r#1")), 2).unwrap(),
            listed
        );
        assert_eq!(state.workers(app).unwrap(), [row("fix", Some("github:o/r#1"))]);
    }

    /// Each kind of checkout that was looked at has one number, which leads back to it.
    #[test]
    fn a_checkout_and_its_number_lead_to_each_other() {
        let disk = Disk::new();
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let app = disk.repository("app");
        let (fix, assistant) = (disk.worker(&app, "fix"), disk.repository("assistant"));
        state.use_assistant_folder(&assistant).unwrap();
        let made = state.clone_folder(&app, &fix).unwrap();
        for (checkout, source) in [(&app, &app), (&fix, &app), (&assistant, &assistant)] {
            let place = CheckoutPlace::at(checkout).unwrap();
            let folder = state.checkout_folder(&place).unwrap();
            assert_eq!(state.checkout_folder(&place).unwrap(), folder);
            let at = FolderCheckout {
                source: source.clone(),
                checkout: checkout.clone(),
            };
            assert_eq!(state.folder_checkout(folder).unwrap(), at);
        }
        let place = CheckoutPlace::at(&fix).unwrap();
        assert_eq!(state.checkout_folder(&place).unwrap(), made);
        assert_eq!((count(&state, "projects"), count(&state, "project_folders")), (1, 3));
        // A database that can't take the folder gives no number.
        let full = "CREATE TRIGGER full BEFORE INSERT ON project_folders BEGIN SELECT RAISE (ABORT, 'full'); END;";
        state.conn().execute_batch(full).unwrap();
        let other = CheckoutPlace::at(&disk.repository("other")).unwrap();
        assert!(state.checkout_folder(&other).is_err());
        assert!(state.folder_checkout(FolderId(99)).is_err());
    }

    #[test]
    fn a_clone_piton_has_no_record_of_gets_a_number_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let (source, path) = (Path::new("/p/app"), Path::new("/p/app.workers/mine"));
        let folder = state.clone_folder(source, path).unwrap();
        assert_eq!(state.clone_folder(source, path).unwrap(), folder);
        let unrecorded = WorkerRow {
            path: path.into(),
            item: None,
            base: None,
        };
        assert_eq!(state.workers(source).unwrap(), std::slice::from_ref(&unrecorded));
        // It isn't made anyone's, as before it had a row.
        let epic: TrackerItemId = "github:o/r#9".parse().unwrap();
        assert!(!state.set_worker_item(path, &epic).unwrap());
        assert_eq!(state.workers(source).unwrap(), [unrecorded]);
        assert!(state.worker_deleted(path, 1).unwrap());
    }
}
