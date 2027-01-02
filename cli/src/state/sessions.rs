//! Piton sessions in the state database: their records (`sessions`), and their draft text (`drafts`).
//! Rows decode into the session's types at this boundary; a value this binary
//! doesn't know is a typed encoding error. Where a session runs is its folder (`projects.rs`), and its pi file its
//! conversation (`conversations.rs`): together with the state's columns they're its `Placement`.

use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{
    StateError,
    db::State,
    projects::{FoundSource, SessionFolder},
    sqlite,
};
use crate::{
    chat::ChatId,
    launch::SessionRuntime,
    messages::Recipient,
    pi::models::ModelChoice,
    project::identity::FolderId,
    session::{
        Draft, DraftKey, Lifecycle, Owner, PendingWorkerStatus, Placement, Record, Run, SessionKey, StartedBy, Step,
        StepError, WorkerPlacement,
    },
};

/// The longest draft text kept, in bytes.
pub const DRAFT_LIMIT: usize = 256 * 1024;

/// A draft over [`DRAFT_LIMIT`].
#[derive(Debug, thiserror::Error)]
#[error("the draft is {size} bytes; the limit is {limit}")]
pub struct DraftTooLarge {
    pub size: usize,
    pub limit: usize,
}

/// What a session's row says of its state beside its name (`state_detail`).
#[derive(Debug, Serialize, Deserialize)]
struct Creating {
    run: StoredRun,
    step: Step,
}

#[derive(Debug, Serialize, Deserialize)]
struct Failed {
    run: StoredRun,
    step: Step,
    error: StepError,
}

#[derive(Debug, Serialize, Deserialize)]
struct Stopped {
    /// Its worker was deleted. The folder's own state doesn't say it: a deletion marks the folder before it archives the
    /// session, and one that vanished without Piton may be made again.
    archived: bool,
}

/// A [`Run`] without its file, which is the session's conversation.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum StoredRun {
    First { choice: Box<ModelChoice> },
    Resume,
}

impl From<&Run> for StoredRun {
    fn from(run: &Run) -> Self {
        match run {
            Run::First { choice, .. } => StoredRun::First { choice: choice.clone() },
            Run::Resume { .. } => StoredRun::Resume,
        }
    }
}

/// The state's name and its detail, JSON.
type StoredState = (&'static str, String);

impl State {
    fn encoding(&self, reason: String) -> StateError {
        StateError::Encoding {
            path: self.path().to_path_buf(),
            reason,
        }
    }

    fn json<T: serde::Serialize>(&self, value: &T) -> Result<String, StateError> {
        serde_json::to_string(value).map_err(|e| self.encoding(e.to_string()))
    }

    fn read<T: serde::de::DeserializeOwned>(&self, what: &str, json: &str) -> Result<T, StateError> {
        serde_json::from_str(json).map_err(|e| self.encoding(format!("session {what}: {e}")))
    }

    fn stored_state(&self, placement: &Placement) -> Result<StoredState, StateError> {
        match placement {
            Placement::Source { lifecycle }
            | Placement::Worker {
                worker: WorkerPlacement::Active { lifecycle, .. },
            } => match lifecycle {
                Lifecycle::Creating { run, step } => Ok((
                    "creating",
                    self.json(&Creating {
                        run: run.into(),
                        step: *step,
                    })?,
                )),
                Lifecycle::Live { .. } => Ok(("live", "{}".into())),
                Lifecycle::Failed { run, step, error } => Ok((
                    "failed",
                    self.json(&Failed {
                        run: run.into(),
                        step: *step,
                        error: error.clone(),
                    })?,
                )),
                Lifecycle::Stopped { .. } => Ok(("stopped", self.json(&Stopped { archived: false })?)),
            },
            Placement::Worker {
                worker: WorkerPlacement::Pending { status, choice },
            } => {
                let run = StoredRun::First { choice: choice.clone() };
                match status {
                    PendingWorkerStatus::Creating { step } => {
                        Ok(("creating", self.json(&Creating { run, step: *step })?))
                    }
                    PendingWorkerStatus::Failed { step, error } => Ok((
                        "failed",
                        self.json(&Failed {
                            run,
                            step: *step,
                            error: error.clone(),
                        })?,
                    )),
                }
            }
            Placement::Worker {
                worker: WorkerPlacement::Archived { .. },
            } => Ok(("stopped", self.json(&Stopped { archived: true })?)),
        }
    }

    /// Saves `record`, replacing the one with its key. It keeps the folder it was saved with, so a session whose worker was
    /// deleted still names it.
    pub fn put_session(&self, record: &Record) -> Result<(), StateError> {
        self.put_session_from(record, None)
    }

    /// [`State::put_session`], a new one's in the project of `from`, the source it was asked for.
    pub(super) fn put_session_from(&self, record: &Record, from: Option<FoundSource>) -> Result<(), StateError> {
        self.whole(|| {
            let kept = self.session_folder(record.key)?;
            let folder = self.folder_of(record, kept, from)?;
            let (state, detail) = self.stored_state(&record.placement)?;
            let chat = match record.owner {
                Owner::Standalone => None,
                Owner::Chat { chat } => Some(chat as i64),
            };
            let (started_by, by_chat, by_session) = match record.started_by {
                StartedBy::User => ("user", None, None),
                StartedBy::Chat { chat } => ("chat", Some(chat as i64), None),
                StartedBy::Session { session } => ("session", None, Some(session as i64)),
            };
            let saved = self.conn().execute(
                "INSERT INTO sessions (id, project, folder, chat, item, title, runtime, state, state_detail, started_by, \
                 started_by_chat, started_by_session, model, gates, reviewers, created_at, updated_at, message_at) \
                 VALUES (?1, (SELECT project FROM project_folders WHERE id = ?2), ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, \
                 ?11, ?12, ?13, ?14, ?15, ?16, ?17) \
                 ON CONFLICT (id) DO UPDATE SET project = excluded.project, folder = excluded.folder, \
                 chat = excluded.chat, item = excluded.item, title = excluded.title, runtime = excluded.runtime, \
                 state = excluded.state, state_detail = excluded.state_detail, started_by = excluded.started_by, \
                 started_by_chat = excluded.started_by_chat, started_by_session = excluded.started_by_session, \
                 model = excluded.model, gates = excluded.gates, reviewers = excluded.reviewers, \
                 created_at = excluded.created_at, updated_at = excluded.updated_at, message_at = excluded.message_at",
                params![
                    record.key as i64,
                    folder.0 as i64,
                    chat,
                    record.item.as_ref().map(|item| self.json(item)).transpose()?,
                    record.title,
                    runtime_name(record.runtime),
                    state,
                    detail,
                    started_by,
                    by_chat,
                    by_session,
                    record.model.as_ref().map(|model| self.json(model)).transpose()?,
                    self.json(&record.gates)?,
                    self.json(&record.reviewers)?,
                    record.created_at as i64,
                    record.updated_at as i64,
                    record.message_at.map(|t| t as i64),
                ],
            );
            self.sql(saved)?;
            if let Some(kept) = kept.filter(|kept| *kept != folder) {
                self.drop_planned(kept)?;
            }
            match record.placement.file() {
                Some(file) => self.enter_conversation(record.key, file, record.updated_at),
                None => Ok(()),
            }
        })
    }

    /// The folder session `key` was saved with.
    fn session_folder(&self, key: SessionKey) -> Result<Option<FolderId>, StateError> {
        let kept = self
            .conn()
            .query_row("SELECT folder FROM sessions WHERE id = ?1", [key as i64], |row| {
                row.get::<_, i64>(0)
            });
        self.sql(kept.optional())
            .map(|kept| kept.map(|folder| FolderId(folder as u64)))
    }

    /// The sessions whose folder is `folder`: that run in it, or, archived, ran there.
    pub fn sessions_in_folder(&self, folder: FolderId) -> Result<Vec<SessionKey>, StateError> {
        let keys = self
            .conn()
            .prepare("SELECT id FROM sessions WHERE folder = ?1 ORDER BY id")
            .and_then(|mut statement| {
                statement
                    .query_map([folder.0 as i64], |row| {
                        row.get::<_, i64>(0).map(|key| key as SessionKey)
                    })?
                    .collect()
            });
        self.sql(keys)
    }

    /// Session `key` launches in its project's clone just found at `path`: it's the session's folder from now on, also when the
    /// one it had was removed without Piton and this one was made in its place. Whoever has its source's path by now.
    pub fn session_in_clone(&self, key: SessionKey, path: &Path) -> Result<(), StateError> {
        self.whole(|| {
            let project = self
                .session_project(key)?
                .ok_or_else(|| self.corrupt(format!("session {key} has no project")))?;
            let folder = self.clone_of(project, path)?;
            let moved = self.conn().execute(
                "UPDATE sessions SET folder = ?2 WHERE id = ?1 AND folder <> ?2",
                params![key as i64, folder.0 as i64],
            );
            self.sql(moved).map(drop)
        })
    }

    /// Every saved session.
    pub fn sessions(&self) -> Result<Vec<Record>, StateError> {
        let rows = self
            .conn()
            .prepare(
                "SELECT s.id, f.kind, f.state, f.name, \
                 CASE f.kind WHEN 'clone' THEN (SELECT path FROM project_folders WHERE project = s.project \
                 AND kind = 'source' ORDER BY state = 'present' DESC, id DESC LIMIT 1) ELSE f.path END, \
                 c.path, s.chat, s.item, s.title, s.runtime, s.state, s.state_detail, s.started_by, s.started_by_chat, \
                 s.started_by_session, s.model, s.gates, s.reviewers, s.created_at, s.updated_at, s.message_at \
                 FROM sessions s JOIN project_folders f ON f.id = s.folder \
                 LEFT JOIN conversations c ON c.id = s.conversation ORDER BY s.id",
            )
            .and_then(|mut statement| {
                statement
                    .query_map([], Row::read)?
                    .collect::<rusqlite::Result<Vec<_>>>()
            });
        self.sql(rows)?.into_iter().map(|row| self.decode(row)).collect()
    }

    /// Forgets a session, its draft, its flag, its previews, the messages to it, its conversations, the items it took up, and that it's unread:
    /// returns when its newest unread thing happened, if there was one, since devices may still show its notification. pi's
    /// files are the caller's to remove.
    pub fn delete_session(&self, key: SessionKey) -> Result<Option<u64>, StateError> {
        self.whole(|| {
            let folder = self.session_folder(key)?;
            let unread = self.take_unread(key)?;
            for table in [
                "drafts WHERE session = ?1",
                "session_tracker_items WHERE session = ?1",
                "session_workflow_entities WHERE session = ?1",
                "failed_starts WHERE session = ?1",
                "session_flags WHERE session = ?1",
                // Their revisions and comments go with them.
                "previews WHERE session = ?1",
            ] {
                self.sql(self.conn().execute(&format!("DELETE FROM {table}"), [key as i64]))?;
            }
            self.delete_messages_to(Recipient::Session { session: key })?;
            self.delete_conversations(key)?;
            self.sql(self.conn().execute("DELETE FROM sessions WHERE id = ?1", [key as i64]))?;
            if let Some(folder) = folder {
                self.drop_planned(folder)?;
            }
            Ok(unread)
        })
    }

    /// The largest number a session ever had, a deleted one's too: new ones start above it, so none is reused.
    pub fn max_session_key(&self) -> Result<Option<SessionKey>, StateError> {
        let highest = self
            .conn()
            .query_row("SELECT seq FROM sqlite_sequence WHERE name = 'sessions'", [], |row| {
                row.get::<_, i64>(0)
            });
        self.sql(highest.optional()).map(|key| key.map(|k| k as SessionKey))
    }

    /// Saves `draft`, replacing the one with its key (and the session's other draft, when it's a session's).
    pub fn put_draft(&self, draft: &Draft) -> Result<(), StateError> {
        let session = draft.target.session().map(|key| key as i64);
        let conn = self.conn();
        if let Some(session) = session {
            conn.execute(
                "DELETE FROM drafts WHERE session = ?1 AND key != ?2",
                params![session, draft.key.as_str()],
            )
            .map_err(|source| sqlite(self.path(), source))?;
        }
        conn.execute(
            "INSERT INTO drafts (key, text, images, target, session, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT (key) DO UPDATE SET text = ?2, images = ?3, target = ?4, session = ?5, updated_at = ?6",
            params![
                draft.key.as_str(),
                self.json(&draft.text)?,
                self.json(&draft.images)?,
                self.json(&draft.target)?,
                session,
                draft.updated_at as i64
            ],
        )
        .map_err(|source| sqlite(self.path(), source))?;
        Ok(())
    }

    pub fn delete_draft(&self, key: &DraftKey) -> Result<(), StateError> {
        self.conn()
            .execute("DELETE FROM drafts WHERE key = ?1", params![key.as_str()])
            .map_err(|source| sqlite(self.path(), source))?;
        Ok(())
    }

    /// Every saved draft.
    pub fn drafts(&self) -> Result<Vec<Draft>, StateError> {
        let path = self.path();
        let mut statement = self
            .conn()
            .prepare("SELECT key, text, images, target, updated_at FROM drafts ORDER BY key")
            .map_err(|source| sqlite(path, source))?;
        let rows: Vec<(String, String, String, String, i64)> = statement
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
            })
            .and_then(Iterator::collect)
            .map_err(|source| sqlite(path, source))?;
        rows.into_iter()
            .map(|(key, text, images, target, updated_at)| {
                Ok(Draft {
                    key: DraftKey::parse(&key).ok_or_else(|| self.encoding(format!("draft key {key:?}")))?,
                    text: serde_json::from_str(&text).map_err(|e| self.encoding(format!("draft text: {e}")))?,
                    images: serde_json::from_str(&images).map_err(|e| self.encoding(format!("draft images: {e}")))?,
                    target: serde_json::from_str(&target).map_err(|e| self.encoding(format!("draft target: {e}")))?,
                    updated_at: updated_at as u64,
                })
            })
            .collect()
    }

    fn decode(&self, row: Row) -> Result<Record, StateError> {
        let runtime = match row.runtime.as_str() {
            "sandbox" => SessionRuntime::Sandbox,
            "host" => SessionRuntime::Host,
            other => return Err(self.encoding(format!("session runtime {other:?}"))),
        };
        let started_by = match (row.started_by.as_str(), row.started_by_chat, row.started_by_session) {
            ("user", None, None) => StartedBy::User,
            ("chat", Some(chat), None) => StartedBy::Chat { chat: chat as ChatId },
            ("session", None, Some(session)) => StartedBy::Session {
                session: session as SessionKey,
            },
            other => return Err(self.encoding(format!("session started_by {other:?}"))),
        };
        let placement = self.placement(&row)?;
        let project = row
            .source
            .ok_or_else(|| self.encoding(format!("session {} is in a folder with no path", row.key)))?;
        Ok(Record {
            key: row.key as SessionKey,
            owner: match row.chat {
                None => Owner::Standalone,
                Some(chat) => Owner::Chat { chat: chat as ChatId },
            },
            project: PathBuf::from(project),
            runtime,
            title: row.title,
            reviewers: self.read("reviewers", &row.reviewers)?,
            gates: self.read("gates", &row.gates)?,
            started_by,
            item: row.item.map(|item| self.read("item", &item)).transpose()?,
            placement,
            created_at: row.created_at as u64,
            updated_at: row.updated_at as u64,
            message_at: row.message_at.map(|t| t as u64),
            model: row.model.map(|model| self.read("model", &model)).transpose()?,
        })
    }

    /// Where a session runs and its state there, from its folder, its state, and its conversation.
    fn placement(&self, row: &Row) -> Result<Placement, StateError> {
        let wrong = |what: &str| self.encoding(format!("session {} is {} {what}", row.key, row.state));
        let file = || {
            row.file
                .clone()
                .map(PathBuf::from)
                .ok_or_else(|| wrong("without a conversation"))
        };
        let run = |stored: StoredRun| match stored {
            StoredRun::First { choice } => Ok(Run::First {
                file: row.file.clone().map(PathBuf::from),
                choice,
            }),
            StoredRun::Resume => file().map(|file| Run::Resume { file }),
        };
        let (lifecycle, archived) = match row.state.as_str() {
            "creating" => {
                let Creating { run: stored, step } = self.read("state", &row.detail)?;
                (
                    Lifecycle::Creating {
                        run: run(stored)?,
                        step,
                    },
                    false,
                )
            }
            "live" => (Lifecycle::Live { file: file()? }, false),
            "failed" => {
                let Failed {
                    run: stored,
                    step,
                    error,
                } = self.read("state", &row.detail)?;
                let run = run(stored)?;
                (Lifecycle::Failed { run, step, error }, false)
            }
            "stopped" => {
                let Stopped { archived } = self.read("state", &row.detail)?;
                (Lifecycle::Stopped { file: file()? }, archived)
            }
            other => return Err(self.encoding(format!("session state {other:?}"))),
        };
        let pending = |status, choice| Placement::Worker {
            worker: WorkerPlacement::Pending { status, choice },
        };
        let folder = SessionFolder::read(&row.folder_kind, &row.folder_state, &row.folder_name)
            .ok_or_else(|| wrong(&format!("in a {} {} folder", row.folder_state, row.folder_kind)))?;
        match (folder, archived) {
            (SessionFolder::Source, false) => Ok(Placement::Source { lifecycle }),
            (SessionFolder::Clone { name }, false) => Ok(Placement::Worker {
                worker: WorkerPlacement::Active { name, lifecycle },
            }),
            (SessionFolder::Clone { name }, true) => Ok(Placement::Worker {
                worker: WorkerPlacement::Archived { name, file: file()? },
            }),
            (SessionFolder::Source | SessionFolder::Planned, true) => Err(wrong("archived with no worker")),
            (SessionFolder::Planned, false) => match lifecycle {
                Lifecycle::Creating {
                    run: Run::First { file: None, choice },
                    step,
                } => Ok(pending(PendingWorkerStatus::Creating { step }, choice)),
                Lifecycle::Failed {
                    run: Run::First { file: None, choice },
                    step,
                    error,
                } => Ok(pending(PendingWorkerStatus::Failed { step, error }, choice)),
                Lifecycle::Creating { .. }
                | Lifecycle::Failed { .. }
                | Lifecycle::Live { .. }
                | Lifecycle::Stopped { .. } => Err(wrong("in a worker that isn't made yet")),
            },
        }
    }
}

fn runtime_name(runtime: SessionRuntime) -> &'static str {
    match runtime {
        SessionRuntime::Sandbox => "sandbox",
        SessionRuntime::Host => "host",
    }
}

/// A `sessions` row as stored, with its folder and its conversation's file.
struct Row {
    key: i64,
    folder_kind: String,
    folder_state: String,
    folder_name: String,
    /// Its project's source, or the Assistant's folder.
    source: Option<String>,
    file: Option<String>,
    chat: Option<i64>,
    item: Option<String>,
    title: Option<String>,
    runtime: String,
    state: String,
    detail: String,
    started_by: String,
    started_by_chat: Option<i64>,
    started_by_session: Option<i64>,
    model: Option<String>,
    gates: String,
    reviewers: String,
    created_at: i64,
    updated_at: i64,
    message_at: Option<i64>,
}

impl Row {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Row {
            key: row.get(0)?,
            folder_kind: row.get(1)?,
            folder_state: row.get(2)?,
            folder_name: row.get(3)?,
            source: row.get(4)?,
            file: row.get(5)?,
            chat: row.get(6)?,
            item: row.get(7)?,
            title: row.get(8)?,
            runtime: row.get(9)?,
            state: row.get(10)?,
            detail: row.get(11)?,
            started_by: row.get(12)?,
            started_by_chat: row.get(13)?,
            started_by_session: row.get(14)?,
            model: row.get(15)?,
            gates: row.get(16)?,
            reviewers: row.get(17)?,
            created_at: row.get(18)?,
            updated_at: row.get(19)?,
            message_at: row.get(20)?,
        })
    }
}

/// Checks a draft's size before it's saved.
pub fn check_draft(text: &str) -> Result<(), DraftTooLarge> {
    match text.len() > DRAFT_LIMIT {
        true => Err(DraftTooLarge {
            size: text.len(),
            limit: DRAFT_LIMIT,
        }),
        false => Ok(()),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{
        project::{Base, repository::Repository},
        relations::TrackerItem,
    };

    fn open(dir: &tempfile::TempDir) -> State {
        State::open(&dir.path().join("piton.db")).unwrap()
    }

    pub(in crate::state) fn record(key: SessionKey, placement: Placement) -> Record {
        Record {
            key,
            owner: Default::default(),
            project: "/p/app".into(),
            runtime: SessionRuntime::Host,
            reviewers: Default::default(),
            gates: Default::default(),
            started_by: Default::default(),
            title: Some("Fix login".into()),
            item: Some(TrackerItem {
                id: "github:o/r#1".parse().unwrap(),
                reference: Some("#1".into()),
                title: "Fix login".into(),
                url: None,
            }),
            placement,
            created_at: 5,
            updated_at: 6,
            message_at: None,
            model: None,
        }
    }

    /// Saves a stopped session in the source of `project`, for rows that refer to it.
    pub(in crate::state) fn put_in(state: &State, project: &str, key: SessionKey) {
        let file = PathBuf::from(format!("/s/{key}.jsonl"));
        let lifecycle = Lifecycle::Stopped { file };
        let record = Record {
            project: project.into(),
            ..record(key, Placement::Source { lifecycle })
        };
        state.put_session(&record).unwrap();
    }

    /// A session's reviewers, and a first run's, are kept as a list.
    #[test]
    fn reviewers_are_kept_as_a_list() {
        use crate::pi::models::{Reviewer, ThinkingLevel};
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let choice = ModelChoice {
            reviewers: Reviewer::Follow {
                thinking: Some(ThinkingLevel::Low),
            }
            .into(),
            ..ModelChoice::default()
        };
        let lifecycle = Lifecycle::Creating {
            run: Run::first(choice.clone()),
            step: Step::Title,
        };
        let kept = Record {
            reviewers: choice.reviewers,
            ..record(1, Placement::Source { lifecycle })
        };
        state.put_session(&kept).unwrap();
        let (own, first): (String, String) = state
            .conn()
            .query_row(
                "SELECT reviewers, state_detail -> '$.run.choice.reviewers' FROM sessions",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(own, r#"[{"kind":"follow","thinking":"low"}]"#);
        assert_eq!(first, own);
        assert_eq!(state.sessions().unwrap(), [kept]);
    }

    #[test]
    fn sessions_round_trip_in_every_placement_and_keys_grow() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        assert_eq!(state.max_session_key().unwrap(), None);
        let chat = state.chat_for(&crate::chat::ChatSubject::App, 1).unwrap().id;
        let file = PathBuf::from("/s/a.jsonl");
        let placements = [
            Placement::Source {
                lifecycle: Lifecycle::Live { file: file.clone() },
            },
            Placement::Source {
                lifecycle: Lifecycle::Failed {
                    run: Run::First {
                        file: Some(file.clone()),
                        choice: Box::new(crate::pi::models::ModelChoice::new(
                            Some(crate::pi::models::ModelRef::new("faux", "faux-1")),
                            Some(crate::pi::models::ThinkingLevel::Minimal),
                        )),
                    },
                    step: Step::Prompt,
                    error: StepError::Prompt { message: "no".into() },
                },
            },
            Placement::Worker {
                worker: WorkerPlacement::Pending {
                    status: PendingWorkerStatus::Failed {
                        step: Step::Worker,
                        error: StepError::Interrupted { step: Step::Worker },
                    },
                    choice: Default::default(),
                },
            },
            Placement::Worker {
                worker: WorkerPlacement::Active {
                    name: "fix".into(),
                    lifecycle: Lifecycle::Creating {
                        run: Run::Resume { file: file.clone() },
                        step: Step::Launch,
                    },
                },
            },
            Placement::Worker {
                worker: WorkerPlacement::Archived {
                    name: "fix".into(),
                    file: file.clone(),
                },
            },
            Placement::Source {
                lifecycle: Lifecycle::Creating {
                    run: Run::first(Default::default()),
                    step: Step::Title,
                },
            },
            Placement::Worker {
                worker: WorkerPlacement::Pending {
                    status: PendingWorkerStatus::Creating { step: Step::Title },
                    choice: Default::default(),
                },
            },
            Placement::Worker {
                worker: WorkerPlacement::Active {
                    name: "fix".into(),
                    lifecycle: Lifecycle::Failed {
                        run: Run::Resume { file: file.clone() },
                        step: Step::Launch,
                        error: StepError::FileInUse { session: 1 },
                    },
                },
            },
            Placement::Source {
                lifecycle: Lifecycle::Stopped { file },
            },
        ];
        let saved: Vec<Record> = placements
            .into_iter()
            .enumerate()
            .map(|(key, placement)| record(key as SessionKey + 1, placement))
            .map(|mut record| {
                // Some with their conversation's last message time and their model, some without.
                record.message_at = (record.key % 2 == 0).then_some(1_700_000_000_000 + record.key);
                record.model = (record.key % 2 == 0).then(|| crate::pi::models::SessionModel {
                    model: crate::pi::models::ModelRef::new("claude-code", "claude-opus-5-5"),
                    thinking: crate::pi::models::ThinkingLevel::High,
                });
                // The user's, a chat's, and ones that a chat and a session started, which may be gone.
                record.owner = match record.key {
                    2 => Owner::Chat { chat },
                    _ => Owner::Standalone,
                };
                record.started_by = match record.key {
                    3 => StartedBy::Chat { chat: 99 },
                    4 => StartedBy::Session { session: 98 },
                    _ => StartedBy::User,
                };
                record
            })
            .collect();
        for record in &saved {
            state.put_session(record).unwrap();
        }
        assert_eq!(state.sessions().unwrap(), saved);
        drop(state);
        let state = open(&dir);
        assert_eq!(state.sessions().unwrap(), saved, "after a restart");
        assert_eq!(state.max_session_key().unwrap(), Some(9));
        // What later work asks of the database without reading every session.
        let count = |of: &str| -> i64 {
            let query = format!("SELECT count(*) FROM sessions s JOIN project_folders f ON f.id = s.folder WHERE {of}");
            state.conn().query_row(&query, [], |r| r.get(0)).unwrap()
        };
        assert_eq!((count("f.state = 'planned'"), count("s.chat IS NOT NULL")), (2, 1));
        assert_eq!((count("s.state = 'failed'"), count("f.kind = 'source'")), (3, 4));
        let draft = |key: &str, text: &str, target| Draft {
            key: DraftKey::parse(key).unwrap(),
            text: crate::session::message_text::MessageText::read(text),
            images: vec![crate::session::attachments::Attachment {
                id: "a1".into(),
                mime_type: crate::session::attachments::ImageType::Png,
                size: 3,
            }],
            target,
            updated_at: 9,
        };
        let new = draft(
            "n1",
            "half a thought",
            crate::session::DraftTarget::NewSession {
                project: crate::project::identity::ProjectOnHost {
                    id: crate::project::identity::ProjectId(1),
                    host: state.host_id().unwrap(),
                },
                checkout: crate::session::NewCheckout::NewWorker,
                runtime: SessionRuntime::Sandbox,
                item: None,
                choice: Default::default(),
                gates: Default::default(),
            },
        );
        let session = |key| crate::session::DraftTarget::Session { session: key };
        state.put_draft(&new).unwrap();
        state.put_draft(&draft("s1", "composer", session(1))).unwrap();
        // A session has one draft: another key for it replaces the first.
        state
            .put_draft(&draft("s2", "see [file: src/a.rs] again", session(1)))
            .unwrap();
        assert_eq!(
            state.drafts().unwrap(),
            vec![new.clone(), draft("s2", "see [file: src/a.rs] again", session(1))]
        );
        state.delete_draft(&new.key).unwrap();
        state.delete_session(1).unwrap();
        assert_eq!(state.sessions().unwrap(), saved[1..]);
        assert_eq!(state.drafts().unwrap(), vec![]);
    }

    #[test]
    fn an_unknown_state_is_an_encoding_error() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        state
            .put_session(&record(
                1,
                Placement::Source {
                    lifecycle: Lifecycle::Stopped {
                        file: "/s.jsonl".into(),
                    },
                },
            ))
            .unwrap();
        state
            .conn()
            .execute("UPDATE sessions SET conversation = NULL", [])
            .unwrap();
        assert!(
            matches!(state.sessions(), Err(StateError::Encoding { .. })),
            "stopped on no file"
        );
        state
            .conn()
            .execute(
                "UPDATE sessions SET state = 'failed', state_detail = '{\"step\":\"nap\"}'",
                [],
            )
            .unwrap();
        assert!(
            matches!(state.sessions(), Err(StateError::Encoding { .. })),
            "an unknown step"
        );
        assert!(
            state
                .conn()
                .execute("UPDATE sessions SET state = 'zombie'", [])
                .is_err()
        );
    }

    /// Each session names the very clone it ran in, whatever later had its name.
    #[test]
    fn a_session_keeps_the_folder_it_ran_in() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let file = PathBuf::from("/s/a.jsonl");
        let placed = |key, worker| record(key, Placement::Worker { worker });
        let active = || WorkerPlacement::Active {
            name: "fix".into(),
            lifecycle: Lifecycle::Stopped { file: file.clone() },
        };
        let archived = || WorkerPlacement::Archived {
            name: "fix".into(),
            file: file.clone(),
        };
        let waiting = |status| WorkerPlacement::Pending {
            status,
            choice: Default::default(),
        };
        let folder = |state: &State, key: SessionKey| state.session_folder(key).unwrap().unwrap().0 as i64;
        let planned = |state: &State| -> Vec<i64> {
            state
                .conn()
                .prepare("SELECT id FROM project_folders WHERE state = 'planned'")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        };
        let path = std::path::Path::new("/p/app.workers/fix");
        let mut clones = Vec::new();
        for (key, item) in [(1, "github:o/r#1"), (2, "github:o/r#2")] {
            // It waits for its worker, whose creation fails, and is tried again.
            for status in [
                PendingWorkerStatus::Creating { step: Step::Worker },
                PendingWorkerStatus::Failed {
                    step: Step::Worker,
                    error: StepError::Interrupted { step: Step::Worker },
                },
            ] {
                state.put_session(&placed(key, waiting(status))).unwrap();
                assert_eq!(planned(&state), [folder(&state, key)], "one, whatever is tried");
                assert!(state.workers(std::path::Path::new("/p/app")).unwrap().is_empty());
            }
            let worker = crate::project::WorkerInfo {
                path: path.into(),
                source: "/p/app".into(),
                label: "fix".into(),
                item_id: Some(item.into()),
                base: Base::Recorded { branch: "main".into() },
            };
            let project = state.project_at(&worker.source).unwrap().unwrap().id;
            let repository = Repository::imagined(&worker.path, key);
            let clone = state.worker_made(project, &worker, &repository, key).unwrap().0 as i64;
            state.put_session(&placed(key, active())).unwrap();
            assert_eq!((folder(&state, key), planned(&state)), (clone, vec![]));
            state.worker_deleted(path, key).unwrap();
            state.put_session(&placed(key, archived())).unwrap();
            clones.push(clone);
        }
        drop(state);
        let state = open(&dir);
        for record in state.sessions().unwrap() {
            state.put_session(&record).unwrap();
        }
        assert_eq!([folder(&state, 1), folder(&state, 2)], [clones[0], clones[1]]);
        assert_ne!(clones[0], clones[1]);
        // A session at the source names the source; the Assistant's, its folder, which makes no project.
        let source = Placement::Source {
            lifecycle: Lifecycle::Stopped { file },
        };
        state.put_session(&record(3, source.clone())).unwrap();
        state.use_assistant_folder(std::path::Path::new("/data/chat")).unwrap();
        let assistant = Record {
            project: "/data/chat".into(),
            ..record(4, source)
        };
        state.put_session(&assistant).unwrap();
        let kind = |key| -> (String, Option<i64>) {
            let of = "SELECT kind, project FROM project_folders WHERE id = ?1";
            let row = |r: &rusqlite::Row<'_>| Ok((r.get(0)?, r.get(1)?));
            state.conn().query_row(of, [folder(&state, key)], row).unwrap()
        };
        assert_eq!(kind(3), ("source".into(), Some(1)));
        assert_eq!(kind(4), ("assistant".into(), None));
        assert_eq!(state.sessions().unwrap()[3], assistant);
        // One that's discarded while it waits takes its planned folder along.
        state
            .put_session(&placed(
                5,
                waiting(PendingWorkerStatus::Creating { step: Step::Worker }),
            ))
            .unwrap();
        assert_eq!(planned(&state).len(), 1);
        state.delete_session(5).unwrap();
        assert_eq!(planned(&state), [0; 0]);
    }

    /// The clone vanished without Piton and was made again: a session names the new one once it launches there, and one that
    /// doesn't, or is archived, the one it ran in.
    #[test]
    fn a_session_names_the_clone_it_launches_in() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let (source, path) = (Path::new("/p/app"), Path::new("/p/app.workers/fix"));
        let make = |at| {
            let worker = crate::project::WorkerInfo {
                path: path.into(),
                source: source.into(),
                label: "fix".into(),
                item_id: None,
                base: Base::Recorded { branch: "main".into() },
            };
            let project = state.project_at(source).unwrap().unwrap().id;
            let clone = Repository::imagined(path, at);
            state.worker_made(project, &worker, &clone, at).unwrap()
        };
        let active = |key| {
            let file = PathBuf::from(format!("/s/{key}.jsonl"));
            let worker = WorkerPlacement::Active {
                name: "fix".into(),
                lifecycle: Lifecycle::Stopped { file },
            };
            record(key, Placement::Worker { worker })
        };
        let folder = |key| state.session_folder(key).unwrap().unwrap();
        let first = make(1);
        for key in [1, 2] {
            state.put_session(&active(key)).unwrap();
        }
        state.making_clone(path, 2).unwrap();
        let second = make(3);
        for key in [1, 2] {
            state.put_session(&active(key)).unwrap();
        }
        assert_eq!((folder(1), folder(2)), (first, first), "neither ran there");
        state.session_in_clone(1, path).unwrap();
        state.put_session(&active(1)).unwrap();
        assert_eq!((folder(1), folder(2)), (second, first));
        let archived = WorkerPlacement::Archived {
            name: "fix".into(),
            file: "/s/2.jsonl".into(),
        };
        state
            .put_session(&record(2, Placement::Worker { worker: archived }))
            .unwrap();
        assert_eq!(folder(2), first);
        assert_eq!(state.sessions().unwrap()[0], active(1));
    }

    /// Whatever a failed step says is there after a restart, for whoever explains it or answers it before the retry.
    #[test]
    fn every_failure_is_kept_whole() {
        use crate::{
            project::{
                WorkerRefusal,
                update::{Blocked, UpdateTarget},
            },
            trust::{Resources, TrustNeeded},
        };
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        // With a cause that isn't the default.
        let caused = |kind: &str| -> StepError {
            let error = serde_json::json!({"kind": kind, "message": "bad key", "cause": "settings"});
            serde_json::from_value(error).unwrap()
        };
        let errors = [
            caused("title"),
            caused("launch"),
            StepError::Worker {
                refusal: WorkerRefusal::Failed { message: "no".into() },
            },
            StepError::Worker {
                refusal: WorkerRefusal::ProtectedFilesUpdate(Blocked {
                    into: UpdateTarget::NewWorker {
                        source: "/p/app".into(),
                        worker: "/p/app.workers/fix".into(),
                    },
                    upstream: "origin/main".into(),
                    target: "a".repeat(40).try_into().unwrap(),
                    files: vec![".pi/settings.json".into()],
                }),
            },
            StepError::TrustNeeded {
                needed: Box::new(TrustNeeded {
                    about: crate::config::TrustSubject::Repository,
                    source: "/p/app".into(),
                    repository: 7,
                    asked: crate::trust::Asked::AnotherRepository,
                    grants: Default::default(),
                    resources: Resources {
                        pi: vec![".pi/extensions".into()],
                        mcp_servers: vec!["docs".into()],
                    },
                    added: Default::default(),
                }),
            },
            StepError::Prompt { message: "x".into() },
            StepError::TimedOut {
                step: Step::Launch,
                after_secs: 60,
            },
            StepError::Stopped,
            StepError::Interrupted { step: Step::Title },
            StepError::FileInUse { session: 4 },
        ];
        // At the source, and before the worker exists.
        let saved: Vec<Record> = errors
            .into_iter()
            .flat_map(|error| {
                let lifecycle = Lifecycle::Failed {
                    run: Run::first(Default::default()),
                    step: Step::Launch,
                    error: error.clone(),
                };
                let worker = WorkerPlacement::Pending {
                    status: PendingWorkerStatus::Failed {
                        step: Step::Worker,
                        error,
                    },
                    choice: Default::default(),
                };
                [Placement::Source { lifecycle }, Placement::Worker { worker }]
            })
            .zip(1..)
            .map(|(placement, key)| record(key, placement))
            .collect();
        for record in &saved {
            state.put_session(record).unwrap();
        }
        drop(state);
        assert_eq!(open(&dir).sessions().unwrap(), saved);
    }

    /// What a session was asked for decides whose it is, not what has the path by the time it's saved.
    #[test]
    fn a_new_session_is_the_projects_it_was_asked_for() {
        use crate::project::repository::Repository;
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let stopped = Placement::Source {
            lifecycle: Lifecycle::Stopped {
                file: "/s/a.jsonl".into(),
            },
        };
        let source = record(1, stopped.clone()).project;
        let commits = |of: &str| crate::project::repository::FirstCommits::parse(of);
        let found = |inode, of: &str| {
            let repository = Repository::imagined(&source, inode);
            state.record_source(&repository, commits(of).as_ref()).unwrap()
        };
        let asked = found(10, "mine");
        let by_now = found(20, "theirs");
        assert_ne!(asked.project, by_now.project);
        let waiting = Placement::Worker {
            worker: WorkerPlacement::Pending {
                status: PendingWorkerStatus::Creating { step: Step::Title },
                choice: Default::default(),
            },
        };
        for (key, placement) in [(1, stopped), (2, waiting)] {
            state.create_session(&record(key, placement), None, asked).unwrap();
            assert_eq!(state.session_project(key).unwrap(), asked.project, "session {key}");
        }
        let listed = state.session_projects().unwrap();
        assert_eq!(listed.len(), 2);
        for (key, project) in listed {
            assert_eq!(Some(project.id), asked.project, "session {key} in the list");
            assert_eq!(state.project(project.id).unwrap(), Some(project));
        }
    }

    #[test]
    fn a_deleted_sessions_number_is_never_given_again() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let stopped = |key: SessionKey| {
            let file = PathBuf::from(format!("/s/{key}.jsonl"));
            let lifecycle = Lifecycle::Stopped { file };
            record(key, Placement::Source { lifecycle })
        };
        for key in [3, 7] {
            state.put_session(&stopped(key)).unwrap();
        }
        state.delete_session(7).unwrap();
        drop(state);
        assert_eq!(open(&dir).max_session_key().unwrap(), Some(7));
    }

    /// A save or a deletion that can't finish leaves every row as it was.
    #[test]
    fn a_session_is_saved_and_deleted_whole_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        let on = |file: &str| {
            let lifecycle = Lifecycle::Stopped { file: file.into() };
            record(1, Placement::Source { lifecycle })
        };
        let source = record(
            1,
            Placement::Source {
                lifecycle: Lifecycle::Stopped { file: "/s".into() },
            },
        )
        .project;
        let from = state
            .source_found(&crate::project::repository::Repository::imagined(&source, 7))
            .unwrap();
        state.create_session(&on("/s/a.jsonl"), None, from).unwrap();
        let rows = || -> Vec<i64> {
            ["sessions", "conversations", "session_tracker_items", "project_folders"]
                .iter()
                .map(|table| {
                    let count = format!("SELECT count(*) FROM {table}");
                    state.conn().query_row(&count, [], |r| r.get(0)).unwrap()
                })
                .collect()
        };
        let before = rows();
        // The last write of each: the conversation that's left, and the session's row.
        for trigger in [
            "CREATE TRIGGER full_save BEFORE UPDATE OF ended_at ON conversations WHEN NEW.ended_at IS NOT NULL \
             BEGIN SELECT RAISE (ABORT, 'full'); END",
            "CREATE TRIGGER full_delete BEFORE DELETE ON sessions BEGIN SELECT RAISE (ABORT, 'full'); END",
        ] {
            state.conn().execute(trigger, []).unwrap();
        }
        assert!(state.put_session(&on("/s/b.jsonl")).is_err());
        assert!(state.delete_session(1).is_err());
        assert_eq!((rows(), state.sessions().unwrap()), (before, vec![on("/s/a.jsonl")]));
        // Nothing is left open: the next write is kept.
        let renamed = Record {
            title: Some("New".into()),
            ..on("/s/a.jsonl")
        };
        state.put_session(&renamed).unwrap();
        drop(state);
        assert_eq!(open(&dir).sessions().unwrap(), [renamed]);
    }

    #[test]
    fn drafts_are_bounded() {
        assert!(check_draft("short").is_ok());
        assert!(matches!(
            check_draft(&"x".repeat(DRAFT_LIMIT + 1)),
            Err(DraftTooLarge { limit: DRAFT_LIMIT, .. })
        ));
    }
}
