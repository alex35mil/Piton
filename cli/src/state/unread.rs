//! The sessions where something happened the user hasn't seen (`unread_sessions`), each with when the newest did. The
//! session list marks them and the apps' icons count them; kept, so a restart forgets none.

use rusqlite::{OptionalExtension, params};

use super::{StateError, db::State, sqlite};
use crate::session::SessionKey;

impl State {
    /// Something happened in `session` at `now` (Unix ms) that the user hasn't seen. Returns its time: later than any
    /// `session` has unread, even within a millisecond or after the clock went back. `None` when there's no such session
    /// any more.
    pub fn put_unread(&self, session: SessionKey, now: u64) -> Result<Option<u64>, StateError> {
        self.conn()
            .query_row(
                "INSERT INTO unread_sessions (session, at) SELECT id, ?2 FROM sessions WHERE id = ?1 \
                 ON CONFLICT (session) DO UPDATE SET at = max(at + 1, ?2) RETURNING at",
                params![session as i64, now as i64],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map(|at| at.map(|at| at as u64))
            .map_err(|source| sqlite(self.path(), source))
    }

    /// The user saw `session`: when its newest unread thing happened, if there was one.
    pub fn take_unread(&self, session: SessionKey) -> Result<Option<u64>, StateError> {
        self.conn()
            .query_row(
                "DELETE FROM unread_sessions WHERE session = ?1 RETURNING at",
                params![session as i64],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map(|at| at.map(|at| at as u64))
            .map_err(|source| sqlite(self.path(), source))
    }

    /// When `session`'s newest unread thing happened, if there's one.
    pub fn unread_at(&self, session: SessionKey) -> Result<Option<u64>, StateError> {
        self.conn()
            .query_row(
                "SELECT at FROM unread_sessions WHERE session = ?1",
                params![session as i64],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map(|at| at.map(|at| at as u64))
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Every unread session.
    pub fn unread_sessions(&self) -> Result<Vec<SessionKey>, StateError> {
        self.conn()
            .prepare("SELECT session FROM unread_sessions ORDER BY session")
            .and_then(|mut s| {
                s.query_map([], |row| row.get::<_, i64>(0).map(|key| key as SessionKey))
                    .and_then(Iterator::collect)
            })
            .map_err(|source| sqlite(self.path(), source))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::sessions::tests::put_in;

    #[test]
    fn a_mark_goes_with_its_session() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        for key in [7, 8] {
            put_in(&state, "/p/app", key);
        }
        let insert = "INSERT INTO unread_sessions (session, at) VALUES (99, 1)";
        let refused = state.conn().execute(insert, []).unwrap_err().to_string();
        assert!(refused.contains("FOREIGN KEY"), "{refused}");

        assert_eq!(state.put_unread(7, 100).unwrap(), Some(100));
        put_in(&state, "/p/app", 7);
        assert_eq!(state.unread_at(7).unwrap(), Some(100), "the session was saved again");
        assert_eq!(state.delete_session(7).unwrap(), Some(100));
        assert_eq!(state.delete_session(8).unwrap(), None, "it was read");
        assert_eq!(state.put_unread(7, 200).unwrap(), None, "deleted meanwhile");
        assert!(state.unread_sessions().unwrap().is_empty());
    }

    #[test]
    fn unread_sessions_outlive_the_daemon_until_seen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("piton.db");
        let state = State::open(&path).unwrap();
        for key in [7, 8] {
            put_in(&state, "/p/app", key);
        }
        assert_eq!(state.put_unread(7, 100).unwrap(), Some(100));
        assert_eq!(state.put_unread(7, 100).unwrap(), Some(101), "in the same millisecond");
        assert_eq!(state.put_unread(7, 90).unwrap(), Some(102), "the clock went back");
        assert_eq!(state.put_unread(8, 50).unwrap(), Some(50));
        drop(state);
        let state = State::open(&path).unwrap();
        assert_eq!(state.unread_sessions().unwrap(), [7, 8]);
        assert_eq!(state.unread_at(7).unwrap(), Some(102));
        assert_eq!(state.take_unread(7).unwrap(), Some(102), "the newest");
        assert_eq!(state.take_unread(7).unwrap(), None);
        assert_eq!(state.unread_sessions().unwrap(), [8]);
    }
}
