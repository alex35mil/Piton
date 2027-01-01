//! Chats in the state database: each chat by its scope with the session that runs it and where it is (`chats`), its
//! chain of pi files (`chat_links`), and the archive's full-text index of finished files' turns (`chat_archive`, FTS5).
//! Rows decode into `crate::chat`'s types at this boundary.

use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, params};

use super::{StateError, db::State, sqlite};
use crate::{
    chat::{ChainLink, Chat, ChatId, ChatScope, Place, Rotation, archive::Turn, models::ChatModels},
    messages::events::Subscriptions,
    relations::ParentKind,
    session::SessionKey,
};

/// One hit of an archive search.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Hit {
    pub file: PathBuf,
    pub turn: u32,
    /// The turn's time, Unix milliseconds.
    pub at: u64,
    pub snippet: String,
}

/// A `chats` row as stored, without its chain.
struct ChatRow {
    scope: String,
    created_at: i64,
    session: Option<i64>,
    retired_at: Option<i64>,
    gates: Option<String>,
    models: Option<String>,
    parent_kind: Option<String>,
}

impl State {
    /// The chat for `scope`, saved now when there's none yet.
    pub fn chat_for(&self, scope: &ChatScope, now: u64) -> Result<Chat, StateError> {
        let key = scope.key();
        let found: Option<i64> = self
            .conn()
            .query_row("SELECT id FROM chats WHERE scope_key = ?1", params![key], |row| {
                row.get(0)
            })
            .optional()
            .map_err(|source| sqlite(self.path(), source))?;
        let id = match found {
            Some(id) => id,
            None => {
                let scope_json = serde_json::to_string(scope).map_err(|e| self.chat_encoding(e.to_string()))?;
                self.conn()
                    .execute(
                        "INSERT INTO chats (scope_key, scope, created_at) VALUES (?1, ?2, ?3)",
                        params![key, scope_json, now as i64],
                    )
                    .map_err(|source| sqlite(self.path(), source))?;
                self.conn().last_insert_rowid()
            }
        };
        self.chat(id as ChatId)?
            .ok_or_else(|| self.chat_encoding(format!("chat {id} vanished")))
    }

    /// Whether `scope`'s chat has had a message: a link of its chain has one.
    pub fn chat_used(&self, scope: &ChatScope) -> Result<bool, StateError> {
        self.conn()
            .query_row(
                "SELECT 1 FROM chat_links JOIN chats ON chats.id = chat_links.chat \
                 WHERE chats.scope_key = ?1 AND chat_links.last_message_at IS NOT NULL LIMIT 1",
                params![scope.key()],
                |_| Ok(()),
            )
            .optional()
            .map(|found| found.is_some())
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Whether `scope` has a chat saved.
    pub fn chat_known(&self, scope: &ChatScope) -> Result<bool, StateError> {
        self.conn()
            .query_row("SELECT 1 FROM chats WHERE scope_key = ?1", params![scope.key()], |_| {
                Ok(())
            })
            .optional()
            .map(|found| found.is_some())
            .map_err(|source| sqlite(self.path(), source))
    }

    /// The chat `id`, with its chain.
    pub fn chat(&self, id: ChatId) -> Result<Option<Chat>, StateError> {
        let row: Option<ChatRow> = self
            .conn()
            .query_row(
                "SELECT scope, created_at, session, retired_at, gates, models, parent_kind FROM chats WHERE id = ?1",
                params![id as i64],
                |row| {
                    Ok(ChatRow {
                        scope: row.get(0)?,
                        created_at: row.get(1)?,
                        session: row.get(2)?,
                        retired_at: row.get(3)?,
                        gates: row.get(4)?,
                        models: row.get(5)?,
                        parent_kind: row.get(6)?,
                    })
                },
            )
            .optional()
            .map_err(|source| sqlite(self.path(), source))?;
        let Some(ChatRow {
            scope,
            created_at,
            session,
            retired_at,
            gates,
            models,
            parent_kind,
        }) = row
        else {
            return Ok(None);
        };
        let gates = gates
            .map(|gates| serde_json::from_str(&gates))
            .transpose()
            .map_err(|e| self.chat_encoding(format!("chat gates: {e}")))?;
        let parent_kind = parent_kind
            .map(|kind| serde_json::from_str(&kind))
            .transpose()
            .map_err(|e| self.chat_encoding(format!("chat parent kind: {e}")))?;
        // Only a chat's own choice is stored: none is the default, followed.
        let models = match models {
            None => ChatModels::Default,
            Some(own) => ChatModels::Own {
                choice: serde_json::from_str(&own).map_err(|e| self.chat_encoding(format!("chat models: {e}")))?,
            },
        };
        Ok(Some(Chat {
            id,
            scope: serde_json::from_str(&scope).map_err(|e| self.chat_encoding(format!("chat scope: {e}")))?,
            created_at: created_at as u64,
            session: session.map(|key| key as SessionKey),
            chain: self.chain(id)?,
            place: match retired_at {
                None => Place::Listed,
                Some(since) => Place::InHistory { since: since as u64 },
            },
            parent_kind,
            gates,
            models,
        }))
    }

    /// Sets chat `chat`'s models (its own, or following the default), leaving the rest alone.
    pub fn set_chat_models(&self, chat: ChatId, models: &ChatModels) -> Result<(), StateError> {
        let json = match models {
            ChatModels::Default => None,
            ChatModels::Own { choice } => {
                Some(serde_json::to_string(choice).map_err(|e| self.chat_encoding(e.to_string()))?)
            }
        };
        self.conn()
            .execute("UPDATE chats SET models = ?2 WHERE id = ?1", params![chat as i64, json])
            .map_err(|source| sqlite(self.path(), source))?;
        Ok(())
    }

    /// Keeps `kind` as what the parent of chat `chat` is, leaving the rest alone.
    pub fn set_chat_parent_kind(&self, chat: ChatId, kind: ParentKind) -> Result<(), StateError> {
        let json = serde_json::to_string(&kind).map_err(|e| self.chat_encoding(e.to_string()))?;
        self.conn()
            .execute(
                "UPDATE chats SET parent_kind = ?2 WHERE id = ?1",
                params![chat as i64, json],
            )
            .map_err(|source| sqlite(self.path(), source))?;
        Ok(())
    }

    /// Sets the gates the user chose for chat `chat`, leaving the rest alone.
    pub fn set_chat_gates(&self, chat: ChatId, gates: crate::session::gates::Gates) -> Result<(), StateError> {
        let json = serde_json::to_string(&gates).map_err(|e| self.chat_encoding(e.to_string()))?;
        self.conn()
            .execute("UPDATE chats SET gates = ?2 WHERE id = ?1", params![chat as i64, json])
            .map_err(|source| sqlite(self.path(), source))?;
        Ok(())
    }

    /// Puts the user's `changes` over the chat's gates as they're kept now, or over `default` while it has none of its own:
    /// the gates from now on, or `None` without such a chat. Read and written in one call, so two changes at once both hold.
    pub fn change_chat_gates(
        &self,
        chat: ChatId,
        changes: crate::session::gates::GateChanges,
        default: crate::session::gates::Gates,
    ) -> Result<Option<crate::session::gates::Gates>, StateError> {
        let Some(kept) = self.chat(chat)? else {
            return Ok(None);
        };
        let gates = kept.gates.unwrap_or(default).with(changes);
        self.set_chat_gates(chat, gates)?;
        Ok(Some(gates))
    }

    /// Records that chat `by`'s agent started chat `chat` (a parent's chat it started for the user), unless another
    /// chat did first: `chat`'s messages to its parent go to `by` when its item has no parent of its own.
    pub fn set_chat_started_by(&self, chat: ChatId, by: ChatId) -> Result<(), StateError> {
        self.conn()
            .execute(
                "UPDATE chats SET started_by = ?2 WHERE id = ?1 AND started_by IS NULL",
                params![chat as i64, by as i64],
            )
            .map_err(|source| sqlite(self.path(), source))?;
        Ok(())
    }

    /// The child events chat `chat` subscribed to; none until its agent subscribes.
    pub fn chat_subscriptions(&self, chat: ChatId) -> Result<Subscriptions, StateError> {
        let json: Option<String> = self
            .conn()
            .query_row(
                "SELECT child_events FROM chats WHERE id = ?1",
                params![chat as i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(|source| sqlite(self.path(), source))?
            .flatten();
        json.map(|json| serde_json::from_str(&json))
            .transpose()
            .map(Option::unwrap_or_default)
            .map_err(|e| self.chat_encoding(format!("chat child events: {e}")))
    }

    /// Sets the child events chat `chat` subscribed to, leaving the rest alone.
    pub fn set_chat_subscriptions(&self, chat: ChatId, subscriptions: &Subscriptions) -> Result<(), StateError> {
        let json = serde_json::to_string(subscriptions).map_err(|e| self.chat_encoding(e.to_string()))?;
        self.conn()
            .execute(
                "UPDATE chats SET child_events = ?2 WHERE id = ?1",
                params![chat as i64, json],
            )
            .map_err(|source| sqlite(self.path(), source))?;
        Ok(())
    }

    /// The chat whose agent started chat `chat`, when one did.
    pub fn chat_started_by(&self, chat: ChatId) -> Result<Option<ChatId>, StateError> {
        self.conn()
            .query_row(
                "SELECT started_by FROM chats WHERE id = ?1",
                params![chat as i64],
                |row| row.get::<_, Option<i64>>(0),
            )
            .optional()
            .map(|found| found.flatten().map(|by| by as ChatId))
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Every chat.
    pub fn chats(&self) -> Result<Vec<Chat>, StateError> {
        let ids: Vec<i64> = self
            .conn()
            .prepare("SELECT id FROM chats ORDER BY id")
            .and_then(|mut s| s.query_map([], |row| row.get(0)).and_then(Iterator::collect))
            .map_err(|source| sqlite(self.path(), source))?;
        ids.into_iter()
            .filter_map(|id| self.chat(id as ChatId).transpose())
            .collect()
    }

    fn chain(&self, chat: ChatId) -> Result<Vec<ChainLink>, StateError> {
        self.conn()
            .prepare(
                "SELECT file, started_at, last_message_at, ended_at, indexed, reason FROM chat_links WHERE chat = ?1 \
                 ORDER BY position",
            )
            .and_then(|mut s| {
                s.query_map(params![chat as i64], |row| {
                    Ok(ChainLink {
                        file: PathBuf::from(row.get::<_, String>(0)?),
                        started_at: row.get::<_, i64>(1)? as u64,
                        last_message_at: row.get::<_, Option<i64>>(2)?.map(|t| t as u64),
                        ended_at: row.get::<_, Option<i64>>(3)?.map(|t| t as u64),
                        indexed: row.get(4)?,
                        // A name this version doesn't know reads as no reason.
                        reason: row.get::<_, Option<String>>(5)?.as_deref().and_then(Rotation::parse),
                    })
                })
                .and_then(Iterator::collect)
            })
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Saves `chat`'s session and its whole chain, replacing what was saved.
    pub fn put_chat(&self, chat: &Chat) -> Result<(), StateError> {
        let conn = self.conn();
        let saved = (|| {
            let retired_at = match chat.place {
                Place::Listed => None,
                Place::InHistory { since } => Some(since as i64),
            };
            conn.execute(
                "UPDATE chats SET session = ?2, retired_at = ?3 WHERE id = ?1",
                params![chat.id as i64, chat.session.map(|k| k as i64), retired_at],
            )?;
            conn.execute("DELETE FROM chat_links WHERE chat = ?1", params![chat.id as i64])?;
            for (position, link) in chat.chain.iter().enumerate() {
                conn.execute(
                    "INSERT INTO chat_links (chat, position, file, started_at, last_message_at, ended_at, indexed, \
                     reason) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        chat.id as i64,
                        position as i64,
                        link.file.to_string_lossy(),
                        link.started_at as i64,
                        link.last_message_at.map(|t| t as i64),
                        link.ended_at.map(|t| t as i64),
                        link.indexed,
                        link.reason.map(Rotation::as_str),
                    ],
                )?;
            }
            Ok(())
        })();
        saved.map_err(|source| sqlite(self.path(), source))
    }

    /// Removes chat `chat` for good: its row, its chain, and its archive's turns. Its pi files and memory are the
    /// caller's to remove.
    pub fn delete_chat(&self, chat: ChatId) -> Result<(), StateError> {
        let conn = self.conn();
        let deleted = (|| {
            conn.execute("DELETE FROM chat_archive WHERE chat = ?1", params![chat as i64])?;
            conn.execute("DELETE FROM chat_links WHERE chat = ?1", params![chat as i64])?;
            conn.execute("DELETE FROM chats WHERE id = ?1", params![chat as i64])?;
            Ok(())
        })();
        deleted.map_err(|source| sqlite(self.path(), source))
    }

    /// Sets the session that runs chat `chat`, leaving its chain alone.
    pub fn set_chat_session(&self, chat: ChatId, session: SessionKey) -> Result<(), StateError> {
        self.conn()
            .execute(
                "UPDATE chats SET session = ?2 WHERE id = ?1",
                params![chat as i64, session as i64],
            )
            .map_err(|source| sqlite(self.path(), source))?;
        Ok(())
    }

    /// The chat whose chain has `file`, if any.
    pub fn chat_with_file(&self, file: &Path) -> Result<Option<ChatId>, StateError> {
        self.conn()
            .query_row(
                "SELECT chat FROM chat_links WHERE file = ?1 LIMIT 1",
                params![file.to_string_lossy()],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map(|chat| chat.map(|c| c as ChatId))
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Every pi file of every chat's chain: they're the chats', never a project's History.
    pub fn chat_files(&self) -> Result<std::collections::HashSet<PathBuf>, StateError> {
        self.conn()
            .prepare("SELECT file FROM chat_links")
            .and_then(|mut s| {
                s.query_map([], |row| row.get::<_, String>(0).map(PathBuf::from))
                    .and_then(Iterator::collect)
            })
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Every pi file of every chat's chain, with its chat.
    pub fn chats_files(&self) -> Result<Vec<(ChatId, PathBuf)>, StateError> {
        let files = self
            .conn()
            .prepare("SELECT chat, file FROM chat_links")
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| {
                        Ok((row.get::<_, i64>(0)? as ChatId, PathBuf::from(row.get::<_, String>(1)?)))
                    })?
                    .collect()
            });
        self.sql(files)
    }

    /// Puts `turns` of `chat`'s `file` in the archive (replacing what it had of the file) and marks the link indexed.
    pub fn archive_turns(&self, chat: ChatId, file: &Path, turns: &[Turn]) -> Result<(), StateError> {
        let conn = self.conn();
        let file_text = file.to_string_lossy();
        let saved = (|| {
            conn.execute(
                "DELETE FROM chat_archive WHERE chat = ?1 AND file = ?2",
                params![chat as i64, file_text],
            )?;
            for turn in turns {
                conn.execute(
                    "INSERT INTO chat_archive (text, chat, file, turn, at) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![turn.text(), chat as i64, file_text, turn.turn as i64, turn.at as i64],
                )?;
            }
            conn.execute(
                "UPDATE chat_links SET indexed = 1 WHERE chat = ?1 AND file = ?2",
                params![chat as i64, file_text],
            )?;
            Ok(())
        })();
        saved.map_err(|source| sqlite(self.path(), source))
    }

    /// The archive's best `hits` turns of `chat` for `query` (each word a term; the query's own syntax never applies),
    /// between `after` and `before` (Unix milliseconds) when given, each with a snippet of about `max_chars`.
    pub fn search_archive(
        &self,
        chat: ChatId,
        query: &str,
        after: Option<u64>,
        before: Option<u64>,
        hits: u32,
        max_chars: u32,
    ) -> Result<Vec<Hit>, StateError> {
        let terms: Vec<String> = query
            .split_whitespace()
            .map(|word| format!("\"{}\"", word.replace('"', "\"\"")))
            .collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        // `snippet` counts tokens, not characters: a word is about six.
        let tokens = (max_chars / 6).clamp(4, 64) as i64;
        self.conn()
            .prepare(
                "SELECT file, turn, at, snippet(chat_archive, 0, '', '', '…', ?6) FROM chat_archive \
                 WHERE chat_archive MATCH ?1 AND chat = ?2 AND at >= ?3 AND at <= ?4 ORDER BY bm25(chat_archive) \
                 LIMIT ?5",
            )
            .and_then(|mut s| {
                s.query_map(
                    params![
                        terms.join(" OR "),
                        chat as i64,
                        after.unwrap_or(0) as i64,
                        before.map_or(i64::MAX, |b| b as i64),
                        hits as i64,
                        tokens,
                    ],
                    |row| {
                        Ok(Hit {
                            file: PathBuf::from(row.get::<_, String>(0)?),
                            turn: row.get::<_, i64>(1)? as u32,
                            at: row.get::<_, i64>(2)? as u64,
                            snippet: row.get(3)?,
                        })
                    },
                )
                .and_then(Iterator::collect)
            })
            .map(|hits: Vec<Hit>| {
                hits.into_iter()
                    .map(|hit| Hit {
                        snippet: hit.snippet.chars().take(max_chars as usize).collect(),
                        ..hit
                    })
                    .collect()
            })
            .map_err(|source| sqlite(self.path(), source))
    }

    fn chat_encoding(&self, reason: String) -> StateError {
        StateError::Encoding {
            path: self.path().to_path_buf(),
            reason,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(turn: u32, at: u64, user: &str, assistant: &str) -> Turn {
        Turn {
            turn,
            at,
            user: user.into(),
            assistant: assistant.into(),
        }
    }

    #[test]
    fn a_chat_is_one_per_scope_and_keeps_its_chain() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        let mut chat = state.chat_for(&ChatScope::App, 1).unwrap();
        let again = state.chat_for(&ChatScope::App, 2).unwrap();
        assert_eq!((again.id, again.created_at), (chat.id, 1), "created once");
        let project = state.chat_for(&ChatScope::Project { project: "/p".into() }, 3).unwrap();
        assert_ne!(project.id, chat.id);
        assert!(state.chat_known(&ChatScope::App).unwrap());
        assert!(!state.chat_used(&ChatScope::App).unwrap(), "saved, never messaged");
        chat.session = Some(7);
        chat.file_changed(Path::new("/s/a.jsonl"), 10);
        chat.message_at(11);
        chat.file_changed(Path::new("/s/b.jsonl"), 20);
        chat.rotated(Path::new("/s/b.jsonl"), crate::chat::Rotation::TokenBudget);
        state.put_chat(&chat).unwrap();
        assert_eq!(
            state.chat(chat.id).unwrap().unwrap().chain[1].reason,
            Some(crate::chat::Rotation::TokenBudget),
            "the reason is kept"
        );
        assert!(state.chat_used(&ChatScope::App).unwrap());
        assert!(!state.chat_used(&ChatScope::Project { project: "/p".into() }).unwrap());
        let read = state.chat(chat.id).unwrap().unwrap();
        assert_eq!(read, chat);
        assert_eq!(state.chat_with_file(Path::new("/s/a.jsonl")).unwrap(), Some(chat.id));
        assert_eq!(state.chat_with_file(Path::new("/s/c.jsonl")).unwrap(), None);
        assert_eq!(state.chat_files().unwrap().len(), 2);
        assert_eq!(state.chats().unwrap().len(), 2);
        assert!(state.tables_with_state().unwrap().contains(&"chats".to_string()));
    }

    /// A chat follows the defaults until the user sets its gates and models; a save of its chain from an older copy keeps
    /// them.
    #[test]
    fn a_chat_s_gates_are_kept_apart_from_its_chain() {
        use crate::session::gates::Gates;
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        let mut stale = state.chat_for(&ChatScope::App, 1).unwrap();
        assert_eq!(stale.gates, None, "the configured defaults until the user chooses");
        let unattended = Gates {
            plan: false,
            submit: false,
            ship: false,
        };
        state.set_chat_gates(stale.id, unattended).unwrap();
        assert_eq!(
            stale.models,
            ChatModels::Default,
            "the configured models until the user chooses"
        );
        let models = ChatModels::Own {
            choice: crate::pi::models::ModelChoice::new(None, Some(crate::pi::models::ThinkingLevel::High)),
        };
        state.set_chat_models(stale.id, &models).unwrap();
        let reviewers: String = state
            .conn()
            .query_row("SELECT models -> '$.reviewers' FROM chats", [], |row| row.get(0))
            .unwrap();
        assert_eq!(reviewers, r#"[{"kind":"follow"}]"#, "a list");
        stale.session = Some(3);
        state.put_chat(&stale).unwrap();
        let read = state.chat(stale.id).unwrap().unwrap();
        assert_eq!(read.gates, Some(unattended));
        assert_eq!(read.models, models);
        assert_eq!(read.session, Some(3));
        state.set_chat_models(stale.id, &ChatModels::Default).unwrap();
        let read = state.chat(stale.id).unwrap().unwrap();
        assert_eq!(read.models, ChatModels::Default, "it follows the default again");
    }

    /// A parent's chat keeps what its item was found to be; a save of its chain from an older copy leaves it.
    #[test]
    fn a_parent_s_kind_is_kept_apart_from_its_chain() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        let scope = ChatScope::Parent {
            project: "/p".into(),
            item: crate::relations::TrackerItem {
                id: "github:o/r#10".parse().unwrap(),
                reference: Some("#10".into()),
                title: "Epic 10".into(),
                url: None,
            },
        };
        let stale = state.chat_for(&scope, 1).unwrap();
        assert_eq!(stale.parent_kind, None, "nothing has said");
        state.set_chat_parent_kind(stale.id, ParentKind::Epic).unwrap();
        state.put_chat(&stale).unwrap();
        assert_eq!(state.chat_for(&scope, 2).unwrap().parent_kind, Some(ParentKind::Epic));
        state.set_chat_parent_kind(stale.id, ParentKind::Task).unwrap();
        assert_eq!(state.chat_for(&scope, 3).unwrap().parent_kind, Some(ParentKind::Task));
    }

    #[test]
    fn a_chat_keeps_its_subscriptions() {
        use crate::messages::events::Subscribable;
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        let chat = state.chat_for(&ChatScope::App, 1).unwrap();
        assert_eq!(state.chat_subscriptions(chat.id).unwrap(), Subscriptions::default());
        let mut review = Subscriptions::default();
        review.subscribe(&[Subscribable::InReview]);
        state.set_chat_subscriptions(chat.id, &review).unwrap();
        state.put_chat(&chat).unwrap();
        assert_eq!(
            state.chat_subscriptions(chat.id).unwrap(),
            review,
            "a save of the chain keeps them"
        );
    }

    #[test]
    fn the_archive_finds_a_chat_s_turns_and_only_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        let mut chat = state.chat_for(&ChatScope::App, 1).unwrap();
        chat.file_changed(Path::new("/s/a.jsonl"), 1);
        chat.message_at(2);
        state.put_chat(&chat).unwrap();
        let other = state.chat_for(&ChatScope::Project { project: "/p".into() }, 1).unwrap();
        state
            .archive_turns(
                chat.id,
                Path::new("/s/a.jsonl"),
                &[
                    turn(0, 100, "set the theme to solarized", "Done: solarized is on."),
                    turn(1, 200, "what's the weather", "I can't tell."),
                ],
            )
            .unwrap();
        state
            .archive_turns(
                other.id,
                Path::new("/s/o.jsonl"),
                &[turn(0, 100, "solarized here too", "")],
            )
            .unwrap();
        assert!(state.chat(chat.id).unwrap().unwrap().chain[0].indexed);
        let hits = state
            .search_archive(chat.id, "Solarized theme", None, None, 5, 400)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!((hits[0].turn, hits[0].at), (0, 100));
        assert!(hits[0].snippet.contains("solarized"), "{}", hits[0].snippet);
        // Its syntax is never the query's: quotes, operators, and columns are words.
        for query in ["\"", "NOT", "text:weather", "a AND (", "*"] {
            state.search_archive(chat.id, query, None, None, 5, 400).unwrap();
        }
        assert!(
            state
                .search_archive(chat.id, "weather", Some(300), None, 5, 400)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            state
                .search_archive(chat.id, "weather", None, Some(300), 5, 400)
                .unwrap()
                .len(),
            1
        );
        // Indexing a file again replaces it.
        state
            .archive_turns(chat.id, Path::new("/s/a.jsonl"), &[turn(0, 100, "nothing", "")])
            .unwrap();
        assert!(
            state
                .search_archive(chat.id, "solarized", None, None, 5, 400)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            state.search_archive(chat.id, "", None, None, 5, 400).unwrap(),
            Vec::new()
        );
    }
}
