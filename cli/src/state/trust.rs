//! What's recorded about whose settings count (`crate::trust`).
//!
//! - **The user's answer about a project** (`trust`): one per project, kept for the very repository it was given for, a row of
//!   `project_folders`. It holds only while that repository is the one at its path (`projects.rs` finds the row), so another
//!   repository there has no answer, and neither has the same one anywhere else. When the old one is back, its answer is too,
//!   unless the user answered meanwhile for another one of the same project, such as a fresh clone. An unrelated repository
//!   is another project, whose answer replaces nothing. What the user always allows the project's apps on the host
//!   (`project_apps.rs`) ends with it: when it's reset, a no, or given for another of the project's repositories.
//! - **The user's answer about a folder above projects** (`folder_trust`), in the same way: for the repositories its settings
//!   come from. A row is made when the question is asked, so an answer can name what it was about.
//! - **The user's answer about fnox files in a repository** (`fnox_trust`): for the project's repository and the files'
//!   contents, with a row for each from the question on.
//! - **A project's local files** (`local_file_sightings`, `local_file_claims`): seen in Git, which holds for the path whatever
//!   is there, or said by the user to be theirs, for the repository that was there.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use super::{
    StateError,
    db::State,
    project_apps::{end_host_answers, end_other_host_answers},
    projects::{FoundSource, matching, source_rows},
    sqlite,
};
use crate::{
    config::Known,
    project::repository::{Kept, KeptSettings, Repository, SettingsSource},
};

/// What an answer is looked up for.
#[derive(Debug, Clone, Copy)]
pub enum TrustKey<'a> {
    /// The repository at `source`, for the checkout that's its worker `clone`, or itself.
    Repository {
        source: &'a Repository,
        clone: Option<&'a Repository>,
    },
    /// The fnox files with these `contents`, for the checkout that's `source`'s worker `clone`, or itself.
    Fnox {
        source: &'a Repository,
        clone: Option<&'a Repository>,
        contents: &'a str,
    },
    /// The settings of the folder `path` above projects, from where they are now.
    Folder {
        path: &'a Path,
        settings: &'a SettingsSource,
    },
}

/// What a question is about, by its row: what the answer names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustRow {
    Source(FoundSource),
    Folder(u64),
    Fnox(u64),
}

impl TrustRow {
    pub fn number(self) -> u64 {
        match self {
            TrustRow::Source(found) => found.folder.0,
            TrustRow::Folder(id) | TrustRow::Fnox(id) => id,
        }
    }
}

/// What the user decided about a repository's grants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Trusted,
    Declined,
}

impl Decision {
    fn name(self) -> &'static str {
        match self {
            Decision::Trusted => "trusted",
            Decision::Declined => "declined",
        }
    }
}

/// One recorded decision: the answer, the grants the user was shown when giving it, and when (Unix milliseconds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustRecord {
    pub decision: Decision,
    pub grants: crate::config::Grants,
    pub decided_at: u64,
}

/// What the user answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustAnswer {
    Never,
    /// Only for another repository that was at its path.
    ForAnother,
    /// Whatever they answered about the source: the checkout calls itself its worker, but Piton didn't make it.
    UnknownClone,
    Given(TrustRecord),
}

impl State {
    /// What the user answered about `key`. What's found is kept as it is now: it's the evidence the next look goes by.
    pub fn trust(&self, key: TrustKey<'_>) -> Result<TrustAnswer, StateError> {
        match key {
            TrustKey::Repository { .. } | TrustKey::Fnox { .. } => {}
            TrustKey::Folder { path, settings } => {
                if let Some(row) = self.folder_rows(path)?.iter().find(|row| settings.is(&row.settings)) {
                    self.keep_settings(row, settings)?;
                }
            }
        }
        read_trust(self.conn(), self.path(), key)
    }

    /// The row of the question about `path`'s settings, made now when it was never asked about these.
    pub fn ask_folder(&self, path: &Path, settings: &SettingsSource) -> Result<TrustRow, StateError> {
        if let Some(row) = self.folder_rows(path)?.iter().find(|row| settings.is(&row.settings)) {
            self.keep_settings(row, settings)?;
            return Ok(TrustRow::Folder(row.id as u64));
        }
        let added = self.conn().execute(
            "INSERT INTO folder_trust (path, settings) VALUES (?1, ?2)",
            params![path.to_string_lossy(), self.json_text(&settings.kept())?],
        );
        self.sql(added)?;
        Ok(TrustRow::Folder(self.conn().last_insert_rowid() as u64))
    }

    /// The row of the question about fnox files with these `contents` in the repository `source`, made now when it was
    /// never asked.
    pub fn ask_fnox(&self, source: FoundSource, contents: &str) -> Result<TrustRow, StateError> {
        self.together(|conn| {
            let asked = params![source.folder.0 as i64, contents];
            conn.execute(
                "INSERT OR IGNORE INTO fnox_trust (folder, contents) VALUES (?1, ?2)",
                asked,
            )?;
            conn.query_row(
                "SELECT id FROM fnox_trust WHERE folder = ?1 AND contents = ?2",
                asked,
                |row| Ok(TrustRow::Fnox(row.get::<_, i64>(0)? as u64)),
            )
        })
    }

    fn folder_rows(&self, path: &Path) -> Result<Vec<FolderRow>, StateError> {
        folder_rows(self.conn(), self.path(), path)
    }

    fn keep_settings(&self, row: &FolderRow, settings: &SettingsSource) -> Result<(), StateError> {
        let now = settings.kept();
        if now == row.settings {
            return Ok(());
        }
        let kept = self.conn().execute(
            "UPDATE folder_trust SET settings = ?2 WHERE id = ?1",
            params![row.id, self.json_text(&now)?],
        );
        self.sql(kept).map(drop)
    }

    fn json_text<T: serde::Serialize>(&self, value: &T) -> Result<String, StateError> {
        serde_json::to_string(value).map_err(|e| self.corrupt(e.to_string()))
    }

    /// Records the decision for `row`, replacing its project's, or its folder's, earlier one.
    pub fn set_trust(&self, row: TrustRow, record: &TrustRecord) -> Result<(), StateError> {
        let grants = self.json_text(&record.grants)?;
        let (decision, at) = (record.decision.name(), record.decided_at as i64);
        self.together(|conn| {
            forget(conn, row)?;
            match (row, record.decision) {
                (TrustRow::Source(source), Decision::Trusted) => end_other_host_answers(conn, source)?,
                (TrustRow::Source(source), Decision::Declined) => end_host_answers(conn, source)?,
                (TrustRow::Folder(_) | TrustRow::Fnox(_), Decision::Trusted | Decision::Declined) => 0,
            };
            match row {
                TrustRow::Source(source) => conn.execute(
                    "INSERT INTO trust (folder, project, decision, grants, decided_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        source.folder.0 as i64,
                        source.project.map(|project| project.0 as i64),
                        decision,
                        grants,
                        at
                    ],
                ),
                TrustRow::Folder(id) => conn.execute(
                    "UPDATE folder_trust SET decision = ?2, grants = ?3, decided_at = ?4 WHERE id = ?1",
                    params![id as i64, decision, grants, at],
                ),
                TrustRow::Fnox(id) => conn.execute(
                    "UPDATE fnox_trust SET decision = ?2, grants = ?3, decided_at = ?4 WHERE id = ?1",
                    params![id as i64, decision, grants, at],
                ),
            }
            .map(drop)
        })?;
        self.trust_changed();
        Ok(())
    }

    /// Forgets the decision for `row`'s project or folder, whichever repository it was given for, a project's with what the
    /// user always allows its apps on the host. Whether there was anything.
    pub fn reset_trust(&self, row: TrustRow) -> Result<bool, StateError> {
        let forgotten = self.together(|conn| {
            let answers = match row {
                TrustRow::Source(source) => end_host_answers(conn, source)?,
                TrustRow::Folder(_) | TrustRow::Fnox(_) => 0,
            };
            Ok(forget(conn, row)? + answers)
        })?;
        self.trust_changed();
        Ok(forgotten > 0)
    }

    /// What's known about the local file `file` of the repository `source`.
    pub fn local_file(&self, file: &Path, source: &Repository) -> Result<Known, StateError> {
        let known = read_local_file(self.conn(), self.path(), file, source)?;
        match known {
            // Its log goes on, and what was kept of it is dropped some day.
            Known::Claimed => self.claim(file, source)?,
            Known::Nothing | Known::CameWithGit => {}
        }
        Ok(known)
    }

    /// The local file `file` was seen in Git: that stays, and no claim made before counts any more.
    pub fn saw_local_file(&self, file: &Path) -> Result<(), StateError> {
        let path = file.to_string_lossy();
        self.together(|conn| {
            conn.execute("DELETE FROM local_file_claims WHERE path = ?1", params![path])?;
            conn.execute(
                "INSERT OR IGNORE INTO local_file_sightings (path, seen_at) VALUES (?1, ?2)",
                params![path, crate::session::now_ms() as i64],
            )
            .map(drop)
        })?;
        self.trust_changed();
        Ok(())
    }

    /// The user says these files of the repository `source` are theirs: all of them are kept, or none when one fails. One
    /// that isn't there and never was in Git (`false`) is only an exception to a sighting: it's looked at when it comes.
    pub fn claim_local_files(&self, files: &[(PathBuf, bool)], source: &Repository) -> Result<(), StateError> {
        self.whole(|| {
            for (file, known) in files {
                let seen = "SELECT EXISTS (SELECT 1 FROM local_file_sightings WHERE path = ?1)";
                let path = params![file.to_string_lossy()];
                let seen: bool = self.sql(self.conn().query_row(seen, path, |row| row.get(0)))?;
                match *known || seen {
                    true => self.claim(file, source)?,
                    false => {
                        let dropped = "DELETE FROM local_file_claims WHERE path = ?1";
                        self.sql(self.conn().execute(dropped, params![file.to_string_lossy()]))?;
                    }
                }
            }
            Ok(())
        })?;
        self.trust_changed();
        Ok(())
    }

    fn claim(&self, file: &Path, source: &Repository) -> Result<(), StateError> {
        let claimed = self.conn().execute(
            "INSERT INTO local_file_claims (path, repository, claimed_at) VALUES (?1, ?2, ?3) \
             ON CONFLICT (path) DO UPDATE SET repository = ?2 WHERE repository <> ?2",
            params![
                file.to_string_lossy(),
                self.json_text(&source.kept())?,
                crate::session::now_ms() as i64
            ],
        );
        self.sql(claimed).map(drop)
    }
}

/// The Assistant's folder has no project, and is the only one without: `IS` finds its answer too.
fn forget(conn: &Connection, row: TrustRow) -> rusqlite::Result<usize> {
    match row {
        TrustRow::Source(source) => conn.execute(
            "DELETE FROM trust WHERE folder = ?1 OR project IS ?2",
            params![source.folder.0 as i64, source.project.map(|project| project.0 as i64)],
        ),
        TrustRow::Folder(id) => conn.execute(
            "UPDATE folder_trust SET decision = NULL, grants = NULL, decided_at = NULL \
             WHERE path = (SELECT path FROM folder_trust WHERE id = ?1) AND decision IS NOT NULL",
            params![id as i64],
        ),
        TrustRow::Fnox(id) => conn.execute(
            "UPDATE fnox_trust SET decision = NULL, grants = NULL, decided_at = NULL \
             WHERE id = ?1 AND decision IS NOT NULL",
            params![id as i64],
        ),
    }
}

fn corrupt(path: &Path, reason: String) -> StateError {
    StateError::Encoding {
        path: path.to_path_buf(),
        reason,
    }
}

/// The answer about `key` in an open database (also used read-only, outside the daemon).
pub(super) fn read_trust(conn: &Connection, path: &Path, key: TrustKey<'_>) -> Result<TrustAnswer, StateError> {
    match key {
        TrustKey::Repository { source, clone } => match clone {
            Some(clone) if !clone_vouched(conn, path, clone, source)? => Ok(TrustAnswer::UnknownClone),
            Some(_) | None => about_source(conn, path, source),
        },
        TrustKey::Fnox {
            source,
            clone,
            contents,
        } => match clone {
            Some(clone) if !clone_vouched(conn, path, clone, source)? => Ok(TrustAnswer::UnknownClone),
            Some(_) | None => about_fnox(conn, path, source, contents),
        },
        TrustKey::Folder { path: folder, settings } => {
            let rows = folder_rows(conn, path, folder)?;
            let its = rows.iter().find(|row| settings.is(&row.settings));
            Ok(match its.and_then(|row| row.record.clone()) {
                Some(record) => TrustAnswer::Given(record),
                None => match rows.iter().any(|row| row.record.is_some()) {
                    true => TrustAnswer::ForAnother,
                    false => TrustAnswer::Never,
                },
            })
        }
    }
}

fn about_source(conn: &Connection, path: &Path, repository: &Repository) -> Result<TrustAnswer, StateError> {
    let rows = source_rows(conn, repository.path()).map_err(|e| sqlite(path, e))?;
    if let Some(source) = matching(&rows, repository)
        && let Some((folder, record)) = answer(conn, path, source.found)?
        && folder == source.found.folder.0 as i64
    {
        return Ok(TrustAnswer::Given(record));
    }
    for row in &rows {
        if answer(conn, path, row.found)?.is_some() {
            return Ok(TrustAnswer::ForAnother);
        }
    }
    Ok(TrustAnswer::Never)
}

fn about_fnox(
    conn: &Connection,
    path: &Path,
    repository: &Repository,
    contents: &str,
) -> Result<TrustAnswer, StateError> {
    let rows = source_rows(conn, repository.path()).map_err(|e| sqlite(path, e))?;
    let given = |source: FoundSource| {
        let row: Option<(String, String, i64)> = conn
            .query_row(
                "SELECT decision, grants, decided_at FROM fnox_trust \
                 WHERE folder = ?1 AND contents = ?2 AND decision IS NOT NULL",
                params![source.folder.0 as i64, contents],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(|e| sqlite(path, e))?;
        row.map(|(decision, grants, at)| record(path, &decision, &grants, at))
            .transpose()
    };
    let its = matching(&rows, repository).map(|row| row.found);
    if let Some(source) = its
        && let Some(record) = given(source)?
    {
        return Ok(TrustAnswer::Given(record));
    }
    for row in rows.iter().filter(|row| Some(row.found) != its) {
        if given(row.found)?.is_some() {
            return Ok(TrustAnswer::ForAnother);
        }
    }
    Ok(TrustAnswer::Never)
}

/// The decision of `source`'s project, or its own, with the folder it was given for.
fn answer(conn: &Connection, path: &Path, source: FoundSource) -> Result<Option<(i64, TrustRecord)>, StateError> {
    let row: Option<(i64, String, String, i64)> = conn
        .query_row(
            "SELECT folder, decision, grants, decided_at FROM trust WHERE folder = ?1 OR project IS ?2 \
             ORDER BY folder = ?1 DESC LIMIT 1",
            params![source.folder.0 as i64, source.project.map(|project| project.0 as i64)],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(|e| sqlite(path, e))?;
    row.map(|(folder, decision, grants, at)| Ok((folder, record(path, &decision, &grants, at)?)))
        .transpose()
}

fn record(path: &Path, decision: &str, grants: &str, decided_at: i64) -> Result<TrustRecord, StateError> {
    Ok(TrustRecord {
        decision: match decision {
            "trusted" => Decision::Trusted,
            "declined" => Decision::Declined,
            other => return Err(corrupt(path, format!("trust decision {other:?}"))),
        },
        grants: serde_json::from_str(grants).map_err(|e| corrupt(path, format!("trusted grants: {e}")))?,
        decided_at: decided_at as u64,
    })
}

/// A folder's settings that were asked about.
struct FolderRow {
    id: i64,
    settings: KeptSettings,
    record: Option<TrustRecord>,
}

fn folder_rows(conn: &Connection, path: &Path, folder: &Path) -> Result<Vec<FolderRow>, StateError> {
    type Columns = (i64, String, Option<String>, Option<String>, Option<i64>);
    let rows: Vec<Columns> = conn
        .prepare("SELECT id, settings, decision, grants, decided_at FROM folder_trust WHERE path = ?1 ORDER BY id DESC")
        .and_then(|mut statement| {
            statement
                .query_map(params![folder.to_string_lossy()], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
                })?
                .collect()
        })
        .map_err(|e| sqlite(path, e))?;
    rows.into_iter()
        .map(|(id, settings, decision, grants, at)| {
            Ok(FolderRow {
                id,
                settings: serde_json::from_str(&settings)
                    .map_err(|e| corrupt(path, format!("where a folder's settings come from: {e}")))?,
                record: match (decision, grants, at) {
                    (Some(decision), Some(grants), Some(at)) => Some(record(path, &decision, &grants, at)?),
                    _ => None,
                },
            })
        })
        .collect()
}

/// What's known about `file` in an open database. A claim counts for the repository it was made for alone.
pub(super) fn read_local_file(
    conn: &Connection,
    path: &Path,
    file: &Path,
    source: &Repository,
) -> Result<Known, StateError> {
    let file = file.to_string_lossy();
    let claimed: Option<String> = conn
        .query_row(
            "SELECT repository FROM local_file_claims WHERE path = ?1",
            params![file],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| sqlite(path, e))?;
    if let Some(claimed) = claimed {
        let claimed: Kept =
            serde_json::from_str(&claimed).map_err(|e| corrupt(path, format!("a local file's repository: {e}")))?;
        // For another repository the file counts as seen, also when Piton never saw it in Git: what the user said was about
        // the one that was there.
        return Ok(match source.is(&claimed) {
            true => Known::Claimed,
            false => Known::CameWithGit,
        });
    }
    let seen: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM local_file_sightings WHERE path = ?1)",
            params![file],
            |row| row.get(0),
        )
        .map_err(|e| sqlite(path, e))?;
    Ok(match seen {
        true => Known::CameWithGit,
        false => Known::Nothing,
    })
}

/// Whether Piton made `clone`, for the project whose repository `source` is or was: wherever the two are now, since a
/// project that's moved takes its workers along.
fn clone_vouched(conn: &Connection, path: &Path, clone: &Repository, source: &Repository) -> Result<bool, StateError> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM project_folders c JOIN project_folders s ON s.project = c.project \
         WHERE c.kind = 'clone' AND c.state IN ('present', 'deleting') AND c.repository = ?1 \
         AND s.kind = 'source' AND s.repository = ?2)",
        params![clone.id().0, source.id().0],
        |row| row.get(0),
    )
    .map_err(|e| sqlite(path, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::place::tests::Disk;

    fn record(decision: Decision) -> TrustRecord {
        TrustRecord {
            decision,
            grants: [crate::config::GrantEntry::item("sandbox.presets", "rust")].into(),
            decided_at: 7,
        }
    }

    fn look(path: &Path) -> Repository {
        Repository::at(path).unwrap()
    }

    fn trust(state: &State, source: &Path) -> TrustAnswer {
        let key = TrustKey::Repository {
            source: &look(source),
            clone: None,
        };
        state.trust(key).unwrap()
    }

    #[test]
    fn an_answer_is_for_the_repository_at_the_path() {
        let disk = Disk::new();
        let state = State::open(&disk.root.join("piton.db")).unwrap();
        let app = disk.repository("app");
        disk.commit(&app, "one");
        assert_eq!(trust(&state, &app), TrustAnswer::Never);
        let source = state.source_found(&look(&app)).unwrap();
        let row = TrustRow::Source(source);
        let given = record(Decision::Trusted);
        state.set_trust(row, &given).unwrap();
        assert_eq!(trust(&state, &app), TrustAnswer::Given(given.clone()));
        assert_eq!(
            state.tables_with_state().unwrap(),
            ["project_folders", "projects", "trust"]
        );
        disk.commit(&app, "two");
        assert_eq!(trust(&state, &app), TrustAnswer::Given(given.clone()));
        // A clone of it in its place: asked about, also once Piton knows it.
        let away = disk.root.join("away");
        std::fs::rename(&app, &away).unwrap();
        assert_eq!(trust(&state, &away), TrustAnswer::Never, "it never moves by itself");
        Disk::git(&disk.root, &["clone", "-q", "away", "app"]);
        assert_eq!(trust(&state, &app), TrustAnswer::ForAnother);
        let clone = state.source_found(&look(&app)).unwrap();
        assert_eq!(clone.project, source.project, "the same project");
        assert_eq!(trust(&state, &app), TrustAnswer::ForAnother);
        // The one it was given for is back.
        std::fs::rename(&app, disk.root.join("clone")).unwrap();
        std::fs::rename(&away, &app).unwrap();
        assert_eq!(trust(&state, &app), TrustAnswer::Given(given));
        assert_eq!(state.source_found(&look(&app)).unwrap(), source);
        // An answer for the clone replaces it.
        let declined = record(Decision::Declined);
        state.set_trust(TrustRow::Source(clone), &declined).unwrap();
        assert_eq!(trust(&state, &app), TrustAnswer::ForAnother);
        assert!(state.reset_trust(row).unwrap());
        assert!(!state.reset_trust(row).unwrap());
        assert_eq!(trust(&state, &app), TrustAnswer::Never);
    }

    /// Every kind of answer, a sighting, and a claim count, and one that couldn't be written doesn't: nothing is worked out
    /// again for it.
    #[test]
    fn only_writes_of_trust_that_worked_count() {
        let disk = Disk::new();
        let state = State::open(&disk.root.join("piton.db")).unwrap();
        let app = disk.repository("app");
        let source = look(&app);
        let found = state.source_found(&source).unwrap();
        let settings = SettingsSource::at(&disk.root, &Default::default()).unwrap();
        let rows = [
            TrustRow::Source(found),
            state.ask_folder(&disk.root, &settings).unwrap(),
            state.ask_fnox(found, "contents").unwrap(),
        ];
        let file = app.join(".piton/config.local.toml");
        let claims = [(file.clone(), true)];
        let given = record(Decision::Trusted);
        assert_eq!(state.trust_changes(), 0, "a question is no answer");
        let write = || {
            let mut done = Vec::new();
            for row in rows {
                done.push(state.set_trust(row, &given));
                done.push(state.reset_trust(row).map(drop));
            }
            done.push(state.saw_local_file(&file));
            done.push(state.claim_local_files(&claims, &source));
            done
        };
        let written = write();
        assert!(written.iter().all(Result::is_ok), "{written:?}");
        assert_eq!(state.trust_changes(), written.len() as u64);
        state.conn().execute_batch("PRAGMA query_only = 1").unwrap();
        assert!(write().iter().all(Result::is_err));
        assert_eq!(state.trust_changes(), written.len() as u64);
    }

    #[test]
    fn files_copied_into_the_same_folders_have_no_answer() {
        let disk = Disk::new();
        let state = State::open(&disk.root.join("piton.db")).unwrap();
        let (app, other) = (disk.repository("app"), disk.repository("other"));
        disk.commit(&app, "one");
        disk.commit(&other, "theirs");
        let source = state.source_found(&look(&app)).unwrap();
        let row = TrustRow::Source(source);
        state.set_trust(row, &record(Decision::Trusted)).unwrap();
        let log = app.join(".git/logs/HEAD");
        let kept = std::fs::read(&log).unwrap();
        std::fs::copy(other.join(".git/logs/HEAD"), &log).unwrap();
        assert_eq!(trust(&state, &app), TrustAnswer::ForAnother);
        // Looking at it doesn't make its log the kept one.
        let replaced = state.source_found(&look(&app)).unwrap();
        assert_ne!(replaced.folder, source.folder);
        assert_eq!(trust(&state, &app), TrustAnswer::ForAnother);
        // Its own log is back.
        std::fs::write(&log, kept).unwrap();
        assert!(matches!(trust(&state, &app), TrustAnswer::Given(_)));
    }

    #[test]
    fn a_clone_is_vouched_for_only_as_piton_made_it() {
        let disk = Disk::new();
        let state = State::open(&disk.root.join("piton.db")).unwrap();
        let app = disk.repository("app");
        disk.commit(&app, "one");
        let project = state.source_found(&look(&app)).unwrap().project.unwrap();
        let fix = disk.worker(&app, "fix");
        let vouched = |state: &State| {
            let key = TrustKey::Repository {
                source: &look(&app),
                clone: Some(&look(&fix)),
            };
            state.trust(key).unwrap() != TrustAnswer::UnknownClone
        };
        assert!(!vouched(&state));
        state.clone_folder(&app, &fix).unwrap();
        assert!(!vouched(&state), "one Piton only saw");
        let info = crate::project::WorkerInfo {
            path: fix.clone(),
            source: app.clone(),
            label: "fix".into(),
            item_id: None,
            base: crate::project::Base::Recorded { branch: "main".into() },
        };
        let folder = state.clone_folder(&app, &fix).unwrap();
        assert_eq!(state.made_repository(folder).unwrap(), None, "one Piton only saw");
        state.worker_made(project, &info, &look(&fix), 1).unwrap();
        assert!(vouched(&state));
        let folder = state.clone_folder(&app, &fix).unwrap();
        assert_eq!(state.made_repository(folder).unwrap(), Some(look(&fix).id()));
        std::fs::remove_dir_all(&fix).unwrap();
        disk.worker(&app, "fix");
        assert!(!vouched(&state), "another in its place");
    }

    #[test]
    fn a_folders_answer_is_for_where_its_settings_come_from() {
        let disk = Disk::new();
        let state = State::open(&disk.root.join("state/piton.db")).unwrap();
        let work = disk.root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let (mine, other) = (disk.repository("mine"), disk.repository("other"));
        disk.commit(&mine, "one");
        let point = |to: &Path| {
            let link = work.join(".piton");
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(to, link).unwrap();
        };
        let now = || crate::config::settings_source(&work, &disk.root).unwrap().unwrap();
        let answer = |settings: &SettingsSource| {
            let key = TrustKey::Folder { path: &work, settings };
            state.trust(key).unwrap()
        };
        point(&mine);
        assert_eq!(answer(&now()), TrustAnswer::Never);
        let row = state.ask_folder(&work, &now()).unwrap();
        assert_eq!(answer(&now()), TrustAnswer::Never, "only asked");
        let given = record(Decision::Trusted);
        state.set_trust(row, &given).unwrap();
        disk.commit(&mine, "two");
        assert_eq!(answer(&now()), TrustAnswer::Given(given.clone()));
        assert_eq!(state.ask_folder(&work, &now()).unwrap(), row);
        // The link leads elsewhere, then to another repository at the first one's path.
        point(&other);
        assert_eq!(answer(&now()), TrustAnswer::ForAnother);
        let another = state.ask_folder(&work, &now()).unwrap();
        assert_ne!(another, row);
        point(&mine);
        assert_eq!(answer(&now()), TrustAnswer::Given(given.clone()));
        std::fs::rename(&mine, disk.root.join("away")).unwrap();
        disk.repository("mine");
        assert_eq!(answer(&now()), TrustAnswer::ForAnother);
        // Nor is it a repository's answer, whatever the numbers are.
        let source = state.source_found(&look(&other)).unwrap();
        assert_eq!(trust(&state, &other), TrustAnswer::Never);
        state.set_trust(TrustRow::Source(source), &given).unwrap();
        point(&other);
        assert_eq!(answer(&now()), TrustAnswer::ForAnother);
        assert!(state.reset_trust(another).unwrap());
        assert_eq!(answer(&now()), TrustAnswer::Never);
        assert_eq!(trust(&state, &other), TrustAnswer::Given(given));
    }

    #[test]
    fn what_was_seen_in_git_holds_for_the_path_and_a_claim_for_its_repository() {
        let disk = Disk::new();
        let state = State::open(&disk.root.join("piton.db")).unwrap();
        let app = disk.repository("app");
        let file = app.join(".piton/config.local.toml");
        let known = || state.local_file(&file, &look(&app)).unwrap();
        assert_eq!(known(), Known::Nothing);
        let claim = |known| state.claim_local_files(&[(file.clone(), known)], &look(&app)).unwrap();
        claim(false);
        assert_eq!(known(), Known::Nothing, "looked at when it comes");
        state.saw_local_file(&file).unwrap();
        assert_eq!(known(), Known::CameWithGit);
        claim(false);
        assert_eq!(known(), Known::Claimed, "an exception to what was seen");
        disk.commit(&app, "one");
        assert_eq!(known(), Known::Claimed);
        std::fs::rename(&app, disk.root.join("away")).unwrap();
        disk.repository("app");
        assert_eq!(known(), Known::CameWithGit);
        claim(true);
        assert_eq!(known(), Known::Claimed);
        // The first one is back: it was seen there, and its claim is gone.
        std::fs::remove_dir_all(&app).unwrap();
        std::fs::rename(disk.root.join("away"), &app).unwrap();
        assert_eq!(known(), Known::CameWithGit);
        claim(true);
        state.saw_local_file(&file).unwrap();
        assert_eq!(known(), Known::CameWithGit, "seen since");
    }

    /// Claimed without having been seen in Git: it's still for that repository alone.
    #[test]
    fn a_claim_of_a_file_never_seen_in_git_isnt_another_repositorys() {
        let disk = Disk::new();
        let state = State::open(&disk.root.join("piton.db")).unwrap();
        let app = disk.repository("app");
        let file = app.join(".piton/config.local.toml");
        let known = || state.local_file(&file, &look(&app)).unwrap();
        state.claim_local_files(&[(file.clone(), true)], &look(&app)).unwrap();
        assert_eq!(known(), Known::Claimed);
        let away = disk.root.join("away");
        std::fs::rename(&app, &away).unwrap();
        disk.repository("app");
        assert_eq!(known(), Known::CameWithGit);
        std::fs::remove_dir_all(&app).unwrap();
        std::fs::rename(&away, &app).unwrap();
        assert_eq!(known(), Known::Claimed, "the first one is back");
    }

    /// The second one can't be written: the first one's change goes too.
    #[test]
    fn files_are_claimed_whole_or_not_at_all() {
        let disk = Disk::new();
        let state = State::open(&disk.root.join("piton.db")).unwrap();
        let app = look(&disk.repository("app"));
        let files = ["a", "b"].map(|name| (disk.root.join("app").join(name), true));
        let trigger = "CREATE TEMP TRIGGER full BEFORE INSERT ON local_file_claims WHEN NEW.path LIKE '%/b' \
                       BEGIN SELECT RAISE(ABORT, 'disk full'); END";
        state.conn().execute_batch(trigger).unwrap();
        assert!(state.claim_local_files(&files, &app).is_err());
        assert_eq!(state.local_file(&files[0].0, &app).unwrap(), Known::Nothing);
        state.conn().execute_batch("DROP TRIGGER full").unwrap();
        state.claim_local_files(&files, &app).unwrap();
        assert_eq!(
            files.map(|(file, _)| state.local_file(&file, &app).unwrap()),
            [Known::Claimed; 2]
        );
    }
}
