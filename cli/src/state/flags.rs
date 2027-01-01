//! The sessions the user flagged (`session_flags`, `crate::session::flag`): each with its kind's key and its note, kept
//! until they clear it. A row says who set it (`by`). Setting, clearing, and listing concern the user's alone: an agent's
//! has a place beside it, and nothing makes one yet.

use std::collections::BTreeMap;

use rusqlite::params;

use super::{StateError, db::State, sqlite};
use crate::session::{
    SessionKey,
    flag::{FlagKey, KeptFlag, Note},
};

impl State {
    /// The user flags `session` at `now` (Unix ms), replacing the flag they gave it. `false` when there's no such session
    /// any more.
    pub fn put_flag(&self, session: SessionKey, flag: &KeptFlag, now: u64) -> Result<bool, StateError> {
        self.conn()
            .execute(
                "INSERT INTO session_flags (session, by, kind, note, at) \
                 SELECT id, 'user', ?2, ?3, ?4 FROM sessions WHERE id = ?1 \
                 ON CONFLICT (session, by) DO UPDATE SET kind = ?2, note = ?3, at = ?4",
                params![
                    session as i64,
                    flag.kind.as_str(),
                    flag.note.as_ref().map(Note::as_str),
                    now as i64
                ],
            )
            .map(|kept| kept > 0)
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Clears the user's flag on `session`, if it has one.
    pub fn clear_flag(&self, session: SessionKey) -> Result<(), StateError> {
        self.conn()
            .execute(
                "DELETE FROM session_flags WHERE session = ?1 AND by = 'user'",
                params![session as i64],
            )
            .map(drop)
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Every flag of `kind`, whoever set it, becomes one of `with`, its note kept, or is cleared without one.
    pub fn replace_flag(&self, kind: &FlagKey, with: Option<&FlagKey>) -> Result<(), StateError> {
        let changed = match with {
            Some(with) => self.conn().execute(
                "UPDATE session_flags SET kind = ?2 WHERE kind = ?1",
                params![kind.as_str(), with.as_str()],
            ),
            None => self
                .conn()
                .execute("DELETE FROM session_flags WHERE kind = ?1", params![kind.as_str()]),
        };
        changed.map(drop).map_err(|source| sqlite(self.path(), source))
    }

    /// `from`'s flag is `to`'s from now on, in place of its own: `to` runs the chat `from` ran. It stays when there's no
    /// `to` any more.
    pub fn move_flag(&self, from: SessionKey, to: SessionKey) -> Result<(), StateError> {
        self.conn()
            .execute(
                "UPDATE OR REPLACE session_flags SET session = ?2 \
                 WHERE session = ?1 AND EXISTS (SELECT 1 FROM sessions WHERE id = ?2)",
                params![from as i64, to as i64],
            )
            .map(drop)
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Every session the user flagged.
    pub fn flags(&self) -> Result<BTreeMap<SessionKey, KeptFlag>, StateError> {
        let rows: Vec<(i64, String, Option<String>)> = self
            .conn()
            .prepare("SELECT session, kind, note FROM session_flags WHERE by = 'user'")
            .and_then(|mut s| {
                s.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                    .and_then(Iterator::collect)
            })
            .map_err(|source| sqlite(self.path(), source))?;
        let encoding = |reason: String| StateError::Encoding {
            path: self.path().to_path_buf(),
            reason,
        };
        rows.into_iter()
            .map(|(session, kind, note)| {
                let flag = KeptFlag {
                    kind: FlagKey::try_from(kind).map_err(encoding)?,
                    note: match note {
                        Some(note) => Note::of(&note).map_err(|e| encoding(e.to_string()))?,
                        None => None,
                    },
                };
                Ok((session as SessionKey, flag))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::sessions::tests::put_in;

    fn flag(kind: &str, note: &str) -> KeptFlag {
        KeptFlag {
            kind: FlagKey::try_from(kind.to_string()).unwrap(),
            note: Note::of(note).unwrap(),
        }
    }

    /// A database with `sessions`.
    fn with_sessions(path: &std::path::Path, sessions: &[SessionKey]) -> State {
        let state = State::open(path).unwrap();
        for key in sessions {
            put_in(&state, "/p/app", *key);
        }
        state
    }

    #[test]
    fn a_chat_s_flag_replaces_its_next_session_s() {
        let dir = tempfile::tempdir().unwrap();
        let state = with_sessions(&dir.path().join("piton.db"), &[7, 8]);
        state.put_flag(7, &flag("on_hold", "the chat's"), 1).unwrap();
        state.put_flag(8, &flag("monitoring", "its own"), 2).unwrap();
        state.move_flag(7, 8).unwrap();
        let chats = BTreeMap::from([(8, flag("on_hold", "the chat's"))]);
        assert_eq!(state.flags().unwrap(), chats);
        // One without a flag leaves the other's.
        state.move_flag(7, 8).unwrap();
        assert_eq!(state.flags().unwrap(), chats);
    }

    #[test]
    fn saving_a_session_again_keeps_its_flag() {
        let dir = tempfile::tempdir().unwrap();
        let state = with_sessions(&dir.path().join("piton.db"), &[7]);
        state.put_flag(7, &flag("on_hold", "later"), 1).unwrap();
        put_in(&state, "/p/app", 7);
        assert_eq!(state.flags().unwrap(), BTreeMap::from([(7, flag("on_hold", "later"))]));
    }

    #[test]
    fn nothing_is_kept_for_a_session_that_isn_t_there() {
        let dir = tempfile::tempdir().unwrap();
        let state = with_sessions(&dir.path().join("piton.db"), &[7, 8]);
        let insert = |session: i64, by: &str| {
            state.conn().execute(
                "INSERT INTO session_flags (session, by, kind, at) VALUES (?1, ?2, 'on_hold', 1)",
                params![session, by],
            )
        };
        let refused = insert(99, "user").unwrap_err().to_string();
        assert!(refused.contains("FOREIGN KEY"), "{refused}");
        assert!(insert(7, "piton").unwrap_err().to_string().contains("CHECK"));

        assert!(state.put_flag(7, &flag("on_hold", "later"), 1).unwrap());
        assert!(
            state.put_flag(7, &flag("on_hold", "later"), 1).unwrap(),
            "the same again"
        );
        // Both deleted while the user flags one, and while a chat moves to the other.
        state.delete_session(8).unwrap();
        assert!(!state.put_flag(8, &flag("on_hold", ""), 2).unwrap());
        state.move_flag(7, 8).unwrap();
        assert_eq!(state.flags().unwrap(), BTreeMap::from([(7, flag("on_hold", "later"))]));
    }

    /// Nothing writes an agent's flag yet, so the test does.
    #[test]
    fn an_agent_s_flag_is_apart_from_the_user_s() {
        let dir = tempfile::tempdir().unwrap();
        let state = with_sessions(&dir.path().join("piton.db"), &[7, 8]);
        let statement =
            "INSERT INTO session_flags (session, by, kind, note, at) VALUES (7, 'agent', 'needs_review', 'done', 1)";
        state.conn().execute(statement, []).unwrap();
        let agents = || -> Vec<(i64, String, String, i64)> {
            let mut rows = state
                .conn()
                .prepare("SELECT session, kind, note, at FROM session_flags WHERE by = 'agent'")
                .unwrap();
            rows.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        let untouched = agents();
        assert!(state.flags().unwrap().is_empty());
        state.put_flag(7, &flag("on_hold", "mine"), 2).unwrap();
        assert_eq!(state.flags().unwrap(), BTreeMap::from([(7, flag("on_hold", "mine"))]));
        state.clear_flag(7).unwrap();
        assert_eq!(agents(), untouched);
        // Both go on with a chat, and go with their session.
        state.put_flag(7, &flag("on_hold", "mine"), 3).unwrap();
        state.move_flag(7, 8).unwrap();
        assert_eq!(state.flags().unwrap(), BTreeMap::from([(8, flag("on_hold", "mine"))]));
        assert_eq!(agents(), [(8, "needs_review".into(), "done".into(), 1)]);
        state.delete_session(8).unwrap();
        assert!(agents().is_empty());
    }

    #[test]
    fn a_flag_outlives_the_daemon_until_it_s_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("piton.db");
        let state = with_sessions(&path, &[3, 7, 8, 9]);
        state.put_flag(7, &flag("monitoring", "later"), 1).unwrap();
        state.put_flag(8, &flag("on_hold", ""), 1).unwrap();
        // Edited.
        state.put_flag(7, &flag("on_hold", "then\nmerge"), 2).unwrap();
        drop(state);
        let state = State::open(&path).unwrap();
        assert_eq!(
            state.flags().unwrap(),
            BTreeMap::from([(7, flag("on_hold", "then\nmerge")), (8, flag("on_hold", ""))])
        );
        state.clear_flag(8).unwrap();
        state.clear_flag(8).unwrap();
        // The chat 7 ran gets another session.
        state.move_flag(7, 9).unwrap();
        state.move_flag(1, 2).unwrap();
        assert_eq!(
            state.flags().unwrap(),
            BTreeMap::from([(9, flag("on_hold", "then\nmerge"))])
        );
        // Its kind goes, and its sessions with it to another, then to none.
        let (hold, later) = (flag("on_hold", "").kind, flag("later", "").kind);
        state.replace_flag(&hold, Some(&later)).unwrap();
        state.replace_flag(&hold, None).unwrap();
        assert_eq!(
            state.flags().unwrap(),
            BTreeMap::from([(9, flag("later", "then\nmerge"))])
        );
        // A deleted session's goes with it.
        state.delete_session(9).unwrap();
        assert!(state.flags().unwrap().is_empty());
        state.put_flag(3, &flag("later", ""), 3).unwrap();
        state.replace_flag(&later, None).unwrap();
        assert!(state.flags().unwrap().is_empty());
    }
}
