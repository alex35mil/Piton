//! The sessions the user flagged (`session_flags`, `crate::session::flag`): each with its kind's key and its note, kept
//! until they clear it.

use std::collections::BTreeMap;

use rusqlite::params;

use super::{StateError, db::State, sqlite};
use crate::session::{
    SessionKey,
    flag::{FlagKey, KeptFlag, Note},
};

impl State {
    /// Flags `session` at `now` (Unix ms), replacing the flag it has.
    pub fn put_flag(&self, session: SessionKey, flag: &KeptFlag, now: u64) -> Result<(), StateError> {
        self.conn()
            .execute(
                "INSERT INTO session_flags (session, kind, note, at) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT (session) DO UPDATE SET kind = ?2, note = ?3, at = ?4",
                params![
                    session as i64,
                    flag.kind.as_str(),
                    flag.note.as_ref().map(Note::as_str),
                    now as i64
                ],
            )
            .map(drop)
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Clears `session`'s flag, if it has one.
    pub fn clear_flag(&self, session: SessionKey) -> Result<(), StateError> {
        self.conn()
            .execute("DELETE FROM session_flags WHERE session = ?1", params![session as i64])
            .map(drop)
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Every flag of `kind` becomes one of `with`, its note kept, or is cleared without one.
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

    /// `from`'s flag is `to`'s from now on: `to` runs the chat `from` ran.
    pub fn move_flag(&self, from: SessionKey, to: SessionKey) -> Result<(), StateError> {
        self.conn()
            .execute(
                "UPDATE OR REPLACE session_flags SET session = ?2 WHERE session = ?1",
                params![from as i64, to as i64],
            )
            .map(drop)
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Every flagged session.
    pub fn flags(&self) -> Result<BTreeMap<SessionKey, KeptFlag>, StateError> {
        let rows: Vec<(i64, String, Option<String>)> = self
            .conn()
            .prepare("SELECT session, kind, note FROM session_flags")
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

    fn flag(kind: &str, note: &str) -> KeptFlag {
        KeptFlag {
            kind: FlagKey::try_from(kind.to_string()).unwrap(),
            note: Note::of(note).unwrap(),
        }
    }

    #[test]
    fn a_flag_outlives_the_daemon_until_it_s_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("piton.db");
        let state = State::open(&path).unwrap();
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
