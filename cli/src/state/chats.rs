//! Chats in the state database: each chat by what it's about, with the session that runs it and where it is (`chats`), its
//! chain of pi files (the `conversations` with its number), and the archive's full-text index of finished files' turns
//! (`chat_archive`, FTS5). Rows decode into `crate::chat`'s types at this boundary.
//!
//! A chain's files are rows that sessions have too (`conversations.rs`). Here only what the chain says of one is written: whose
//! chat it is, its place, why and when it started, its newest message, and its end.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use rusqlite::{OptionalExtension, Params, params};

use super::{StateError, conversations::ConversationId, db::State, projects::HOST, sqlite};
use crate::{
    chat::{ChainLink, Chat, ChatId, ChatSubject, Place, Rotation, archive::Turn, models::ChatModels},
    messages::{Recipient, events::Subscriptions},
    project::identity::{ProjectId, ProjectRef, ScopeId},
    relations::{ParentKind, TrackerItem},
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
    id: i64,
    about: String,
    project: Option<(i64, String, Option<String>)>,
    item: Option<String>,
    scope: Option<i64>,
    created_at: i64,
    session: Option<i64>,
    retired_at: Option<i64>,
    gates: Option<String>,
    models: Option<String>,
    parent_kind: Option<String>,
}

impl State {
    /// The chat about `subject`, saved now when there's none yet.
    pub fn chat_for(&self, subject: &ChatSubject<ProjectId>, now: u64) -> Result<Chat, StateError> {
        let id = match self.chat_about(subject)? {
            Some(id) => id,
            None => {
                let (about, project, item, scope) = match subject {
                    ChatSubject::App => ("app", None, None, None),
                    ChatSubject::Project { project } => ("project", Some(project), None, None),
                    ChatSubject::Parent { project, item } => ("item", Some(project), Some(item), None),
                    ChatSubject::Scope { scope } => ("scope", None, None, Some(scope)),
                };
                let item = item
                    .map(serde_json::to_string)
                    .transpose()
                    .map_err(|e| self.chat_encoding(e.to_string()))?;
                self.sql(self.conn().execute(
                    "INSERT INTO chats (about, project, item, scope, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        about,
                        project.map(|project| project.0 as i64),
                        item,
                        scope.map(|scope| scope.0 as i64),
                        now as i64
                    ],
                ))?;
                self.conn().last_insert_rowid() as ChatId
            }
        };
        self.chat(id)?
            .ok_or_else(|| self.chat_encoding(format!("chat {id} vanished")))
    }

    /// The number of the chat about `subject`, whatever its item's title is by now. None when none is saved.
    pub fn chat_about(&self, subject: &ChatSubject<ProjectId>) -> Result<Option<ChatId>, StateError> {
        fn find(conn: &rusqlite::Connection, which: &str, params: impl Params) -> rusqlite::Result<Option<i64>> {
            conn.prepare_cached(&format!("SELECT id FROM chats WHERE about = {which}"))?
                .query_row(params, |row| row.get(0))
                .optional()
        }
        let conn = self.conn();
        let found = match subject {
            ChatSubject::App => find(conn, "'app'", []),
            ChatSubject::Project { project } => find(conn, "'project' AND project = ?1", [project.0 as i64]),
            ChatSubject::Parent { project, item } => find(
                conn,
                "'item' AND project = ?1 AND item ->> '$.id' = ?2",
                params![project.0 as i64, item.id.to_string()],
            ),
            ChatSubject::Scope { scope } => find(conn, "'scope' AND scope = ?1", [scope.0 as i64]),
        };
        self.sql(found).map(|id| id.map(|id| id as ChatId))
    }

    /// Whether `project`'s chat has had a message: a file of its chain has one.
    pub fn project_chat_used(&self, project: ProjectId) -> Result<bool, StateError> {
        let used = self.conn().query_row(
            "SELECT 1 FROM conversations JOIN chats ON chats.id = conversations.chat \
             WHERE chats.about = 'project' AND chats.project = ?1 AND conversations.message_at IS NOT NULL LIMIT 1",
            params![project.0 as i64],
            |_| Ok(()),
        );
        self.sql(used.optional()).map(|found| found.is_some())
    }

    /// The chat `id`, with its chain.
    pub fn chat(&self, id: ChatId) -> Result<Option<Chat>, StateError> {
        let row = self.chat_rows("WHERE c.id = ?1", params![id as i64])?.pop();
        row.map(|row| self.decode_chat(row, self.chain(id)?)).transpose()
    }

    /// Every chat, in the order they were made.
    pub fn chats(&self) -> Result<Vec<Chat>, StateError> {
        let rows = self.chat_rows("ORDER BY c.id", [])?;
        let mut chains = self.chains("chat IS NOT NULL", [])?;
        rows.into_iter()
            .map(|row| {
                let chain = chains.remove(&(row.id as ChatId)).unwrap_or_default();
                self.decode_chat(row, chain)
            })
            .collect()
    }

    fn chat_rows(&self, which: &str, params: impl Params) -> Result<Vec<ChatRow>, StateError> {
        let rows = self
            .conn()
            .prepare_cached(&format!(
                "SELECT c.id, c.about, p.id, p.name, (SELECT path FROM project_folders WHERE project = c.project \
                 AND kind = 'source' ORDER BY state = 'present' DESC, id DESC LIMIT 1), c.item, c.scope, c.created_at, \
                 c.session, c.retired_at, c.gates, c.models, c.parent_kind \
                 FROM chats c LEFT JOIN projects p ON p.id = c.project {which}"
            ))
            .and_then(|mut statement| {
                statement
                    .query_map(params, |row| {
                        let project = match row.get::<_, Option<i64>>(2)? {
                            Some(id) => Some((id, row.get(3)?, row.get(4)?)),
                            None => None,
                        };
                        Ok(ChatRow {
                            id: row.get(0)?,
                            about: row.get(1)?,
                            project,
                            item: row.get(5)?,
                            scope: row.get(6)?,
                            created_at: row.get(7)?,
                            session: row.get(8)?,
                            retired_at: row.get(9)?,
                            gates: row.get(10)?,
                            models: row.get(11)?,
                            parent_kind: row.get(12)?,
                        })
                    })?
                    .collect()
            });
        self.sql(rows)
    }

    fn decode_chat(&self, row: ChatRow, chain: Vec<ChainLink>) -> Result<Chat, StateError> {
        let wrong = || self.chat_encoding(format!("chat {} is about {:?}", row.id, row.about));
        let project = |project: Option<(i64, String, Option<String>)>| {
            let (id, name, path) = project.ok_or_else(wrong)?;
            Ok(ProjectRef {
                id: ProjectId(id as u64),
                name,
                path: path.map(PathBuf::from).ok_or_else(wrong)?,
            })
        };
        let subject = match row.about.as_str() {
            "app" => ChatSubject::App,
            "project" => ChatSubject::Project {
                project: project(row.project.clone())?,
            },
            "item" => ChatSubject::Parent {
                project: project(row.project.clone())?,
                item: serde_json::from_str::<TrackerItem>(row.item.as_deref().ok_or_else(wrong)?)
                    .map_err(|e| self.chat_encoding(format!("chat item: {e}")))?,
            },
            "scope" => ChatSubject::Scope {
                scope: row.scope.map(|id| ScopeId(id as u64)).ok_or_else(wrong)?,
            },
            _ => return Err(wrong()),
        };
        let gates = row
            .gates
            .map(|gates| serde_json::from_str(&gates))
            .transpose()
            .map_err(|e| self.chat_encoding(format!("chat gates: {e}")))?;
        let parent_kind = row
            .parent_kind
            .map(|kind| serde_json::from_str(&kind))
            .transpose()
            .map_err(|e| self.chat_encoding(format!("chat parent kind: {e}")))?;
        // Only a chat's own choice is stored: none is the default, followed.
        let models = match row.models {
            None => ChatModels::Default,
            Some(own) => ChatModels::Own {
                choice: serde_json::from_str(&own).map_err(|e| self.chat_encoding(format!("chat models: {e}")))?,
            },
        };
        Ok(Chat {
            id: row.id as ChatId,
            subject,
            created_at: row.created_at as u64,
            session: row.session.map(|key| key as SessionKey),
            chain,
            place: match row.retired_at {
                None => Place::Listed,
                Some(since) => Place::InHistory { since: since as u64 },
            },
            parent_kind,
            gates,
            models,
        })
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

    fn chain(&self, chat: ChatId) -> Result<Vec<ChainLink>, StateError> {
        let mut chains = self.chains("chat = ?1", params![chat as i64])?;
        Ok(chains.remove(&chat).unwrap_or_default())
    }

    /// The chains' links that are `which`, each chat's in order.
    fn chains(&self, which: &str, params: impl Params) -> Result<BTreeMap<ChatId, Vec<ChainLink>>, StateError> {
        let links = self
            .conn()
            .prepare_cached(&format!(
                "SELECT chat, position, path, started_at, message_at, ended_at, indexed, reason FROM conversations \
                 WHERE {which} ORDER BY chat, position"
            ))
            .and_then(|mut statement| {
                statement
                    .query_map(params, |row| {
                        let link = ChainLink {
                            place: row.get::<_, i64>(1)? as usize,
                            file: PathBuf::from(row.get::<_, String>(2)?),
                            started_at: row.get::<_, i64>(3)? as u64,
                            last_message_at: row.get::<_, Option<i64>>(4)?.map(|t| t as u64),
                            ended_at: row.get::<_, Option<i64>>(5)?.map(|t| t as u64),
                            indexed: row.get(6)?,
                            // A name this version doesn't know reads as no reason.
                            reason: row.get::<_, Option<String>>(7)?.as_deref().and_then(Rotation::parse),
                        };
                        Ok((row.get::<_, i64>(0)? as ChatId, link))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()
            });
        let mut chains: BTreeMap<ChatId, Vec<ChainLink>> = BTreeMap::new();
        for (chat, link) in self.sql(links)? {
            chains.entry(chat).or_default().push(link);
        }
        Ok(chains)
    }

    /// Saves `chat`'s session, where it is, and its chain: what changed of it since it was last saved. Refused, whole, when a file
    /// of it is in another chat's chain.
    pub fn put_chat(&self, chat: &Chat) -> Result<(), StateError> {
        self.whole(|| {
            let retired_at = match chat.place {
                Place::Listed => None,
                Place::InHistory { since } => Some(since as i64),
            };
            self.sql(self.conn().execute(
                "UPDATE chats SET session = ?2, retired_at = ?3 WHERE id = ?1",
                params![chat.id as i64, chat.session.map(|k| k as i64), retired_at],
            ))?;
            let kept = self.chain(chat.id)?;
            for gone in kept
                .iter()
                .filter(|kept| chat.chain.iter().all(|link| link.file != kept.file))
            {
                self.leave_chat(self.link_row(chat.id, &gone.file)?)?;
            }
            for link in &chat.chain {
                let conversation = match kept.iter().find(|kept| kept.file == link.file) {
                    Some(kept) if said(kept) == said(link) => continue,
                    Some(kept) => {
                        let row = self.link_row(chat.id, &kept.file)?;
                        if kept.ended_at.is_some() && link.ended_at.is_none() {
                            // It goes on: its turns are the archive's once it's closed again.
                            self.forget_turns(row)?;
                        }
                        row
                    }
                    None => self.conversation_for_chat(chat.id, chat.session, &link.file, link.started_at)?,
                };
                self.sql(self.conn().execute(
                    "UPDATE conversations SET chat = ?2, position = ?3, reason = ?4, started_at = ?5, message_at = ?6, \
                     ended_at = ?7 WHERE id = ?1",
                    params![
                        conversation.0,
                        chat.id as i64,
                        link.place as i64,
                        link.reason.map(Rotation::as_str),
                        link.started_at as i64,
                        link.last_message_at.map(|t| t as i64),
                        link.ended_at.map(|t| t as i64),
                    ],
                ))?;
            }
            Ok(())
        })
    }

    /// The row of `file`, a link of `chat`'s chain by that name.
    fn link_row(&self, chat: ChatId, file: &Path) -> Result<ConversationId, StateError> {
        let row = self.conn().query_row(
            &format!("SELECT id FROM conversations WHERE chat = ?1 AND machine = {HOST} AND path = ?2"),
            params![chat as i64, file.to_string_lossy()],
            |row| row.get(0).map(ConversationId),
        );
        self.sql(row)
    }

    /// Takes the archive's turns of `conversation` out.
    fn forget_turns(&self, conversation: ConversationId) -> Result<(), StateError> {
        self.sql(self.conn().execute(
            "DELETE FROM chat_archive WHERE conversation = ?1",
            params![conversation.0],
        ))?;
        let forgotten = self.conn().execute(
            "UPDATE conversations SET indexed = 0 WHERE id = ?1",
            params![conversation.0],
        );
        self.sql(forgotten).map(drop)
    }

    /// `conversation` isn't in its chat's chain any more: it's its session's alone, and forgotten without one.
    fn leave_chat(&self, conversation: ConversationId) -> Result<(), StateError> {
        self.forget_turns(conversation)?;
        self.leave_to_session(conversation)
    }

    /// Removes chat `chat` for good: its row, its chain, its archive's turns, and the messages to it. Its pi files and memory are the
    /// caller's to remove.
    pub fn delete_chat(&self, chat: ChatId) -> Result<(), StateError> {
        self.whole(|| {
            for link in self.chain(chat)? {
                self.leave_chat(self.link_row(chat, &link.file)?)?;
            }
            self.delete_messages_to(Recipient::Chat { chat })?;
            self.sql(
                self.conn()
                    .execute("DELETE FROM chats WHERE id = ?1", params![chat as i64]),
            )
            .map(drop)
        })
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

    /// The chat whose chain has `file` by that name, if any.
    pub fn chat_with_file(&self, file: &Path) -> Result<Option<ChatId>, StateError> {
        let chat = self.conn().query_row(
            &format!("SELECT chat FROM conversations WHERE machine = {HOST} AND path = ?1"),
            params![file.to_string_lossy()],
            |row| row.get::<_, Option<i64>>(0),
        );
        self.sql(chat.optional())
            .map(|chat| chat.flatten().map(|chat| chat as ChatId))
    }

    /// The chats whose chain has `file`, whatever it's named there: pi's folder can be reached through a link. Looks at the disk.
    pub fn chats_of_file(&self, file: &Path) -> Result<Vec<ChatId>, StateError> {
        let mut chats: Vec<ChatId> = self.chat_with_file(file)?.into_iter().collect();
        for conversation in self.conversations_in(file)? {
            let chat = self.conn().query_row(
                "SELECT chat FROM conversations WHERE id = ?1",
                params![conversation.0],
                |row| row.get::<_, Option<i64>>(0),
            );
            chats.extend(self.sql(chat)?.map(|chat| chat as ChatId));
        }
        chats.sort_unstable();
        chats.dedup();
        Ok(chats)
    }

    /// Every pi file of every chat's chain: they're the chats', never a project's History.
    pub fn chat_files(&self) -> Result<std::collections::HashSet<PathBuf>, StateError> {
        Ok(self.chats_files()?.into_iter().map(|(_, file)| file).collect())
    }

    /// Every pi file of every chat's chain, with its chat.
    pub fn chats_files(&self) -> Result<Vec<(ChatId, PathBuf)>, StateError> {
        let files = self
            .conn()
            .prepare("SELECT chat, path FROM conversations WHERE chat IS NOT NULL")
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| {
                        Ok((row.get::<_, i64>(0)? as ChatId, PathBuf::from(row.get::<_, String>(1)?)))
                    })?
                    .collect()
            });
        self.sql(files)
    }

    /// Puts `turns` of `chat`'s closed `file` in the archive (replacing what it had of the file) and marks the link indexed.
    /// Nothing when the chat went back to it meanwhile: it isn't an earlier one then.
    pub fn archive_turns(&self, chat: ChatId, file: &Path, turns: &[Turn]) -> Result<(), StateError> {
        self.whole(|| {
            let closed = self.conn().query_row(
                &format!(
                    "SELECT id FROM conversations WHERE chat = ?1 AND machine = {HOST} AND path = ?2 AND ended_at IS NOT NULL"
                ),
                params![chat as i64, file.to_string_lossy()],
                |row| row.get(0).map(ConversationId),
            );
            let Some(conversation) = self.sql(closed.optional())? else {
                return Ok(());
            };
            self.forget_turns(conversation)?;
            for turn in turns {
                self.sql(self.conn().execute(
                    "INSERT INTO chat_archive (text, conversation, turn, at) VALUES (?1, ?2, ?3, ?4)",
                    params![turn.text(), conversation.0, turn.turn as i64, turn.at as i64],
                ))?;
            }
            let indexed = self
                .conn()
                .execute("UPDATE conversations SET indexed = 1 WHERE id = ?1", params![conversation.0]);
            self.sql(indexed).map(drop)
        })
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
                "SELECT c.path, turn, at, snippet(chat_archive, 0, '', '', '…', ?6) \
                 FROM chat_archive JOIN conversations c ON c.id = chat_archive.conversation \
                 WHERE chat_archive MATCH ?1 AND c.chat = ?2 AND at >= ?3 AND at <= ?4 ORDER BY bm25(chat_archive) \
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

/// What `State::put_chat` keeps of a link. Whether the archive has it is the archive's to say: a chain read before its turns were
/// put there doesn't.
fn said(link: &ChainLink) -> (usize, u64, Option<Rotation>, Option<u64>, Option<u64>) {
    (
        link.place,
        link.started_at,
        link.reason,
        link.last_message_at,
        link.ended_at,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Lifecycle, Owner, Placement, Record, Run, Step};

    fn open(dir: &tempfile::TempDir) -> State {
        State::open(&dir.path().join("piton.db")).unwrap()
    }

    /// The number of the project whose source is at `path`.
    fn project(state: &State, path: &str) -> ProjectId {
        state.project_at(Path::new(path)).unwrap().unwrap().id
    }

    fn of_project(state: &State, path: &str) -> ChatSubject<ProjectId> {
        ChatSubject::Project {
            project: project(state, path),
        }
    }

    fn epic(project: ProjectId, title: &str) -> ChatSubject<ProjectId> {
        ChatSubject::Parent {
            project,
            item: TrackerItem {
                id: "github:o/r#10".parse().unwrap(),
                reference: Some("#10".into()),
                title: title.into(),
                url: None,
            },
        }
    }

    /// Session `key` at the source of `/p/app`, stopped on `file`, `chat`'s or the user's own.
    fn on(key: SessionKey, chat: Option<ChatId>, file: &str, at: u64) -> Record {
        let lifecycle = Lifecycle::Stopped { file: file.into() };
        Record {
            updated_at: at,
            owner: chat.map_or(Owner::Standalone, |chat| Owner::Chat { chat }),
            ..crate::state::sessions::tests::record(key, Placement::Source { lifecycle })
        }
    }

    /// A conversation: its file, chat, session, position, and end.
    type Row = (String, Option<i64>, Option<i64>, i64, Option<i64>);

    /// Every conversation.
    fn rows(state: &State) -> Vec<Row> {
        let mut rows = state
            .conn()
            .prepare("SELECT path, chat, session, position, ended_at FROM conversations ORDER BY path")
            .unwrap();
        rows.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn turn(turn: u32, at: u64, user: &str, assistant: &str) -> Turn {
        Turn {
            turn,
            at,
            user: user.into(),
            assistant: assistant.into(),
        }
    }

    #[test]
    fn a_chat_is_one_per_subject_and_keeps_its_chain() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let mut chat = state.chat_for(&ChatSubject::App, 1).unwrap();
        let again = state.chat_for(&ChatSubject::App, 2).unwrap();
        assert_eq!((again.id, again.created_at), (chat.id, 1), "created once");
        let app = of_project(&state, "/p/app");
        let of_app = state.chat_for(&app, 3).unwrap();
        assert_ne!(of_app.id, chat.id);
        assert_eq!(of_app.subject.project().unwrap().path, Path::new("/p/app"));
        let id = project(&state, "/p/app");
        let parent = state.chat_for(&epic(id, "Old"), 4).unwrap();
        assert_eq!(
            state.chat_about(&epic(id, "New")).unwrap(),
            Some(parent.id),
            "whatever its title is"
        );
        let other = project(&state, "/p/other");
        assert_eq!(state.chat_about(&epic(other, "Old")).unwrap(), None);
        // The room for a scope's: one each, with no project.
        let scope = state
            .conn()
            .query_row("SELECT id FROM scopes", [], |r| r.get::<_, i64>(0))
            .unwrap();
        let scope = ChatSubject::Scope {
            scope: ScopeId(scope as u64),
        };
        let of_scope = state.chat_for(&scope, 5).unwrap();
        assert_eq!(
            (state.chat_about(&scope).unwrap(), of_scope.subject.project_id()),
            (Some(of_scope.id), None)
        );

        assert!(!state.project_chat_used(id).unwrap(), "saved, never messaged");
        state.put_session(&on(7, Some(of_app.id), "/s/a.jsonl", 10)).unwrap();
        chat = of_app;
        chat.session = Some(7);
        chat.file_changed(Path::new("/s/a.jsonl"), 10);
        chat.message_at(11);
        chat.file_changed(Path::new("/s/b.jsonl"), 20);
        chat.rotated(Path::new("/s/b.jsonl"), Rotation::TokenBudget);
        state.put_chat(&chat).unwrap();
        assert!(state.project_chat_used(id).unwrap());
        assert!(!state.project_chat_used(other).unwrap());
        assert_eq!(state.chat(chat.id).unwrap().unwrap(), chat);
        assert_eq!(state.chat_with_file(Path::new("/s/a.jsonl")).unwrap(), Some(chat.id));
        assert_eq!(state.chat_with_file(Path::new("/s/c.jsonl")).unwrap(), None);
        assert_eq!(state.chat_files().unwrap().len(), 2);
        let all = state.chats().unwrap();
        assert_eq!(all.len(), 4);
        assert_eq!(
            all.iter().find(|one| one.id == chat.id),
            Some(&chat),
            "the same in a list"
        );
        assert!(state.tables_with_state().unwrap().contains(&"chats".to_string()));
    }

    /// Two projects' repositories at one path, one after the other: each has its own chats, and finds them again once its
    /// repository is back.
    #[test]
    fn projects_at_one_path_have_their_own_chats() {
        use crate::project::{place::tests::Disk, repository::Repository};
        let disk = Disk::new();
        let state = State::open(&disk.root.join("piton.db")).unwrap();
        for name in ["app", "theirs"] {
            disk.repository(name);
            disk.commit(&disk.root.join(name), name);
        }
        let app = disk.root.join("app");
        let there = || {
            state
                .source_found(&Repository::at(&app).unwrap())
                .unwrap()
                .project
                .unwrap()
        };
        let first = there();
        let chats = |project| {
            let of = |subject: &ChatSubject<ProjectId>| state.chat_for(subject, 1).unwrap().id;
            [of(&ChatSubject::Project { project }), of(&epic(project, "Epic 10"))]
        };
        let firsts = chats(first);
        std::fs::rename(&app, disk.root.join("mine")).unwrap();
        std::fs::rename(disk.root.join("theirs"), &app).unwrap();
        let second = there();
        assert_ne!(first, second);
        for about in [ChatSubject::Project { project: second }, epic(second, "Epic 10")] {
            assert_eq!(state.chat_about(&about).unwrap(), None);
        }
        let seconds = chats(second);
        assert!(firsts.iter().all(|chat| !seconds.contains(chat)));
        std::fs::rename(&app, disk.root.join("theirs")).unwrap();
        std::fs::rename(disk.root.join("mine"), &app).unwrap();
        assert_eq!(there(), first);
        assert_eq!(chats(first), firsts);
    }

    /// A chat's number is never another's, also after it was deleted and over a restart.
    #[test]
    fn a_deleted_chats_number_isnt_used_again() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let id = project(&state, "/p/app");
        let starter = state.chat_for(&ChatSubject::Project { project: id }, 1).unwrap().id;
        let started = state.chat_for(&epic(id, "Epic 10"), 1).unwrap().id;
        state.set_chat_started_by(started, starter).unwrap();
        state.delete_chat(starter).unwrap();
        assert_eq!(state.chat_started_by(started).unwrap(), None);
        state.delete_chat(started).unwrap();
        drop(state);
        let state = open(&dir);
        assert!(state.chat_for(&ChatSubject::App, 2).unwrap().id > started);
    }

    /// Who has a file in a chat's chain: the chain keeps its own say, whatever the sessions on it do, and a session its row,
    /// whatever the chat does.
    #[test]
    fn a_chains_files_and_its_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let id = project(&state, "/p/app");
        let mut chat = state.chat_for(&ChatSubject::Project { project: id }, 1).unwrap();
        let c = chat.id as i64;
        // As the daemon saves them: a session before it has a file, and each file in the chain first, then in the record.
        let starts = |chat: &Chat, key: SessionKey| {
            let lifecycle = Lifecycle::Creating {
                run: Run::first(Default::default()),
                step: Step::Launch,
            };
            let placement = Placement::Source { lifecycle };
            state
                .put_session(&Record {
                    placement,
                    ..on(key, Some(chat.id), "", 1)
                })
                .unwrap();
        };
        let goes = |chat: &mut Chat, key: SessionKey, file: &str, at: u64| {
            chat.session = Some(key);
            chat.file_changed(Path::new(file), at);
            state.put_chat(chat).unwrap();
            state.put_session(&on(key, Some(chat.id), file, at)).unwrap();
            assert_eq!(state.chat(chat.id).unwrap().as_ref(), Some(&*chat));
        };
        starts(&chat, 1);
        goes(&mut chat, 1, "/s/a", 10);
        chat.message_at(11);
        goes(&mut chat, 1, "/s/b", 20);
        // Never written: the session still has it, the chain doesn't.
        goes(&mut chat, 1, "/s/c", 30);
        chat.message_at(31);
        state.put_chat(&chat).unwrap();
        let row = |file: &str, chat: Option<i64>, session: Option<i64>, position, ended| {
            (file.to_string(), chat, session, position, ended)
        };
        assert_eq!(
            rows(&state),
            [
                row("/s/a", Some(c), Some(1), 0, Some(20)),
                row("/s/b", None, Some(1), 0, Some(30)),
                row("/s/c", Some(c), Some(1), 1, None)
            ]
        );
        // The user's session takes an earlier one up, and leaves it: the chain says the same.
        let before = state.chat(chat.id).unwrap();
        state.put_session(&on(2, None, "/s/a", 40)).unwrap();
        state.put_session(&on(2, None, "/s/d", 50)).unwrap();
        assert_eq!(state.chat(chat.id).unwrap(), before);
        // Both are deleted: the chat keeps its files. One whose file was deleted in History isn't the chat's.
        state.delete_session(2).unwrap();
        state.delete_session(1).unwrap();
        let after = state.chat(chat.id).unwrap().unwrap();
        assert_eq!((after.session, &after.chain), (None, &chat.chain));
        let left = state.conversations_in(Path::new("/s/a")).unwrap();
        state.forget_left(&left).unwrap();
        assert_eq!(
            rows(&state),
            [
                row("/s/a", Some(c), None, 0, Some(20)),
                row("/s/c", Some(c), None, 1, None)
            ]
        );
        // A new session goes on after them, and the chat's deletion leaves it its own file.
        starts(&chat, 3);
        goes(&mut chat, 3, "/s/e", 60);
        state.put_session(&on(3, None, "/s/e", 61)).unwrap();
        state.delete_chat(chat.id).unwrap();
        assert_eq!(rows(&state), [row("/s/e", None, Some(3), 0, None)]);
    }

    /// A file is in one chat's chain, by whatever name it comes: the other chat's save is refused whole.
    #[test]
    fn a_file_is_one_chats() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let real = std::fs::canonicalize(dir.path()).unwrap().join("real");
        let link = dir.path().join("link");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        for name in ["a", "b"] {
            std::fs::write(real.join(name), "").unwrap();
        }
        let mut first = state.chat_for(&of_project(&state, "/p/app"), 1).unwrap();
        first.file_changed(&real.join("a"), 1);
        state.put_chat(&first).unwrap();
        for name in [real.join("a"), link.join("a")] {
            assert_eq!(state.chats_of_file(&name).unwrap(), [first.id]);
            let mut second = state.chat_for(&of_project(&state, "/p/other"), 1).unwrap();
            second.file_changed(&real.join("b"), 1);
            second.message_at(2);
            second.file_changed(&name, 3);
            assert!(matches!(state.put_chat(&second), Err(StateError::AnotherChats { .. })));
            assert!(state.chat(second.id).unwrap().unwrap().chain.is_empty());
        }
        assert_eq!(state.chat(first.id).unwrap().unwrap(), first);
        assert!(state.chats_of_file(&real.join("b")).unwrap().is_empty());
    }

    /// A chat follows the defaults until the user sets its gates and models; a save of its chain from an older copy keeps
    /// them.
    #[test]
    fn a_chat_s_gates_are_kept_apart_from_its_chain() {
        use crate::session::gates::Gates;
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        let mut stale = state.chat_for(&ChatSubject::App, 1).unwrap();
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
        state.put_session(&on(3, None, "/s/a", 1)).unwrap();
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
        let subject = epic(project(&state, "/p"), "Epic 10");
        let stale = state.chat_for(&subject, 1).unwrap();
        assert_eq!(stale.parent_kind, None, "nothing has said");
        state.set_chat_parent_kind(stale.id, ParentKind::Epic).unwrap();
        state.put_chat(&stale).unwrap();
        assert_eq!(state.chat_for(&subject, 2).unwrap().parent_kind, Some(ParentKind::Epic));
        state.set_chat_parent_kind(stale.id, ParentKind::Task).unwrap();
        assert_eq!(state.chat_for(&subject, 3).unwrap().parent_kind, Some(ParentKind::Task));
    }

    #[test]
    fn a_chat_keeps_its_subscriptions() {
        use crate::messages::events::Subscribable;
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        let chat = state.chat_for(&ChatSubject::App, 1).unwrap();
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
        let mut chat = state.chat_for(&ChatSubject::App, 1).unwrap();
        chat.file_changed(Path::new("/s/a.jsonl"), 1);
        chat.message_at(2);
        state.put_chat(&chat).unwrap();
        let mut other = state.chat_for(&of_project(&state, "/p"), 1).unwrap();
        other.file_changed(Path::new("/s/o.jsonl"), 1);
        // Its current files aren't the archive's yet.
        for (of, file) in [(&chat, "/s/a.jsonl"), (&other, "/s/o.jsonl")] {
            state.put_chat(of).unwrap();
            state
                .archive_turns(of.id, Path::new(file), &[turn(0, 1, "solarized", "")])
                .unwrap();
            assert!(!state.chat(of.id).unwrap().unwrap().chain[0].indexed);
        }
        other.message_at(2);
        for (of, next) in [(&mut chat, "/s/b.jsonl"), (&mut other, "/s/p.jsonl")] {
            of.file_changed(Path::new(next), 300);
            state.put_chat(of).unwrap();
        }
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
        // A save from a copy read before the turns were there keeps them.
        state.put_chat(&chat).unwrap();
        assert!(state.chat(chat.id).unwrap().unwrap().chain[0].indexed);
        // Back on the file: it isn't an earlier one, until it's closed again.
        let hits = |state: &State| state.search_archive(chat.id, "solarized", None, None, 5, 400).unwrap();
        let mut back = state.chat(chat.id).unwrap().unwrap();
        back.message_at(301);
        back.file_changed(Path::new("/s/a.jsonl"), 400);
        state.put_chat(&back).unwrap();
        assert_eq!(hits(&state), []);
        assert_eq!(state.chat(chat.id).unwrap().unwrap(), back);
        back.file_changed(Path::new("/s/c.jsonl"), 500);
        state.put_chat(&back).unwrap();
        let turns = [turn(0, 100, "solarized again", "")];
        state.archive_turns(chat.id, Path::new("/s/a.jsonl"), &turns).unwrap();
        assert_eq!(
            (hits(&state).len(), hits(&state)[0].file.as_path()),
            (1, Path::new("/s/a.jsonl"))
        );
        // All of it is there again after a restart, with the place the file left empty.
        let saved = state.chat(chat.id).unwrap().unwrap();
        let places: Vec<_> = saved
            .chain
            .iter()
            .map(|link| (link.place, link.file.to_str().unwrap()))
            .collect();
        assert_eq!(places, [(1, "/s/b.jsonl"), (2, "/s/a.jsonl"), (3, "/s/c.jsonl")]);
        assert_eq!(saved.chain[1].last_message_at, back.chain[1].last_message_at);
        let found = hits(&state);
        drop(state);
        let state = open(&dir);
        assert_eq!(state.chat(chat.id).unwrap().unwrap(), saved);
        assert_eq!(hits(&state), found);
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
