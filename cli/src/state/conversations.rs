//! The pi files sessions work on (`conversations`), each a row with the session that has it or last had it. Which one a
//! session is on now is `sessions.conversation`: two sessions can be on one file, when an extension switched one of them
//! there inside pi, and it's still one conversation.
//!
//! One in a chat's chain is the chat's too (`chats.rs`), whatever its sessions do: its place and its times are the chain's, so
//! nothing here changes those, and it stays when its session is deleted.
//!
//! What a session left stays its own until another session takes it up. To History it's a file no session has.
//!
//! A row has the path as pi named it, and the records of the sessions on it read it from there. When pi's folder is reached
//! through a link, the same file can be named another way later. What was left is found and renamed then. While another
//! session is on it, its path stays, and the second name gets a row of its own: no session's file changes under it.

use std::path::Path;

use rusqlite::{OptionalExtension, params};

use super::{StateError, db::State, projects::HOST};
use crate::{chat::ChatId, session::SessionKey};

/// A `conversations` row's number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConversationId(pub(super) i64);

impl State {
    /// Puts session `key`, which is saved, on pi's `file`, and closes the conversation it was on. The file becomes the
    /// session's unless the one that has it is still on it.
    pub(super) fn enter_conversation(&self, key: SessionKey, file: &Path, at: u64) -> Result<(), StateError> {
        let left = self.current_conversation(key)?;
        let entered = self.conversation_at(key, file, at)?;
        if left == Some(entered) {
            return Ok(());
        }
        self.sql(self.conn().execute(
            "UPDATE sessions SET conversation = ?2 WHERE id = ?1",
            params![key as i64, entered.0],
        ))?;
        self.sql(self.conn().execute(
            "UPDATE conversations SET ended_at = NULL WHERE id = ?1 AND chat IS NULL",
            params![entered.0],
        ))?;
        match left {
            Some(left) => self.leave_conversation(key, left, at),
            None => Ok(()),
        }
    }

    /// The conversation session `key` is on.
    fn current_conversation(&self, key: SessionKey) -> Result<Option<ConversationId>, StateError> {
        let current = self.conn().query_row(
            "SELECT conversation FROM sessions WHERE id = ?1",
            params![key as i64],
            |row| row.get::<_, Option<i64>>(0),
        );
        self.sql(current.optional())
            .map(|current| current.flatten().map(ConversationId))
    }

    /// The conversation whose file pi named `file`.
    fn conversation_named(&self, file: &Path) -> Result<Option<ConversationId>, StateError> {
        let named = self.conn().query_row(
            &format!("SELECT id FROM conversations WHERE machine = {HOST} AND path = ?1"),
            params![file.to_string_lossy()],
            |row| row.get(0).map(ConversationId),
        );
        self.sql(named.optional())
    }

    /// The conversations in `file`, whatever pi named it. None when the file isn't there.
    pub fn conversations_in(&self, file: &Path) -> Result<Vec<ConversationId>, StateError> {
        let (Some(name), Ok(itself)) = (file.file_name(), std::fs::canonicalize(file)) else {
            return Ok(Vec::new());
        };
        let same_name = self
            .conn()
            .prepare(&format!(
                "SELECT id, path FROM conversations WHERE machine = {HOST} AND substr(path, -length(?1)) = ?1"
            ))
            .and_then(|mut statement| {
                statement
                    .query_map(params![format!("/{}", name.to_string_lossy())], |row| {
                        Ok((ConversationId(row.get(0)?), row.get::<_, String>(1)?))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()
            });
        Ok(self
            .sql(same_name)?
            .into_iter()
            .filter(|(_, path)| std::fs::canonicalize(path).is_ok_and(|path| path == itself))
            .map(|(conversation, _)| conversation)
            .collect())
    }

    /// The conversation in `file` under another name, when no session but `key` is on it: it has that name from now on.
    fn renamed_conversation(&self, key: SessionKey, file: &Path) -> Result<Option<ConversationId>, StateError> {
        for conversation in self.conversations_in(file)? {
            if self.other_session_on(conversation, key)?.is_none() {
                self.sql(self.conn().execute(
                    "UPDATE conversations SET path = ?2 WHERE id = ?1",
                    params![conversation.0, file.to_string_lossy()],
                ))?;
                return Ok(Some(conversation));
            }
        }
        Ok(None)
    }

    /// The conversation in `file` for session `key` to be on: its own, made now for a new file, or another session's that
    /// is still on it.
    fn conversation_at(&self, key: SessionKey, file: &Path, at: u64) -> Result<ConversationId, StateError> {
        let kept = match self.conversation_named(file)? {
            Some(named) => Some(named),
            None => self.renamed_conversation(key, file)?,
        };
        match kept {
            Some(conversation) => {
                let (has, still_on_it) = self.sql(self.conn().query_row(
                    "SELECT c.session, s.conversation IS c.id FROM conversations c LEFT JOIN sessions s ON s.id = c.session \
                     WHERE c.id = ?1",
                    params![conversation.0],
                    |row| Ok((row.get::<_, Option<i64>>(0)?.map(|has| has as SessionKey), row.get::<_, bool>(1)?)),
                ))?;
                if has != Some(key) && !still_on_it {
                    self.give_conversation(conversation, key)?;
                }
                Ok(conversation)
            }
            None => self.add_conversation(key, file, at),
        }
    }

    /// A row for the new `file` of session `key`.
    fn add_conversation(&self, key: SessionKey, file: &Path, at: u64) -> Result<ConversationId, StateError> {
        let added = self.conn().execute(
            &format!(
                "INSERT INTO conversations (session, position, machine, path, started_at) \
                 VALUES (?1, {NEXT_POSITION}, {HOST}, ?2, ?3)"
            ),
            params![key as i64, file.to_string_lossy(), at as i64],
        );
        self.sql(added)?;
        Ok(ConversationId(self.conn().last_insert_rowid()))
    }

    /// The conversation in `file`, for the chain of `chat`, which session `key` runs: whoever's it is, or made now. Refused when
    /// it's in another chat's.
    pub(super) fn conversation_for_chat(
        &self,
        chat: ChatId,
        key: Option<SessionKey>,
        file: &Path,
        at: u64,
    ) -> Result<ConversationId, StateError> {
        if self.chats_of_file(file)?.iter().any(|other| *other != chat) {
            return Err(StateError::AnotherChats { file: file.into() });
        }
        let kept = match (self.conversation_named(file)?, key) {
            (Some(named), _) => Some(named),
            (None, Some(key)) => self.renamed_conversation(key, file)?,
            (None, None) => None,
        };
        match kept {
            Some(conversation) => Ok(conversation),
            None => match key {
                Some(key) => self.add_conversation(key, file, at),
                // It has a place in the chat from the start: a row is somebody's.
                None => {
                    let added = self.conn().execute(
                        &format!(
                            "INSERT INTO conversations (chat, position, machine, path, started_at) \
                             VALUES (?1, 0, {HOST}, ?2, ?3)"
                        ),
                        params![chat as i64, file.to_string_lossy(), at as i64],
                    );
                    self.sql(added)?;
                    Ok(ConversationId(self.conn().last_insert_rowid()))
                }
            },
        }
    }

    /// `conversation` isn't a chat's any more: it's its session's, as its last one. Without a session it's forgotten.
    pub(super) fn leave_to_session(&self, conversation: ConversationId) -> Result<(), StateError> {
        let session = self.conn().query_row(
            "SELECT session FROM conversations WHERE id = ?1",
            params![conversation.0],
            |row| row.get::<_, Option<i64>>(0),
        );
        let left = match self.sql(session)? {
            Some(session) => self.conn().execute(
                &format!(
                    "UPDATE conversations SET position = {NEXT_POSITION}, chat = NULL, reason = NULL, message_at = NULL, \
                     indexed = 0 WHERE id = ?2"
                ),
                params![session, conversation.0],
            ),
            None => self
                .conn()
                .execute("DELETE FROM conversations WHERE id = ?1", params![conversation.0]),
        };
        self.sql(left).map(drop)
    }

    /// Makes `conversation` session `key`'s, as its last one.
    fn give_conversation(&self, conversation: ConversationId, key: SessionKey) -> Result<(), StateError> {
        let given = self.conn().execute(
            &format!(
                "UPDATE conversations SET position = CASE WHEN chat IS NULL THEN {NEXT_POSITION} ELSE position END, \
                 session = ?1 WHERE id = ?2"
            ),
            params![key as i64, conversation.0],
        );
        self.sql(given).map(drop)
    }

    /// Session `key` isn't on `conversation` any more. One of its own ends, unless another session is on it: then it's
    /// that one's.
    fn leave_conversation(&self, key: SessionKey, conversation: ConversationId, at: u64) -> Result<(), StateError> {
        let own = self.conn().query_row(
            "SELECT session IS ?2 FROM conversations WHERE id = ?1",
            params![conversation.0, key as i64],
            |row| row.get::<_, bool>(0),
        );
        if !self.sql(own)? {
            return Ok(());
        }
        match self.other_session_on(conversation, key)? {
            Some(other) => self.give_conversation(conversation, other),
            None => {
                let ended = self.conn().execute(
                    "UPDATE conversations SET ended_at = ?2 WHERE id = ?1 AND chat IS NULL",
                    params![conversation.0, at as i64],
                );
                self.sql(ended).map(drop)
            }
        }
    }

    /// A session besides `key` that is on `conversation`.
    fn other_session_on(
        &self,
        conversation: ConversationId,
        key: SessionKey,
    ) -> Result<Option<SessionKey>, StateError> {
        let other = self.conn().query_row(
            "SELECT id FROM sessions WHERE conversation = ?1 AND id <> ?2 ORDER BY id LIMIT 1",
            params![conversation.0, key as i64],
            |row| row.get::<_, i64>(0),
        );
        self.sql(other.optional())
            .map(|other| other.map(|key| key as SessionKey))
    }

    /// Forgets session `key`'s conversations, for its deletion. One that another session is on becomes that one's, and a chat's
    /// stays the chat's.
    pub(super) fn delete_conversations(&self, key: SessionKey) -> Result<(), StateError> {
        self.sql(self.conn().execute(
            "UPDATE sessions SET conversation = NULL WHERE id = ?1",
            params![key as i64],
        ))?;
        let own = self
            .conn()
            .prepare("SELECT id FROM conversations WHERE session = ?1 ORDER BY position")
            .and_then(|mut statement| {
                statement
                    .query_map(params![key as i64], |row| row.get(0).map(ConversationId))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            });
        for conversation in self.sql(own)? {
            match self.other_session_on(conversation, key)? {
                Some(other) => self.give_conversation(conversation, other)?,
                None => {
                    for change in [
                        "UPDATE conversations SET session = NULL WHERE id = ?1 AND chat IS NOT NULL",
                        "DELETE FROM conversations WHERE id = ?1 AND chat IS NULL",
                    ] {
                        self.sql(self.conn().execute(change, params![conversation.0]))?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Forgets `conversations`, whose file was deleted. One a session is on, or a chat's, stays.
    pub fn forget_left(&self, conversations: &[ConversationId]) -> Result<(), StateError> {
        for conversation in conversations {
            self.sql(self.conn().execute(
                "DELETE FROM conversations WHERE id = ?1 AND chat IS NULL \
                 AND NOT EXISTS (SELECT 1 FROM sessions s WHERE s.conversation = conversations.id)",
                params![conversation.0],
            ))?;
        }
        Ok(())
    }
}

/// The position after session ?1's last conversation, in a statement.
const NEXT_POSITION: &str =
    "(SELECT ifnull(max(position) + 1, 0) FROM conversations WHERE session = ?1 AND chat IS NULL)";

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::session::{Lifecycle, Placement, Record};

    fn open(dir: &tempfile::TempDir) -> State {
        State::open(&dir.path().join("piton.db")).unwrap()
    }

    /// Session `key` at the source, stopped on `file`, last changed at `at`.
    fn on(key: SessionKey, file: &str, at: u64) -> Record {
        let lifecycle = Lifecycle::Stopped { file: file.into() };
        Record {
            updated_at: at,
            ..crate::state::sessions::tests::record(key, Placement::Source { lifecycle })
        }
    }

    /// Every conversation: its file, session, position, and when it started and ended.
    fn rows(state: &State) -> Vec<(String, i64, i64, i64, Option<i64>)> {
        state
            .conn()
            .prepare("SELECT path, session, position, started_at, ended_at FROM conversations ORDER BY path")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn row(
        file: &str,
        session: i64,
        position: i64,
        started: i64,
        ended: Option<i64>,
    ) -> (String, i64, i64, i64, Option<i64>) {
        (file.into(), session, position, started, ended)
    }

    fn files(state: &State) -> Vec<(SessionKey, PathBuf)> {
        let records = state.sessions().unwrap();
        records
            .iter()
            .map(|r| (r.key, r.placement.file().unwrap().clone()))
            .collect()
    }

    #[test]
    fn a_session_keeps_the_files_it_left() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        for (file, at) in [("/s/a", 1), ("/s/b", 2), ("/s/b", 3), ("/s/c", 4)] {
            state.put_session(&on(1, file, at)).unwrap();
        }
        let left = [
            row("/s/a", 1, 0, 1, Some(2)),
            row("/s/b", 1, 1, 2, Some(4)),
            row("/s/c", 1, 2, 4, None),
        ];
        assert_eq!(rows(&state), left);
        drop(state);
        let state = open(&dir);
        assert_eq!((rows(&state), files(&state)), (left.to_vec(), vec![(1, "/s/c".into())]));
        // Back on an earlier one: it's the same conversation, open again.
        state.put_session(&on(1, "/s/a", 5)).unwrap();
        assert_eq!(
            rows(&state),
            [
                row("/s/a", 1, 0, 1, None),
                row("/s/b", 1, 1, 2, Some(4)),
                row("/s/c", 1, 2, 4, Some(5))
            ]
        );
        // One it left is resumed from History as a session of its own, and another is deleted there. The current one stays.
        state.put_session(&on(2, "/s/c", 6)).unwrap();
        for file in ["/s/b", "/s/a", "/s/none"] {
            let named = state.conversation_named(Path::new(file)).unwrap();
            state.forget_left(named.as_slice()).unwrap();
        }
        assert_eq!(rows(&state), [row("/s/a", 1, 0, 1, None), row("/s/c", 2, 0, 4, None)]);
        state.delete_session(1).unwrap();
        assert_eq!(rows(&state), [row("/s/c", 2, 0, 4, None)]);
    }

    /// pi's folder is a link, and later its files are named by where they are.
    #[test]
    fn a_left_file_is_found_by_another_name_and_no_other_sessions_file_is_renamed() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let real = std::fs::canonicalize(dir.path()).unwrap().join("real");
        let link = dir.path().join("link");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let path = |folder: &Path, name: &str| folder.join(name).to_string_lossy().into_owned();
        for name in ["a", "b", "xa"] {
            std::fs::write(real.join(name), "").unwrap();
        }
        for (name, at) in [("xa", 1), ("a", 2), ("b", 3)] {
            state.put_session(&on(1, &path(&link, name), at)).unwrap();
        }
        // Taken up by its other name, it's the same one, and the record reads back as saved.
        let taken = on(2, &path(&real, "a"), 4);
        state.put_session(&taken).unwrap();
        assert_eq!(state.sessions().unwrap()[1], taken);
        let sessions = |state: &State| -> Vec<(String, i64)> {
            let name = |path: &str| path.rsplit('/').next().unwrap().to_string();
            let mut all: Vec<_> = rows(state).iter().map(|row| (name(&row.0), row.1)).collect();
            all.sort();
            all
        };
        assert_eq!(sessions(&state), [("a".into(), 2), ("b".into(), 1), ("xa".into(), 1)]);
        // Deleted by its other name.
        let left = real.join("xa");
        let found = state.conversations_in(&left).unwrap();
        std::fs::remove_file(&left).unwrap();
        state.forget_left(&found).unwrap();
        assert_eq!(sessions(&state), [("a".into(), 2), ("b".into(), 1)]);
        assert_eq!(state.conversations_in(&left).unwrap(), []);
        // Session 1 is on `b`. Session 3 switches there by its other name, is saved again, and leaves: over a restart, each
        // has the name it was saved with.
        let stays = (1, link.join("b"));
        let switched = on(3, &path(&real, "b"), 5);
        state.put_session(&switched).unwrap();
        state.put_session(&on(1, &path(&link, "b"), 6)).unwrap();
        state.put_session(&switched).unwrap();
        drop(state);
        let state = open(&dir);
        assert_eq!(files(&state), [stays.clone(), (2, real.join("a")), (3, real.join("b"))]);
        state.put_session(&on(3, "/s/c", 7)).unwrap();
        drop(state);
        let state = open(&dir);
        assert_eq!(files(&state)[0], stays);
        // Deleting the file by either name forgets what was left of it, and not the one a session is on.
        state
            .forget_left(&state.conversations_in(&real.join("b")).unwrap())
            .unwrap();
        assert_eq!(sessions(&state), [("a".into(), 2), ("b".into(), 1), ("c".into(), 3)]);
    }

    /// An extension switched session 2 onto session 1's file: both name it, whichever is saved, leaves, or goes.
    #[test]
    fn two_sessions_can_be_on_one_file() {
        let dir = tempfile::tempdir().unwrap();
        let both = |state: &State| assert_eq!(files(state), [(1, "/s/a".into()), (2, "/s/a".into())]);
        let shared = |dir: &tempfile::TempDir| {
            let state = open(dir);
            state.put_session(&on(1, "/s/a", 1)).unwrap();
            state.put_session(&on(2, "/s/b", 2)).unwrap();
            state.put_session(&on(2, "/s/a", 3)).unwrap();
            // Saving either again changes nothing.
            state.put_session(&on(1, "/s/a", 4)).unwrap();
            state.put_session(&on(2, "/s/a", 5)).unwrap();
            both(&state);
            assert_eq!(
                rows(&state),
                [row("/s/a", 1, 0, 1, None), row("/s/b", 2, 0, 2, Some(3))]
            );
            state
        };
        drop(shared(&dir));
        let state = open(&dir);
        both(&state);
        // The one that has it leaves: it goes on as the other's.
        state.put_session(&on(1, "/s/c", 6)).unwrap();
        assert_eq!(
            rows(&state),
            [
                row("/s/a", 2, 1, 1, None),
                row("/s/b", 2, 0, 2, Some(3)),
                row("/s/c", 1, 1, 6, None)
            ]
        );
        // The same when it's deleted; and when the other one is, nothing happens to it.
        let dir = tempfile::tempdir().unwrap();
        let state = shared(&dir);
        state.delete_session(1).unwrap();
        assert_eq!(files(&state), [(2, "/s/a".into())]);
        assert_eq!(
            rows(&state),
            [row("/s/a", 2, 1, 1, None), row("/s/b", 2, 0, 2, Some(3))]
        );
        let dir = tempfile::tempdir().unwrap();
        let state = shared(&dir);
        state.delete_session(2).unwrap();
        assert_eq!(files(&state), [(1, "/s/a".into())]);
        assert_eq!(rows(&state), [row("/s/a", 1, 0, 1, None)]);
    }
}
