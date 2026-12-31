//! The worker deletions that aren't over (`worker_deletions`): accepted, failed, or with files left to remove. Kept, so
//! a restart goes on with them and still shows the ones that failed. A deletion is known by where its clone is moved
//! (`aside`): a new worker at the same path may be deleted while the old one's files are still going.

use std::path::Path;

use rusqlite::params;

use super::{StateError, db::State, sqlite};
use crate::project::deletion::WorkerDeletion;

impl State {
    /// Saves a deletion, replacing what was kept of it.
    pub fn put_worker_deletion(&self, deletion: &WorkerDeletion) -> Result<(), StateError> {
        let text = serde_json::to_string(deletion).map_err(|e| StateError::Encoding {
            path: self.path().to_path_buf(),
            reason: e.to_string(),
        })?;
        self.conn()
            .execute(
                "INSERT INTO worker_deletions (aside, deletion) VALUES (?1, ?2) \
                 ON CONFLICT (aside) DO UPDATE SET deletion = ?2",
                params![deletion.aside.to_string_lossy(), text],
            )
            .map(drop)
            .map_err(|source| sqlite(self.path(), source))
    }

    /// The deletion is over.
    pub fn drop_worker_deletion(&self, aside: &Path) -> Result<(), StateError> {
        self.conn()
            .execute(
                "DELETE FROM worker_deletions WHERE aside = ?1",
                params![aside.to_string_lossy()],
            )
            .map(drop)
            .map_err(|source| sqlite(self.path(), source))
    }

    pub fn worker_deletions(&self) -> Result<Vec<WorkerDeletion>, StateError> {
        let rows: Vec<String> = self
            .conn()
            .prepare("SELECT deletion FROM worker_deletions ORDER BY aside")
            .and_then(|mut s| s.query_map([], |row| row.get(0)).and_then(Iterator::collect))
            .map_err(|source| sqlite(self.path(), source))?;
        rows.iter()
            .map(|text| {
                serde_json::from_str(text).map_err(|e| StateError::Encoding {
                    path: self.path().to_path_buf(),
                    reason: format!("worker deletion: {e}"),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::deletion::{DeletionState, FolderId, WorkerSessions};

    #[test]
    fn a_deletion_is_kept_until_its_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("piton.db");
        let state = State::open(&path).unwrap();
        let mut deletion = WorkerDeletion {
            worker: "/p/app.workers/fix".into(),
            folder: Some(FolderId::made_up(1, 7)),
            source: "/p/app".into(),
            name: "fix".into(),
            item: Some("github:o/r#1".into()),
            aside: "/p/app.workers/.deleted/fix-1".into(),
            asked: "/p/app.workers/fix".into(),
            position: 0,
            force: true,
            sessions: WorkerSessions::Delete,
            listed: vec![4, 7],
            state: DeletionState::Clearing,
        };
        state.put_worker_deletion(&deletion).unwrap();
        // A new worker at the same path, deleted while the first one's files are going.
        let again = WorkerDeletion {
            aside: "/p/app.workers/.deleted/fix-2".into(),
            state: DeletionState::Failed { message: "no".into() },
            ..deletion.clone()
        };
        state.put_worker_deletion(&again).unwrap();
        drop(state);
        let state = State::open(&path).unwrap();
        assert_eq!(state.worker_deletions().unwrap(), [deletion.clone(), again.clone()]);
        deletion.force = false;
        state.put_worker_deletion(&deletion).unwrap();
        state.drop_worker_deletion(&again.aside).unwrap();
        assert_eq!(state.worker_deletions().unwrap(), [deletion.clone()]);

        // One saved without its folder and its sessions: it has neither.
        state
            .conn()
            .execute(
                "UPDATE worker_deletions SET deletion = json_remove(deletion, '$.folder', '$.listed')",
                [],
            )
            .unwrap();
        (deletion.folder, deletion.listed) = (None, Vec::new());
        assert_eq!(state.worker_deletions().unwrap(), [deletion]);
    }
}
