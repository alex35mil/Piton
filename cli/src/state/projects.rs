//! Projects and their folders (`projects`, `project_folders`), with the machine and the scope they're in (`machines`,
//! `scopes`: one of each, made with the database). The only place that turns a path into a number: a project is the one
//! whose source is at that path, made here the first time it's seen.
//!
//! A path can have had several repositories. Each has a source row of its own, at most one of them present, and a repository
//! found at the path is told by it ([`matching`]). One that isn't known there yet is another project's, unless it may be
//! the same project's: its clone, or one that can't be compared ([`State::record_source`]).
//!
//! A worker's clone has a row from its creation on, with the item it's for and its base branch, which are read from here
//! (`project::worker` takes the rows), never from its Git config. The row outlives the clone, so a session that ran there
//! still names it. A clone Piton has no record of gets a row without a base when something has to name it: it's still
//! unrecorded to everyone who asks for its item or base.

use std::{
    collections::{BTreeMap, btree_map::Entry},
    path::{Path, PathBuf},
};

use rusqlite::{Connection, OptionalExtension, params};

use super::{StateError, db::State, sqlite};
use crate::{
    project::{
        Relation, WorkerInfo,
        identity::{FolderId, ProjectId, ProjectRef},
        place::CheckoutPlace,
        repository::{FirstCommits, Mark, Repository, RepositoryId},
    },
    relations::{TrackerItemId, WorkerRow},
    session::{Placement, Record, SessionKey, WorkerPlacement},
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

/// The row of a repository that was found at its path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoundSource {
    pub folder: FolderId,
    /// None for the Assistant's folder.
    pub project: Option<ProjectId>,
}

/// A repository that is or was at a path.
pub(super) struct SourceRow {
    pub(super) found: FoundSource,
    present: bool,
    /// None: only the path is known, nobody looked yet.
    repository: Option<RepositoryId>,
    mark: Option<Mark>,
    first_commits: Option<FirstCommits>,
}

impl SourceRow {
    /// Whether it's `repository`'s: the same folders, and a log that goes on from the kept mark.
    pub(super) fn is(&self, repository: &Repository) -> bool {
        self.repository.as_ref() == Some(&repository.id()) && self.mark.as_ref().is_none_or(|mark| repository.has(mark))
    }

    /// Whether `repository`'s log has the kept mark, whatever its folders are.
    pub(super) fn has_log_of(&self, repository: &Repository) -> bool {
        self.mark.as_ref().is_some_and(|mark| repository.has(mark))
    }
}

/// Those at `path`, what's there now first, then the latest.
pub(super) fn source_rows(conn: &Connection, path: &Path) -> rusqlite::Result<Vec<SourceRow>> {
    conn.prepare(&format!(
        "SELECT id, project, state = 'present', repository, mark, first_commits FROM project_folders \
         WHERE machine = {HOST} AND path = ?1 AND kind IN ('source', 'assistant') AND state <> 'unplaced' \
         ORDER BY state = 'present' DESC, id DESC"
    ))?
    .query_map(params![path.to_string_lossy()], |row| {
        Ok(SourceRow {
            found: FoundSource {
                folder: FolderId(row.get::<_, i64>(0)? as u64),
                project: row.get::<_, Option<i64>>(1)?.map(|id| ProjectId(id as u64)),
            },
            present: row.get(2)?,
            repository: row.get::<_, Option<String>>(3)?.map(RepositoryId),
            mark: row.get::<_, Option<String>>(4)?.map(Mark),
            first_commits: row
                .get::<_, Option<String>>(5)?
                .and_then(|text| FirstCommits::parse(&text)),
        })
    })?
    .collect()
}

/// The one `repository` is: the same folders, and a log that goes on from the kept mark. Without that entry, something
/// else was copied into them, or nobody can tell any more.
pub(super) fn matching<'a>(rows: &'a [SourceRow], repository: &Repository) -> Option<&'a SourceRow> {
    rows.iter().find(|row| row.is(repository))
}

/// A clone's row: whose it is, and which one, if Piton made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MadeClone {
    pub project: ProjectId,
    pub repository: Option<RepositoryId>,
    /// It's in deletion: it may be moved aside already, which couldn't be saved yet, and another one put in its place.
    pub deleting: bool,
}

impl MadeClone {
    /// Whether the clone whose repository is `there`, beside `project`'s source, may be this one: it's that very one, or
    /// this one says nothing about it. Piton has then no record of making it.
    pub fn allows(&self, there: &RepositoryId, project: Option<ProjectId>) -> bool {
        match &self.repository {
            None => true,
            Some(repository) if repository == there => Some(self.project) == project,
            Some(_) => self.deleting,
        }
    }
}

/// The clone that's at `path` as far as the rows know.
pub(super) fn clone_made(conn: &Connection, path: &Path) -> rusqlite::Result<Option<MadeClone>> {
    conn.query_row(
        &format!(
            "SELECT project, repository, state = 'deleting' FROM project_folders WHERE machine = {HOST} AND path = ?1 AND kind = 'clone' \
             AND state IN ('present', 'deleting')"
        ),
        params![path.to_string_lossy()],
        |row| {
            Ok(MadeClone {
                project: ProjectId(row.get::<_, i64>(0)? as u64),
                repository: row.get::<_, Option<String>>(1)?.map(RepositoryId),
                deleting: row.get(2)?,
            })
        },
    )
    .optional()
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
    /// clone there now neither answers for its own project nor loses its place. [`State::source_found`] is for a source
    /// that was just looked at.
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

    /// The row of `repository`, just looked at: what has its path from now on, whatever had it before. Reads its first
    /// commits when it's new there; the daemon does that without holding the database (`Daemon::project_of`).
    pub fn source_found(&self, repository: &Repository) -> Result<FoundSource, StateError> {
        match self.known_source(repository)? {
            Some(known) => Ok(known.found),
            None => self.record_source(repository, repository.first_commits().as_ref()),
        }
    }

    /// [`State::source_found`], for one that's known. Only then is its mark brought up to date: it's the evidence the next
    /// look goes by.
    pub fn known_source(&self, repository: &Repository) -> Result<Option<KnownSource>, StateError> {
        let rows = self.sql(source_rows(self.conn(), repository.path()))?;
        let Some(row) = matching(&rows, repository) else {
            return Ok(None);
        };
        let mark = repository.mark();
        let moved_on = mark.is_some() && mark != row.mark;
        if !row.present {
            self.place(repository.path(), row.found)?;
        }
        if moved_on {
            let kept = self.conn().execute(
                "UPDATE project_folders SET mark = ?2 WHERE id = ?1",
                params![row.found.folder.0 as i64, mark.map(|mark| mark.0)],
            );
            self.sql(kept)?;
        }
        Ok(Some(KnownSource {
            found: row.found,
            read_commits: moved_on || row.first_commits.is_none(),
        }))
    }

    /// A row for `repository`, which [`State::known_source`] doesn't know at its path: another one of the project that was
    /// there when it may be, else a new project's. That decides whose sessions run in it, never what's trusted.
    pub fn record_source(
        &self,
        repository: &Repository,
        first_commits: Option<&FirstCommits>,
    ) -> Result<FoundSource, StateError> {
        let path = repository.path();
        let rows = self.sql(source_rows(self.conn(), path))?;
        let (id, mark) = (repository.id().0, repository.mark().map(|mark| mark.0));
        let commits = first_commits.map(FirstCommits::text);
        let keep = |conn: &Connection, folder: FolderId| {
            conn.execute(
                "UPDATE project_folders SET repository = ?1, mark = ?2, first_commits = ?3 WHERE id = ?4",
                params![id, mark, commits, folder.0 as i64],
            )
            .map(drop)
        };
        let last = rows.first();
        // The one its path was known for before anyone looked.
        if let Some(row) = last.filter(|row| row.repository.is_none()) {
            self.sql(keep(self.conn(), row.found.folder))?;
            self.place(path, row.found)?;
            return Ok(row.found);
        }
        // The Assistant's folder stays that, whatever is in it: no project, and a row for each repository.
        if last.is_some_and(|row| row.found.project.is_none()) {
            return self.together(|conn| {
                vacate(conn, path, now())?;
                let folder = add_assistant(conn, path)?;
                keep(conn, folder)?;
                Ok(FoundSource { folder, project: None })
            });
        }
        let related = |row: &&SourceRow| {
            row.repository
                .as_ref()
                .is_some_and(|id| repository.shares_git_folder(id))
                || match (&row.first_commits, first_commits) {
                    (Some(theirs), Some(ours)) => theirs.meets(ours),
                    (Some(_) | None, Some(_) | None) => false,
                }
        };
        let unclear = |row: &&SourceRow| row.first_commits.is_none() || first_commits.is_none();
        // Another one of that project here can be compared, and nothing here is related.
        let known_otherwise = |last: &&SourceRow| {
            let mut its = rows.iter().filter(|row| row.found.project == last.found.project);
            first_commits.is_some() && its.any(|row| row.first_commits.is_some())
        };
        let project = rows
            .iter()
            .find(related)
            .or_else(|| last.filter(unclear).filter(|last| !known_otherwise(last)))
            .and_then(|row| row.found.project);
        self.together(|conn| {
            vacate(conn, path, now())?;
            let folder = match project {
                Some(project) => {
                    // Its source is here now, wherever the rows had it.
                    conn.execute(
                        &format!(
                            "UPDATE project_folders SET state = 'deleted', deleted_at = ?2 WHERE project = ?1 \
                             AND machine = {HOST} AND kind = 'source' AND state = 'present'"
                        ),
                        params![project.0 as i64, now()],
                    )?;
                    add_source(conn, project, path, "present", None)?
                }
                None => {
                    let project = new_project(conn, path)?;
                    add_source(conn, project, path, "present", None)?
                }
            };
            keep(conn, folder.folder)?;
            Ok(folder)
        })
    }

    /// Keeps the first commits of `repository`, read again when none were known or its history went on. Not once another one has its place.
    pub fn keep_first_commits(&self, repository: &Repository, commits: &FirstCommits) -> Result<(), StateError> {
        let rows = self.sql(source_rows(self.conn(), repository.path()))?;
        let Some(row) = matching(&rows, repository) else {
            return Ok(());
        };
        let kept = self.conn().execute(
            "UPDATE project_folders SET first_commits = ?2 WHERE id = ?1",
            params![row.found.folder.0 as i64, commits.text()],
        );
        self.sql(kept).map(drop)
    }

    /// Makes `found` what's at `path`.
    fn place(&self, path: &Path, found: FoundSource) -> Result<(), StateError> {
        self.together(|conn| {
            vacate(conn, path, now())?;
            if let Some(project) = found.project {
                conn.execute(
                    &format!(
                        "UPDATE project_folders SET state = 'deleted', deleted_at = ?2 WHERE project = ?1 \
                         AND machine = {HOST} AND kind = 'source' AND state = 'present'"
                    ),
                    params![project.0 as i64, now()],
                )?;
            }
            conn.execute(
                "UPDATE project_folders SET state = 'present', deleted_at = NULL WHERE id = ?1",
                params![found.folder.0 as i64],
            )
            .map(drop)
        })
    }

    /// Whether more than one project's repository is or was at `path`: then what's only kept by that path can't say whose
    /// it is.
    pub fn path_shared(&self, path: &Path) -> Result<bool, StateError> {
        let projects = self.conn().query_row(
            &format!(
                "SELECT count(DISTINCT project) FROM project_folders WHERE machine = {HOST} AND path = ?1 AND kind = 'source' \
                 AND state <> 'unplaced'"
            ),
            params![path.to_string_lossy()],
            |row| row.get::<_, i64>(0),
        );
        self.sql(projects).map(|n| n > 1)
    }

    /// The project of text an app kept with nothing but `source`, when it can be told: the only one that has had the path.
    pub fn only_project_at(&self, source: &Path) -> Result<Option<ProjectId>, StateError> {
        match self.path_shared(source)? {
            true => Ok(None),
            false => Ok(self.source_at(source)?.map(|(_, project)| project)),
        }
    }

    /// The project for unsent text an app kept with nothing but `source`, where nobody can tell which one it was written
    /// for. One for each path, and never another's: no repository found there takes its row, so nothing starts in it.
    pub fn unplaced_project(&self, source: &Path) -> Result<ProjectId, StateError> {
        let known = self.conn().query_row(
            &format!("SELECT project FROM project_folders WHERE machine = {HOST} AND path = ?1 AND state = 'unplaced'"),
            params![source.to_string_lossy()],
            |row| row.get::<_, i64>(0),
        );
        if let Some(known) = self.sql(known.optional())? {
            return Ok(ProjectId(known as u64));
        }
        self.together(|conn| {
            let project = new_project(conn, source)?;
            add_source(conn, project, source, "unplaced", None).map(|_| project)
        })
    }

    /// The project session `key` was made in. None for the Assistant's, and for one that isn't saved.
    pub fn session_project(&self, key: SessionKey) -> Result<Option<ProjectId>, StateError> {
        let project = self.conn().query_row(
            "SELECT project FROM sessions WHERE id = ?1",
            params![key as i64],
            |row| row.get::<_, Option<i64>>(0),
        );
        self.sql(project.optional())
            .map(|found| found.flatten().map(|id| ProjectId(id as u64)))
    }

    /// Every session's project, as [`State::session_project`] and [`State::project`] have it, for a list of sessions: one
    /// query, and one for each project. A session without one isn't there.
    pub fn session_projects(&self) -> Result<BTreeMap<SessionKey, ProjectRef>, StateError> {
        let rows: Vec<(i64, i64)> = self.sql(
            self.conn()
                .prepare("SELECT id, project FROM sessions WHERE project IS NOT NULL")
                .and_then(|mut statement| statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect()),
        )?;
        let mut projects = BTreeMap::new();
        let mut found = BTreeMap::new();
        for (session, project) in rows {
            let project = match projects.entry(project) {
                Entry::Occupied(known) => known.into_mut(),
                Entry::Vacant(new) => new.insert(self.project(ProjectId(project as u64))?),
            };
            if let Some(project) = project {
                found.insert(session as SessionKey, project.clone());
            }
        }
        Ok(found)
    }

    /// The clone that's at `path` as far as Piton knows.
    pub fn clone_made(&self, path: &Path) -> Result<Option<MadeClone>, StateError> {
        self.sql(clone_made(self.conn(), path))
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

    /// What told the source that is or was at `path` from other repositories when it was last used: `project`'s, or, for what
    /// knows only the path, the last one's.
    pub fn source_mark(&self, path: &Path, project: Option<ProjectId>) -> Result<Option<Mark>, StateError> {
        let rows = self.sql(source_rows(self.conn(), path))?;
        Ok(rows
            .into_iter()
            .find(|row| project.is_none() || row.found.project == project)
            .and_then(|row| row.mark))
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
                 AND state <> 'unplaced' ORDER BY state = 'present' DESC, id DESC LIMIT 1"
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
        let (state, deleted_at) = match self.occupant(source)? {
            None => ("present", None),
            Some(Occupant::Source | Occupant::Clone { .. } | Occupant::Assistant { .. }) => ("deleted", Some(now())),
        };
        self.together(|conn| {
            let project = new_project(conn, source)?;
            let added = add_source(conn, project, source, state, deleted_at)?;
            Ok((added.folder, project))
        })
    }

    /// Runs `work` whole or not at all, also inside a transaction someone else began.
    pub(super) fn together<T>(&self, work: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T, StateError> {
        self.whole(|| self.sql(work(self.conn())))
    }

    /// [`State::together`] for work made of the state's own operations.
    pub(super) fn whole<T>(&self, work: impl FnOnce() -> Result<T, StateError>) -> Result<T, StateError> {
        self.all_or_nothing(work)
    }

    /// [`State::whole`] for operations with errors of their own: any of them undoes all of it.
    pub(super) fn all_or_nothing<T, E: From<StateError>>(&self, work: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        let conn = self.conn();
        self.sql(conn.execute_batch("SAVEPOINT whole"))?;
        let done = work().and_then(|value| {
            self.sql(conn.execute_batch("RELEASE whole"))?;
            Ok(value)
        });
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
        self.sql(add_assistant(self.conn(), path)).map(drop)
    }

    /// Records that the user started a session in `project`.
    pub fn use_project(&self, project: ProjectId, at: u64) -> Result<(), StateError> {
        let used = self.conn().execute(
            "UPDATE projects SET last_used_at = ?2 WHERE id = ?1",
            params![project.0 as i64, at as i64],
        );
        self.sql(used).map(drop)
    }

    /// Whether the user ever started a session in `project`. One that's only known (a favorite's, a chat's) isn't used.
    pub fn project_used(&self, project: ProjectId) -> Result<bool, StateError> {
        let used = self.conn().query_row(
            "SELECT 1 FROM projects WHERE id = ?1 AND last_used_at IS NOT NULL",
            params![project.0 as i64],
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

    /// Records a clone the daemon made for `project`: what it's for, its base, and which one it is. It keeps the number it
    /// got while it was being made.
    pub fn worker_made(
        &self,
        project: ProjectId,
        worker: &WorkerInfo,
        repository: &Repository,
        at: u64,
    ) -> Result<FolderId, StateError> {
        let (item, base) = (worker.item_id.as_deref(), worker.base.branch());
        let folder = match self.occupant(&worker.path)? {
            Some(Occupant::Clone {
                folder,
                project: its,
                recorded: false,
            }) if its == project => folder,
            Some(Occupant::Clone { .. } | Occupant::Source | Occupant::Assistant { .. }) | None => {
                self.add_clone(project, &worker.path, item, Some(base), at)?
            }
        };
        let recorded = self.conn().execute(
            "UPDATE project_folders SET item = ?2, base = ?3, repository = ?4 WHERE id = ?1",
            params![folder.0 as i64, item, base, repository.id().0],
        );
        self.sql(recorded).map(|_| folder)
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
        self.clone_of(self.clones_project(source)?, path)
    }

    /// The number of the clone at `path`, for its deletion: the one Piton made there, whoever is at its source's path by now,
    /// else `source`'s ([`State::clone_folder`]).
    pub fn worker_folder(&self, source: &Path, path: &Path) -> Result<FolderId, StateError> {
        match self.occupant(path)? {
            Some(Occupant::Clone {
                folder, recorded: true, ..
            }) => Ok(folder),
            Some(Occupant::Clone { recorded: false, .. } | Occupant::Source | Occupant::Assistant { .. }) | None => {
                self.clone_folder(source, path)
            }
        }
    }

    pub(super) fn clone_of(&self, project: ProjectId, path: &Path) -> Result<FolderId, StateError> {
        match self.occupant(path)? {
            Some(Occupant::Clone {
                folder, project: its, ..
            }) if its == project => Ok(folder),
            // It's that project's still, with its item and sessions, whoever is at its source's path.
            Some(Occupant::Clone { recorded: true, .. }) => {
                Err(self.corrupt(format!("{} is another project's worker", path.display())))
            }
            Some(Occupant::Clone { recorded: false, .. } | Occupant::Source | Occupant::Assistant { .. }) | None => {
                self.add_clone(project, path, None, None, now() as u64)
            }
        }
    }

    /// The number of the checkout the caller just looked at, whose source's repository is `source`.
    pub fn checkout_folder(&self, place: &CheckoutPlace, source: FoundSource) -> Result<FolderId, StateError> {
        match (place.relation(), source.project) {
            (Relation::Source, _) => Ok(source.folder),
            (Relation::Worker { .. }, Some(project)) => self.clone_of(project, place.checkout()),
            (Relation::Worker { source, .. }, None) => Err(self.corrupt(format!(
                "{} is the Assistant's folder, which has no workers",
                source.display()
            ))),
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

    /// Which repository the clone `folder` is, when Piton made it, whatever became of it.
    pub fn made_repository(&self, folder: FolderId) -> Result<Option<RepositoryId>, StateError> {
        let made = self.conn().query_row(
            "SELECT repository FROM project_folders WHERE id = ?1 AND kind = 'clone'",
            [folder.0 as i64],
            |row| row.get::<_, Option<String>>(0),
        );
        Ok(self.sql(made.optional())?.flatten().map(RepositoryId))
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

    /// The number of the clone a session of `project` keeps as its place, which nobody looked for now: where something else
    /// is, it's one that was there, and what is there keeps its place.
    fn kept_clone(&self, project: ProjectId, path: &Path) -> Result<FolderId, StateError> {
        match self.occupant(path)? {
            Some(Occupant::Clone {
                folder, project: its, ..
            }) if its == project => Ok(folder),
            None => self.clone_of(project, path),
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

    /// The folder of a session that waits for a new worker of `project`: planned until the session has its clone, whose own
    /// row it takes then.
    fn plan_clone(&self, project: ProjectId) -> Result<FolderId, StateError> {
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

    /// The project `folder` is one of.
    pub fn folders_project(&self, folder: FolderId) -> Result<ProjectId, StateError> {
        let project: Option<i64> = self.sql(self.conn().query_row(
            "SELECT project FROM project_folders WHERE id = ?1",
            params![folder.0 as i64],
            |row| row.get(0),
        ))?;
        project
            .map(|project| ProjectId(project as u64))
            .ok_or_else(|| self.corrupt(format!("folder {} is no project's", folder.0)))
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

    /// `project`'s workers that aren't deleted, by path.
    pub fn project_workers(&self, project: ProjectId) -> Result<Vec<WorkerRow>, StateError> {
        let rows = self
            .conn()
            .prepare(&format!(
                "SELECT path, item, base FROM project_folders WHERE project = ?1 AND machine = {HOST} AND kind = 'clone' \
                 AND state IN ('present', 'deleting') ORDER BY path"
            ))
            .and_then(|mut statement| statement.query_map(params![project.0 as i64], worker_row)?.collect());
        self.sql(rows)
    }

    /// The workers that aren't deleted of every project whose source is or was at `source`, by path: for one worker that's
    /// named by its path. A project's are [`State::project_workers`].
    pub fn workers(&self, source: &Path) -> Result<Vec<WorkerRow>, StateError> {
        workers(self.conn(), self.path(), source)
    }

    /// The folder `record`'s session runs in or, archived, ran in: the `kept` one it was saved with, unless it only waited
    /// there for its worker, which it has now. One that waits for its worker gets a planned one. `from` is the source a new
    /// one was asked for, whatever has its path by now.
    pub(super) fn folder_of(
        &self,
        record: &Record,
        kept: Option<FolderId>,
        from: Option<FoundSource>,
    ) -> Result<FolderId, StateError> {
        let project = || match from.and_then(|from| from.project) {
            Some(project) => Ok(project),
            None => self.clones_project(&record.project),
        };
        let clone_path = |name: &str| {
            crate::project::workers_dir(&record.project)
                .map(|dir| dir.join(name))
                .ok_or_else(|| self.corrupt(format!("{} can't have workers", record.project.display())))
        };
        match (&record.placement, kept) {
            (Placement::Source { .. }, Some(kept)) => Ok(kept),
            (Placement::Source { .. }, None) if let Some(from) = from => Ok(from.folder),
            (Placement::Source { .. }, None) => match self.occupant(&record.project)? {
                Some(Occupant::Assistant { folder }) => Ok(folder),
                Some(Occupant::Source | Occupant::Clone { .. }) | None => match self.source_at(&record.project)? {
                    Some((folder, _)) => Ok(folder),
                    None => self.add_project(&record.project).map(|(folder, _)| folder),
                },
            },
            (Placement::Worker { worker }, kept) => match (worker, kept) {
                (WorkerPlacement::Pending { .. } | WorkerPlacement::Archived { .. }, Some(kept)) => Ok(kept),
                (WorkerPlacement::Pending { .. }, None) => self.plan_clone(project()?),
                (WorkerPlacement::Archived { name, .. }, None) => self.gone_clone(project()?, &clone_path(name)?),
                (WorkerPlacement::Active { name, .. }, Some(kept)) => match self.session_folder_at(kept)? {
                    SessionFolder::Clone { .. } => Ok(kept),
                    // Its project's, whatever is at the source's path by now.
                    SessionFolder::Planned => self.kept_clone(self.folders_project(kept)?, &clone_path(name)?),
                    SessionFolder::Source => Err(self.corrupt(format!(
                        "session {} is in a worker, but its folder is a source",
                        record.key
                    ))),
                },
                (WorkerPlacement::Active { name, .. }, None) => self.kept_clone(project()?, &clone_path(name)?),
            },
        }
    }
}

/// What [`State::known_source`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownSource {
    pub found: FoundSource,
    /// Its first commits are to be read: none are known yet, or its log went on since Piton last looked, so they may be others.
    pub read_commits: bool,
}

fn add_assistant(conn: &Connection, path: &Path) -> rusqlite::Result<FolderId> {
    conn.execute(
        &format!(
            "INSERT INTO project_folders (machine, kind, name, path, state, created_at) \
             VALUES ({HOST}, 'assistant', 'Assistant', ?1, 'present', ?2)"
        ),
        params![path.to_string_lossy(), now()],
    )?;
    Ok(FolderId(conn.last_insert_rowid() as u64))
}

/// A new project, named for its source's folder.
fn new_project(conn: &Connection, source: &Path) -> rusqlite::Result<ProjectId> {
    conn.execute(
        &format!("INSERT INTO projects (scope, name) VALUES ({DEFAULT_SCOPE}, ?1)"),
        params![folder_name(source)],
    )?;
    Ok(ProjectId(conn.last_insert_rowid() as u64))
}

fn add_source(
    conn: &Connection,
    project: ProjectId,
    source: &Path,
    state: &str,
    deleted_at: Option<i64>,
) -> rusqlite::Result<FoundSource> {
    conn.execute(
        &format!(
            "INSERT INTO project_folders (project, machine, kind, name, path, state, created_at, deleted_at) \
             VALUES (?1, {HOST}, 'source', ?2, ?3, ?4, ?5, ?6)"
        ),
        params![
            project.0 as i64,
            folder_name(source),
            source.to_string_lossy(),
            state,
            now(),
            deleted_at
        ],
    )?;
    Ok(FoundSource {
        folder: FolderId(conn.last_insert_rowid() as u64),
        project: Some(project),
    })
}

pub(super) fn folder_name(source: &Path) -> String {
    source
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| source.display().to_string())
}

/// Whatever the rows have at `path` isn't there any more.
pub(super) fn vacate(conn: &Connection, path: &Path, at: i64) -> rusqlite::Result<usize> {
    conn.execute(
        &format!(
            "UPDATE project_folders SET state = 'deleted', deleted_at = ?2 \
             WHERE machine = {HOST} AND path = ?1 AND state NOT IN ('deleted', 'unplaced')"
        ),
        params![path.to_string_lossy(), at],
    )
}

/// A clone's path, item, and base.
fn worker_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkerRow> {
    Ok(WorkerRow {
        path: PathBuf::from(row.get::<_, String>(0)?),
        item: row.get(1)?,
        base: row.get(2)?,
    })
}

/// [`State::workers`] on `conn` (the database at `path`).
pub(super) fn workers(conn: &Connection, path: &Path, source: &Path) -> Result<Vec<WorkerRow>, StateError> {
    conn.prepare(&format!(
        "SELECT c.path, c.item, c.base FROM project_folders c \
         JOIN project_folders s ON s.project = c.project AND s.kind = 'source' \
         WHERE c.kind = 'clone' AND c.state IN ('present', 'deleting') AND s.machine = {HOST} AND c.machine = {HOST} \
         AND s.path = ?1 ORDER BY c.path"
    ))
    .and_then(|mut statement| {
        statement
            .query_map(params![source.to_string_lossy()], worker_row)?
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

    fn made(state: &State, worker: &WorkerInfo, at: u64) -> FolderId {
        let project = state.project_at(&worker.source).unwrap().unwrap().id;
        let clone = Repository::imagined(&worker.path, 100 * at);
        state.worker_made(project, worker, &clone, at).unwrap()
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
        let clone = made(&state, &worker("fix", None), 1);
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
        let [known, a, b] = ["/known", "/a", "/b"].map(|path| state.project_at(Path::new(path)).unwrap().unwrap().id);
        assert!(!state.project_used(a).unwrap());
        state.use_project(a, 1).unwrap();
        state.use_project(b, 2).unwrap();
        state.use_project(a, 3).unwrap();
        assert!(state.project_used(a).unwrap());
        assert!(!state.project_used(known).unwrap());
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
        // Each repository there has a row, which an answer about it names.
        let [first, second, again] = [1, 5, 1].map(|inode| {
            let found = state.source_found(&Repository::imagined(folder, inode)).unwrap();
            assert_eq!(found.project, None);
            assert_eq!(state.project_at(folder).unwrap(), None);
            found.folder
        });
        assert_eq!((first == again, first == second), (true, false));
        assert_eq!((count(&state, "projects"), count(&state, "project_folders")), (0, 2));
    }

    /// What an earlier app kept for a path nobody can tell the project of stays apart from every repository there, before
    /// and after.
    #[test]
    fn no_repository_takes_what_cannot_be_placed() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let path = Path::new("/p/app");
        assert_eq!(state.only_project_at(path).unwrap(), None);
        let unplaced = state.unplaced_project(path).unwrap();
        let found = |inode| {
            state
                .source_found(&Repository::imagined(path, inode))
                .unwrap()
                .project
                .unwrap()
        };
        let first = found(1);
        assert_ne!(first, unplaced);
        assert!(!state.path_shared(path).unwrap(), "it's no project that had the path");
        assert_eq!(state.only_project_at(path).unwrap(), Some(first));
        drop(state);
        let state = open(&dir);
        assert_eq!(state.unplaced_project(path).unwrap(), unplaced, "one for each path");
        let shown = state.project(unplaced).unwrap().unwrap();
        assert_eq!((shown.name.as_str(), shown.path.as_path()), ("app", path));
        assert_eq!(state.project_at(path).unwrap().unwrap().id, first);
        assert_eq!(state.recent_projects(9).unwrap(), []);
        // Another project's repository comes to the path: nobody can tell any more.
        state
            .conn()
            .execute(
                "UPDATE project_folders SET first_commits = 'a' WHERE state = 'present'",
                [],
            )
            .unwrap();
        let other = state
            .record_source(&Repository::imagined(path, 50), FirstCommits::parse("b").as_ref())
            .unwrap();
        assert!(![Some(first), Some(unplaced)].contains(&other.project));
        assert_eq!(state.only_project_at(path).unwrap(), None);
        assert_eq!(state.unplaced_project(path).unwrap(), unplaced);
    }

    #[test]
    fn workers_are_made_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        made(&state, &worker("b", None), 7);
        made(&state, &worker("a", Some("github:o/r#1")), 7);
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
        made(&state, &worker("b", None), 8);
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
        let first = made(&state, &worker("fix", Some("github:o/r#1")), 1);
        state.worker_deleted(path, 2).unwrap();
        let second = made(&state, &worker("fix", Some("github:o/r#2")), 3);
        // This one's folder vanished without Piton, and a third takes its place.
        let third = made(&state, &worker("fix", None), 4);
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

    /// Two projects' repositories at one path, one after the other: each has its own workers, and the one that's there now
    /// doesn't take the other's over.
    #[test]
    fn a_workers_row_stays_its_projects() {
        let (disk, dir) = (Disk::new(), tempfile::tempdir().unwrap());
        let state = open(&dir);
        let app = disk.repository("app");
        disk.commit(&app, "mine");
        let fix = disk.worker(&app, "fix");
        let project = || {
            let source = Repository::at(&app).unwrap();
            state.source_found(&source).unwrap().project.unwrap()
        };
        let mine = project();
        let made = WorkerInfo {
            path: fix.clone(),
            source: app.clone(),
            ..worker("fix", Some("github:o/r#1"))
        };
        let clone = state
            .worker_made(mine, &made, &Repository::at(&fix).unwrap(), 1)
            .unwrap();
        let rows = state.project_workers(mine).unwrap();
        assert_eq!((rows.len(), rows[0].item.as_deref()), (1, Some("github:o/r#1")));
        std::fs::rename(&app, disk.root.join("away")).unwrap();
        disk.repository("app");
        disk.commit(&app, "theirs");
        let theirs = project();
        assert_ne!(mine, theirs);
        assert_eq!(state.project_workers(theirs).unwrap(), []);
        assert!(state.clone_folder(&app, &fix).is_err());
        assert_eq!(state.worker_folder(&app, &fix).unwrap(), clone, "to delete it");
        assert_eq!(state.project_workers(mine).unwrap(), rows, "as it was");
        // One Piton has no record of making is whoever's finds it.
        let own = disk.worker(&app, "own");
        assert_ne!(state.clone_folder(&app, &own).unwrap(), clone);
        std::fs::rename(&app, disk.root.join("theirs")).unwrap();
        std::fs::rename(disk.root.join("away"), &app).unwrap();
        assert_eq!(project(), mine);
        assert_eq!(state.clone_folder(&app, &fix).unwrap(), clone);
        assert_eq!(state.project_workers(mine).unwrap(), rows);
    }

    /// Another checkout where a worker's clone was is a project of its own, and one's clone where another's project was is
    /// that one's: a path never answers with somebody else's number.
    #[test]
    fn what_was_at_a_path_never_answers_for_what_is() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let (app, path) = (Path::new("/p/app"), Path::new("/p/app.workers/fix"));
        let clone = made(&state, &worker("fix", Some("github:o/r#1")), 1);
        let apps = state.project_at(app).unwrap().unwrap();
        // What's only kept of a repository that was there is another project's, and the clone keeps its place.
        let own = state.project_at(path).unwrap().unwrap();
        assert_ne!(own.id, apps.id);
        assert_eq!(state.workers(app).unwrap(), [row("fix", Some("github:o/r#1"))]);
        assert_eq!(state.clone_folder(app, path).unwrap(), clone);
        // The clone was removed by hand, and the repository is there now.
        let here = Repository::imagined(path, 7);
        assert_eq!(state.source_found(&here).unwrap().project, Some(own.id));
        assert_eq!((own.name.as_str(), own.path.as_path()), ("fix", path));
        assert_eq!(state.workers(app).unwrap(), []);
        assert_eq!(state.project_at(path).unwrap().unwrap().id, own.id);
        // It goes, and a worker is made there again. What the project left still finds it, and doesn't take the clone's
        // place back.
        state.making_clone(path, 2).unwrap();
        let again = made(&state, &worker("fix", None), 2);
        assert_ne!(again, clone);
        assert_eq!(state.project_at(path).unwrap().unwrap().id, own.id);
        assert_eq!(state.workers(app).unwrap(), [row("fix", None)]);
        assert_eq!(state.recent_projects(9).unwrap(), []);
        // The user starts a session in the repository there once more: it's the project it was.
        assert_eq!(state.source_found(&here).unwrap().project, Some(own.id));
        state.use_project(own.id, 3).unwrap();
        assert_eq!(state.workers(app).unwrap(), []);
        assert_eq!(state.recent_projects(9).unwrap(), [own]);
        // A session's kept clone takes nobody's place.
        let kept = state.kept_clone(apps.id, path).unwrap();
        assert!(![clone, again].contains(&kept));
        assert_eq!(state.recent_projects(9).unwrap().len(), 1, "the source is still there");
        // The same path under another source is another clone.
        let other = state.clone_folder(Path::new("/q/app"), path).unwrap();
        assert!(![clone, again].contains(&other));
    }

    /// Whose repository is at a path: the same project's while it may be, another one's when it can't.
    #[test]
    fn another_repository_at_a_path_is_another_project() {
        use crate::project::place::tests::Disk;
        let disk = Disk::new();
        let state = State::open(&disk.root.join("piton.db")).unwrap();
        let app = disk.root.join("app");
        let found = || state.source_found(&Repository::at(&app).unwrap()).unwrap();
        let put = |from: &str, away: &str| {
            std::fs::rename(&app, disk.root.join(away)).unwrap();
            std::fs::rename(disk.root.join(from), &app).unwrap();
        };
        // First seen without a commit, then with one.
        disk.repository("app");
        let mine = found();
        disk.commit(&app, "mine");
        assert_eq!(found(), mine);
        let known = state.known_source(&Repository::at(&app).unwrap()).unwrap().unwrap();
        assert!(known.read_commits, "it had none when it was recorded");
        let repository = Repository::at(&app).unwrap();
        state
            .keep_first_commits(&repository, &repository.first_commits().unwrap())
            .unwrap();
        assert!(
            !state.known_source(&repository).unwrap().unwrap().read_commits,
            "once kept"
        );
        for name in ["theirs", "empty"] {
            disk.repository(name);
        }
        disk.commit(&disk.root.join("theirs"), "theirs");
        Disk::git(&disk.root, &["clone", "-q", "app", "clone"]);
        assert!(!state.path_shared(&app).unwrap());
        // Another clone of it, and one that can't be compared, are the project's.
        put("clone", "mine");
        let clone = found();
        assert_eq!((clone.project, clone.folder == mine.folder), (mine.project, false));
        put("mine", "clone");
        assert_eq!(found(), mine, "its own row again");
        put("empty", "mine");
        assert_eq!(found().project, mine.project);
        put("mine", "empty");
        // An unrelated one isn't.
        assert_eq!(found(), mine);
        put("theirs", "mine");
        let theirs = found();
        assert_ne!(theirs.project, mine.project);
        assert!(state.path_shared(&app).unwrap());
        assert_eq!(state.project_at(&app).unwrap().unwrap().id, theirs.project.unwrap());
        // The clone after it is its first project's again, and so is the first repository.
        put("clone", "theirs");
        assert_eq!(found(), clone);
        put("mine", "clone");
        assert_eq!(found(), mine);
        // Its history begun anew in the same Git folder is a rewritten one; in a new Git folder it's another repository.
        for step in [
            &["checkout", "-q", "--orphan", "new"][..],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "new",
            ],
            &["reflog", "expire", "--expire=now", "--all"],
            &["branch", "-D", "main"],
        ] {
            Disk::git(&app, step);
        }
        assert_eq!(found().project, mine.project);
        std::fs::remove_dir_all(app.join(".git")).unwrap();
        disk.repository("app");
        disk.commit(&app, "begun anew");
        assert_ne!(found().project, mine.project);
    }

    /// The project of the last of `histories` to come to one folder, and of the first: None is one that can't be compared.
    fn last_and_first(histories: &[Option<&str>]) -> (Option<ProjectId>, Option<ProjectId>) {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let came = histories.iter().zip(1..).map(|(history, n)| {
            let commits = history.and_then(FirstCommits::parse);
            let repository = Repository::imagined(Path::new("/p/app"), 10 * n);
            state.record_source(&repository, commits.as_ref()).unwrap().project
        });
        let projects: Vec<_> = came.collect();
        (projects[projects.len() - 1], projects[0])
    }

    #[test]
    fn a_projects_history_counts_after_one_that_cant_be_compared() {
        let (last, first) = last_and_first(&[Some("a"), None, Some("b")]);
        assert_ne!(last, first);
    }

    #[test]
    fn what_cant_be_compared_stays_the_project() {
        for histories in [
            &[Some("a"), None][..],
            &[None, Some("b")],
            &[Some("a"), None, Some("a")],
        ] {
            let (last, first) = last_and_first(histories);
            assert_eq!(last, first, "{histories:?}");
        }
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
        assert_eq!(made(&state, &worker("fix", Some("github:o/r#1")), 2), listed);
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
        let number = |place: &CheckoutPlace| {
            let source = state.source_found(place.source_repository().unwrap())?;
            state.checkout_folder(place, source)
        };
        for (checkout, source) in [(&app, &app), (&fix, &app), (&assistant, &assistant)] {
            let place = CheckoutPlace::at(checkout).unwrap();
            let folder = number(&place).unwrap();
            assert_eq!(number(&place).unwrap(), folder);
            let at = FolderCheckout {
                source: source.clone(),
                checkout: checkout.clone(),
            };
            assert_eq!(state.folder_checkout(folder).unwrap(), at);
        }
        let place = CheckoutPlace::at(&fix).unwrap();
        assert_eq!(number(&place).unwrap(), made);
        assert_eq!((count(&state, "projects"), count(&state, "project_folders")), (1, 3));
        // A database that can't take the folder gives no number.
        let full = "CREATE TRIGGER full BEFORE INSERT ON project_folders BEGIN SELECT RAISE (ABORT, 'full'); END;";
        state.conn().execute_batch(full).unwrap();
        let other = CheckoutPlace::at(&disk.repository("other")).unwrap();
        assert!(number(&other).is_err());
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
