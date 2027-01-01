//! What's kept about each session whose start failed (`failed_starts`, `session::failed_start`), until it runs: a restart
//! neither forgets to tell the user nor gives an agent a second retry.

use rusqlite::{OptionalExtension, params};

use super::{StateError, db::State, sqlite};
use crate::session::{SessionKey, failed_start::FailedStart};

impl State {
    /// Keeps `start` for `session`, replacing what was kept. `false` when there's no such session any more.
    pub fn put_failed_start(&self, session: SessionKey, start: FailedStart) -> Result<bool, StateError> {
        let json = serde_json::to_string(&start).map_err(|e| self.failed_start_encoding(session, e))?;
        self.conn()
            .execute(
                "INSERT INTO failed_starts (session, start) SELECT id, ?2 FROM sessions WHERE id = ?1 \
                 ON CONFLICT (session) DO UPDATE SET start = ?2",
                params![session as i64, json],
            )
            .map(|kept| kept > 0)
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
    use crate::state::sessions::tests::put_in;

    #[test]
    fn saving_a_session_again_keeps_its_failed_start() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        put_in(&state, "/p/app", 7);
        state.put_failed_start(7, FailedStart::Retried).unwrap();
        put_in(&state, "/p/app", 7);
        assert_eq!(state.failed_start(7).unwrap(), Some(FailedStart::Retried));
    }

    #[test]
    fn nothing_is_kept_for_a_session_that_isn_t_there() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        put_in(&state, "/p/app", 7);
        let insert = "INSERT INTO failed_starts (session, start) VALUES (99, '{}')";
        let refused = state.conn().execute(insert, []).unwrap_err().to_string();
        assert!(refused.contains("FOREIGN KEY"), "{refused}");

        assert!(state.put_failed_start(7, FailedStart::WithUser).unwrap());
        assert!(
            state.put_failed_start(7, FailedStart::WithUser).unwrap(),
            "the same again"
        );
        // Deleted as its failure is reported.
        state.delete_session(7).unwrap();
        assert!(!state.put_failed_start(7, FailedStart::WithUser).unwrap());
        assert_eq!(state.failed_starts().unwrap(), []);
    }

    #[test]
    fn a_failed_start_outlives_the_daemon_and_goes_with_its_session() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("piton.db");
        let state = State::open(&path).unwrap();
        for key in [7, 8] {
            put_in(&state, "/p/app", key);
        }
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
