//! The merge queues in the state database (`merge_queues`, `crate::merge_queue`): who's in line for each target, so a
//! restart of the daemon keeps their places. A queue with nobody in it has no row.

use rusqlite::{OptionalExtension, params};

use super::{StateError, db::State, sqlite};
use crate::merge_queue::{Queue, Target};

impl State {
    /// The queue for `target`; empty when nobody is in line.
    pub fn merge_queue(&self, target: &Target) -> Result<Queue, StateError> {
        let json: Option<String> = self
            .conn()
            .query_row(
                "SELECT entries FROM merge_queues WHERE repository = ?1 AND branch = ?2",
                params![target.repository.as_str(), target.branch],
                |row| row.get(0),
            )
            .optional()
            .map_err(|source| sqlite(self.path(), source))?;
        json.map_or(Ok(Queue::default()), |json| {
            serde_json::from_str(&json).map_err(|e| self.merge_queue_encoding(target, e))
        })
    }

    /// Every target with someone in line.
    pub fn merge_targets(&self) -> Result<Vec<Target>, StateError> {
        let rows: Vec<(String, String)> = self
            .conn()
            .prepare("SELECT repository, branch FROM merge_queues ORDER BY repository, branch")
            .and_then(|mut s| {
                s.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                    .and_then(Iterator::collect)
            })
            .map_err(|source| sqlite(self.path(), source))?;
        rows.into_iter()
            .map(|(repository, branch)| {
                let repository = repository.try_into().map_err(|reason| StateError::Encoding {
                    path: self.path().to_path_buf(),
                    reason,
                })?;
                Ok(Target { repository, branch })
            })
            .collect()
    }

    /// Keeps `queue` as `target`'s.
    pub fn put_merge_queue(&self, target: &Target, queue: &Queue) -> Result<(), StateError> {
        let key = (target.repository.as_str(), target.branch.as_str());
        match queue.is_empty() {
            true => self.conn().execute(
                "DELETE FROM merge_queues WHERE repository = ?1 AND branch = ?2",
                params![key.0, key.1],
            ),
            false => {
                let json = serde_json::to_string(queue).map_err(|e| self.merge_queue_encoding(target, e))?;
                self.conn().execute(
                    "INSERT INTO merge_queues (repository, branch, entries) VALUES (?1, ?2, ?3) \
                     ON CONFLICT (repository, branch) DO UPDATE SET entries = ?3",
                    params![key.0, key.1, json],
                )
            }
        }
        .map(drop)
        .map_err(|source| sqlite(self.path(), source))
    }

    fn merge_queue_encoding(&self, target: &Target, e: serde_json::Error) -> StateError {
        StateError::Encoding {
            path: self.path().to_path_buf(),
            reason: format!(
                "the merge queue of {} {}: {e}",
                target.repository.as_str(),
                target.branch
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        merge_queue::{AskedBy, Shipping, Turn},
        messages::Recipient,
    };

    #[test]
    fn a_queue_outlives_the_daemon_and_each_target_has_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("piton.db");
        let target = |branch: &str| Target {
            repository: "O/R".to_string().try_into().unwrap(),
            branch: branch.into(),
        };
        let shipping = |n: u64| Shipping {
            source: "/p".into(),
            directory: format!("tasks/{n}").into(),
        };
        let ask = |queue: &mut Queue, n| queue.ask(shipping(n), Recipient::Session { session: n }, AskedBy::ShipTask);
        let state = State::open(&path).unwrap();
        let mut main = Queue::default();
        ask(&mut main, 1);
        ask(&mut main, 2);
        state.put_merge_queue(&target("main"), &main).unwrap();
        let mut epic = state.merge_queue(&target("epic")).unwrap();
        assert_eq!(ask(&mut epic, 3), Turn::Yours, "another target's turn");
        state.put_merge_queue(&target("epic"), &epic).unwrap();
        drop(state);

        let state = State::open(&path).unwrap();
        assert_eq!(state.merge_queue(&target("main")).unwrap(), main);
        assert_eq!(state.merge_targets().unwrap(), [target("epic"), target("main")]);
        epic.leave(&shipping(3), 0);
        state.put_merge_queue(&target("epic"), &epic).unwrap();
        assert_eq!(state.merge_targets().unwrap(), [target("main")]);
    }
}
