//! What's kept about each session whose start failed (`failed_starts`, `session::failed_start`), until it runs: a restart
//! neither forgets to tell the user nor gives an agent a second retry.

use rusqlite::{OptionalExtension, params};

use super::{StateError, db::State, sqlite};
use crate::session::{SessionKey, failed_start::FailedStart};

impl State {
    /// Keeps `start` for `session`, replacing what was kept.
    pub fn put_failed_start(&self, session: SessionKey, start: FailedStart) -> Result<(), StateError> {
        let json = serde_json::to_string(&start).map_err(|e| self.failed_start_encoding(session, e))?;
        self.conn()
            .execute(
                "INSERT INTO failed_starts (session, start) VALUES (?1, ?2) \
                 ON CONFLICT (session) DO UPDATE SET start = ?2",
                params![session as i64, json],
            )
            .map(drop)
            .map_err(|source| sqlite(self.path(), source))
    }

    pub fn failed_start(&self, session: SessionKey) -> Result<Option<FailedStart>, StateError> {
        let json: Option<String> = self
            .conn()
            .query_row(
                "SELECT start FROM failed_starts WHERE session = ?1",
                params![session as i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(|source| sqlite(self.path(), source))?;
        json.map(|json| serde_json::from_str(&json).map_err(|e| self.failed_start_encoding(session, e)))
            .transpose()
    }

    /// Every session with one.
    pub fn failed_starts(&self) -> Result<Vec<(SessionKey, FailedStart)>, StateError> {
        let rows: Vec<(SessionKey, String)> = self
            .conn()
            .prepare("SELECT session, start FROM failed_starts ORDER BY session")
            .and_then(|mut s| {
                s.query_map([], |row| Ok((row.get::<_, i64>(0)? as SessionKey, row.get(1)?)))
                    .and_then(Iterator::collect)
            })
            .map_err(|source| sqlite(self.path(), source))?;
        rows.into_iter()
            .map(|(session, json)| {
                serde_json::from_str(&json)
                    .map(|start| (session, start))
                    .map_err(|e| self.failed_start_encoding(session, e))
            })
            .collect()
    }

    /// `session` runs, or its failed start was discarded.
    pub fn delete_failed_start(&self, session: SessionKey) -> Result<(), StateError> {
        self.conn()
            .execute("DELETE FROM failed_starts WHERE session = ?1", params![session as i64])
            .map(drop)
            .map_err(|source| sqlite(self.path(), source))
    }

    fn failed_start_encoding(&self, session: SessionKey, e: serde_json::Error) -> StateError {
        StateError::Encoding {
            path: self.path().to_path_buf(),
            reason: format!("session {session}'s failed start: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_start_outlives_the_daemon_and_goes_with_its_session() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("piton.db");
        let state = State::open(&path).unwrap();
        let waiting = FailedStart::WithAgent { tell_at: 9 };
        state.put_failed_start(7, waiting).unwrap();
        state.put_failed_start(8, FailedStart::WithUser).unwrap();
        state.put_failed_start(8, FailedStart::Retried).unwrap();
        drop(state);
        let state = State::open(&path).unwrap();
        assert_eq!(
            state.failed_starts().unwrap(),
            [(7, waiting), (8, FailedStart::Retried)]
        );
        state.delete_failed_start(7).unwrap();
        assert_eq!(state.failed_start(7).unwrap(), None);
        state.delete_session(8).unwrap();
        assert_eq!(state.failed_starts().unwrap(), []);
    }
}
