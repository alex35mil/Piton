//! The worker deletions that aren't over (`clone_deletions`): accepted, failed, or with files left to remove. Kept, so a
//! restart goes on with them and still shows the ones that failed. A deletion is known by its clone's folder number: a new
//! worker at the same path has another one, and may be deleted while the old one's files are still going.
//!
//! The folder's own state (`project_folders.state`) says the same and is written with it, in one transaction: `deleting`
//! once accepted, `present` again when it didn't happen, `deleted` once the clone is moved aside. Its path, name, and item
//! are read from there.

use std::path::PathBuf;

use rusqlite::params;
use serde::{Deserialize, Serialize};

use super::{StateError, db::State};
use crate::project::{
    deletion::{Agreed, DeletionState, FolderOnDisk, SeenSession, WorkerDeletion, WorkerSessions},
    identity::FolderId,
};

/// What a row's `deletion` has: all of a [`WorkerDeletion`] but what's in columns or the folder's.
#[derive(Serialize, Deserialize)]
struct StoredDeletion {
    clone: FolderOnDisk,
    asked: FolderId,
    position: usize,
    agreed: Agreed,
    sessions: WorkerSessions,
    listed: Vec<SeenSession>,
    state: DeletionState,
}

impl StoredDeletion {
    fn of(deletion: &WorkerDeletion) -> Self {
        let WorkerDeletion {
            folder: _,
            clone,
            worker: _,
            source: _,
            name: _,
            item: _,
            aside: _,
            asked,
            position,
            agreed,
            sessions,
            listed,
            state,
        } = deletion.clone();
        StoredDeletion {
            clone,
            asked,
            position,
            agreed,
            sessions,
            listed,
            state,
        }
    }
}

impl State {
    /// Saves deletions that were just accepted, all of them or none. One of a clone that's gone by its row, or in deletion, is
    /// an error, unless it's one of `failed`: that deletion failed, which couldn't be saved then, and it's replaced.
    pub fn accept_worker_deletions(&self, deletions: &[WorkerDeletion], failed: &[FolderId]) -> Result<(), StateError> {
        self.whole(|| {
            for deletion in deletions {
                let marked = self.conn().execute(
                    "UPDATE project_folders SET state = 'deleting' WHERE id = ?1 AND kind = 'clone' \
                     AND (state = 'present' OR (state = 'deleting' AND ?2))",
                    params![deletion.folder.0 as i64, failed.contains(&deletion.folder)],
                );
                if self.sql(marked)? == 0 {
                    return Err(self.corrupt(format!("{} isn't a worker that's there", deletion.worker.display())));
                }
                self.write_deletion(deletion)?;
            }
            Ok(())
        })
    }

    /// Saves where a deletion is by now.
    pub fn put_worker_deletion(&self, deletion: &WorkerDeletion) -> Result<(), StateError> {
        let folder = deletion.folder.0 as i64;
        self.whole(|| {
            let marked = match deletion.state {
                DeletionState::Deleting => Ok(0),
                DeletionState::Failed { .. } => self.conn().execute(STILL_THERE, params![folder]),
                DeletionState::Clearing | DeletionState::NotCleared { .. } => self.conn().execute(
                    "UPDATE project_folders SET state = 'deleted', deleted_at = ?2 WHERE id = ?1 AND state <> 'deleted'",
                    params![folder, crate::session::now_ms() as i64],
                ),
            };
            self.sql(marked)?;
            self.write_deletion(deletion)
        })
    }

    fn write_deletion(&self, deletion: &WorkerDeletion) -> Result<(), StateError> {
        let text = serde_json::to_string(&StoredDeletion::of(deletion)).map_err(|e| self.corrupt(e.to_string()))?;
        let written = self.conn().execute(
            "INSERT INTO clone_deletions (folder, aside, deletion) VALUES (?1, ?2, ?3) \
             ON CONFLICT (folder) DO UPDATE SET aside = ?2, deletion = ?3",
            params![deletion.folder.0 as i64, deletion.aside.to_string_lossy(), text],
        );
        self.sql(written).map(drop)
    }

    /// The deletion of `folder` is over, or didn't happen: then its worker is there as before.
    pub fn drop_worker_deletion(&self, folder: FolderId) -> Result<(), StateError> {
        self.whole(|| {
            let folder = params![folder.0 as i64];
            self.sql(self.conn().execute(STILL_THERE, folder))?;
            self.sql(
                self.conn()
                    .execute("DELETE FROM clone_deletions WHERE folder = ?1", folder),
            )
            .map(drop)
        })
    }

    pub fn worker_deletions(&self) -> Result<Vec<WorkerDeletion>, StateError> {
        type Row = (i64, String, String, String, Option<String>);
        let rows: rusqlite::Result<Vec<Row>> = self
            .conn()
            .prepare(
                "SELECT d.folder, d.aside, d.deletion, f.name, f.item FROM clone_deletions d \
                 JOIN project_folders f ON f.id = d.folder ORDER BY d.folder",
            )
            .and_then(|mut statement| {
                statement
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
                    .collect()
            });
        self.sql(rows)?
            .into_iter()
            .map(|(folder, aside, deletion, name, item)| {
                let folder = FolderId(folder as u64);
                let at = self.folder_checkout(folder)?;
                let StoredDeletion {
                    clone,
                    asked,
                    position,
                    agreed,
                    sessions,
                    listed,
                    state,
                } = serde_json::from_str(&deletion).map_err(|e| self.corrupt(format!("worker deletion: {e}")))?;
                Ok(WorkerDeletion {
                    folder,
                    clone,
                    worker: at.checkout,
                    source: at.source,
                    name,
                    item,
                    aside: PathBuf::from(aside),
                    asked,
                    position,
                    agreed,
                    sessions,
                    listed,
                    state,
                })
            })
            .collect()
    }
}

/// A clone whose deletion didn't happen. One that something else took the place of meanwhile stays deleted.
const STILL_THERE: &str = "UPDATE project_folders SET state = 'present' WHERE id = ?1 AND state = 'deleting'";

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::project::{Base, WorkerInfo, deletion::SeenWork, repository::Repository};

    fn made(state: &State, name: &str) -> WorkerDeletion {
        let worker = WorkerInfo {
            path: format!("/p/app.workers/{name}").into(),
            source: "/p/app".into(),
            label: name.into(),
            item_id: Some("github:o/r#1".into()),
            base: Base::Recorded { branch: "main".into() },
        };
        let project = state.project_at(&worker.source).unwrap().unwrap().id;
        let clone = Repository::imagined(&worker.path, 7);
        let folder = state.worker_made(project, &worker, &clone, 1).unwrap();
        WorkerDeletion {
            folder,
            clone: FolderOnDisk::made_up(7, 1_700_000_000_123_456_789),
            worker: worker.path,
            source: worker.source,
            name: name.into(),
            item: worker.item_id,
            aside: format!("/p/app.workers/.deleted/{name}-{}", folder.0).into(),
            asked: folder,
            position: 0,
            agreed: Agreed::Shown(SeenWork {
                leftovers: "a".into(),
                edits: "b".into(),
                working: true,
            }),
            sessions: WorkerSessions::Delete,
            listed: vec![
                SeenSession {
                    key: 4,
                    conversation: Some("/s/4.jsonl".into()),
                    newest: Some(5),
                },
                SeenSession {
                    key: 7,
                    conversation: None,
                    newest: None,
                },
            ],
            state: DeletionState::Deleting,
        }
    }

    fn folder_state(state: &State, deletion: &WorkerDeletion) -> String {
        let id = deletion.folder.0 as i64;
        state
            .conn()
            .query_row("SELECT state FROM project_folders WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .unwrap()
    }

    #[test]
    fn a_deletion_is_kept_until_its_over_with_its_folders_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("piton.db");
        let state = State::open(&path).unwrap();
        let mut first = made(&state, "fix");
        state
            .accept_worker_deletions(std::slice::from_ref(&first), &[])
            .unwrap();
        assert_eq!(folder_state(&state, &first), "deleting");
        // Another clone may be at its place already, and is no one Piton made. This one is its project's alone.
        let leaving = state.clone_made(&first.worker).unwrap().unwrap();
        let mine = Some(leaving.project);
        let (this, another) = (
            Repository::imagined(&first.worker, 7).id(),
            Repository::imagined(&first.worker, 70).id(),
        );
        assert!(leaving.allows(&this, mine) && leaving.allows(&another, mine));
        assert!(!leaving.allows(&this, None));
        let there = crate::state::projects::MadeClone {
            deleting: false,
            ..leaving
        };
        assert!(there.allows(&this, mine) && !there.allows(&another, mine));
        assert_eq!(state.worker_deletions().unwrap(), [first.clone()]);
        assert_eq!(
            state.workers(Path::new("/p/app")).unwrap().len(),
            1,
            "it's there until it's moved"
        );
        // It failed, and is asked for again.
        first.state = DeletionState::Failed { message: "no".into() };
        state.put_worker_deletion(&first).unwrap();
        assert_eq!(folder_state(&state, &first), "present");
        first.state = DeletionState::Deleting;
        first.aside = "/p/app.workers/.deleted/fix-again".into();
        state
            .accept_worker_deletions(std::slice::from_ref(&first), &[])
            .unwrap();
        first.state = DeletionState::Clearing;
        state.put_worker_deletion(&first).unwrap();
        assert_eq!(folder_state(&state, &first), "deleted");

        // A new worker at the same path, deleted while the first one's files are going.
        let second = made(&state, "fix");
        assert_ne!(second.folder, first.folder);
        state
            .accept_worker_deletions(std::slice::from_ref(&second), &[])
            .unwrap();
        drop(state);
        let state = State::open(&path).unwrap();
        assert_eq!(state.worker_deletions().unwrap(), [first.clone(), second.clone()]);
        // The second doesn't happen, the first is over.
        state.drop_worker_deletion(second.folder).unwrap();
        state.drop_worker_deletion(first.folder).unwrap();
        assert_eq!(state.worker_deletions().unwrap(), []);
        assert_eq!(folder_state(&state, &second), "present");
        assert_eq!(folder_state(&state, &first), "deleted");
    }

    /// A parent's deletion is accepted with its children's or not at all, also when the database fails in between.
    #[test]
    fn deletions_are_accepted_together_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        let (child, parent) = (made(&state, "child"), made(&state, "parent"));
        let both = [child.clone(), parent.clone()];
        let full = format!(
            "CREATE TRIGGER full BEFORE INSERT ON clone_deletions WHEN NEW.folder = {} BEGIN SELECT RAISE (ABORT, 'full'); END",
            parent.folder.0
        );
        state.conn().execute_batch(&full).unwrap();
        assert!(state.accept_worker_deletions(&both, &[]).is_err());
        assert_eq!(state.worker_deletions().unwrap(), []);
        assert_eq!(folder_state(&state, &child), "present");
        state.conn().execute_batch("DROP TRIGGER full").unwrap();
        state.accept_worker_deletions(&both, &[]).unwrap();
        // One that's in deletion isn't accepted again, and keeps its record, unless that one failed and it couldn't be saved.
        let again = WorkerDeletion {
            aside: "/p/app.workers/.deleted/child-again".into(),
            ..child.clone()
        };
        let one = std::slice::from_ref(&again);
        assert!(state.accept_worker_deletions(one, &[]).is_err());
        assert_eq!(state.worker_deletions().unwrap()[0].aside, child.aside);
        state.accept_worker_deletions(one, &[child.folder]).unwrap();
        assert_eq!(state.worker_deletions().unwrap()[0].aside, again.aside);
        state.worker_deleted(&parent.worker, 9).unwrap();
        state.drop_worker_deletion(parent.folder).unwrap();
        assert_eq!(
            folder_state(&state, &parent),
            "deleted",
            "something else took its place"
        );
        assert!(state.accept_worker_deletions(&[parent], &[]).is_err());
    }

    /// The move and the folder's state are kept together: one that can't be written changes neither.
    #[test]
    fn a_deletion_and_its_folder_never_disagree() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        let mut deletion = made(&state, "fix");
        state
            .accept_worker_deletions(std::slice::from_ref(&deletion), &[])
            .unwrap();
        let full = "CREATE TRIGGER full BEFORE UPDATE ON clone_deletions BEGIN SELECT RAISE (ABORT, 'full'); END";
        state.conn().execute_batch(full).unwrap();
        deletion.state = DeletionState::Clearing;
        assert!(state.put_worker_deletion(&deletion).is_err());
        assert_eq!(folder_state(&state, &deletion), "deleting");
        // A worker in deletion stays its item's, and no deletion names a folder that isn't there.
        let epic = "github:o/r#9".parse().unwrap();
        assert!(!state.set_worker_item(&deletion.worker, &epic).unwrap());
        let other = WorkerDeletion {
            folder: FolderId(99),
            ..deletion
        };
        assert!(state.accept_worker_deletions(&[other], &[]).is_err());
    }
}
