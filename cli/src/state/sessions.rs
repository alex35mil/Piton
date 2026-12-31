//! Piton sessions in the state database: their records (`sessions`), and their draft text (`drafts`).
//! Rows decode into the session's types at this boundary; a value this binary
//! doesn't know is a typed encoding error.

use std::path::PathBuf;

use rusqlite::{OptionalExtension, params};

use super::{StateError, db::State, sqlite};
use crate::{
    launch::SessionRuntime,
    relations::TrackerItem,
    session::{Draft, DraftKey, Placement, Record, SessionKey},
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

const COLUMNS: &str = "key, project, runtime, title, item, placement, created_at, updated_at, message_at, reviewer, owner, gates, started_by, model";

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

    /// Saves `record`, replacing the one with its key. The folder it runs in is kept from its first save there on, so a
    /// session whose worker was deleted still names it.
    pub fn put_session(&self, record: &Record) -> Result<(), StateError> {
        let kept: Option<Option<i64>> = self
            .conn()
            .query_row(
                "SELECT folder FROM sessions WHERE key = ?1",
                [record.key as i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(|source| sqlite(self.path(), source))?;
        let folder = match kept.flatten() {
            Some(folder) => Some(folder),
            None => self.folder_of(record)?.map(|folder| folder.0 as i64),
        };
        let item = record.item.as_ref().map(|i| self.json(i)).transpose()?;
        self.conn()
            .execute(
                &format!(
                    "INSERT INTO sessions ({COLUMNS}, folder) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15) \
                     ON CONFLICT (key) DO UPDATE SET project = ?2, runtime = ?3, title = ?4, item = ?5, placement = ?6, \
                     created_at = ?7, updated_at = ?8, message_at = ?9, reviewer = ?10, owner = ?11, gates = ?12, \
                     started_by = ?13, model = ?14, folder = ?15"
                ),
                params![
                    record.key as i64,
                    record.project.to_string_lossy(),
                    runtime_name(record.runtime),
                    record.title,
                    item,
                    self.json(&record.placement)?,
                    record.created_at as i64,
                    record.updated_at as i64,
                    record.message_at.map(|t| t as i64),
                    self.json(&record.reviewer)?,
                    self.json(&record.owner)?,
                    self.json(&record.gates)?,
                    self.json(&record.started_by)?,
                    record.model.as_ref().map(|m| self.json(m)).transpose()?,
                    folder,
                ],
            )
            .map_err(|source| sqlite(self.path(), source))?;
        Ok(())
    }

    /// Every saved session.
    pub fn sessions(&self) -> Result<Vec<Record>, StateError> {
        let path = self.path();
        let mut statement = self
            .conn()
            .prepare(&format!("SELECT {COLUMNS} FROM sessions ORDER BY key"))
            .map_err(|source| sqlite(path, source))?;
        let rows: Vec<Row> = statement
            .query_map([], Row::read)
            .and_then(Iterator::collect)
            .map_err(|source| sqlite(path, source))?;
        rows.into_iter().map(|row| self.decode(row)).collect()
    }

    /// Forgets a session, its draft, its flag, its previews, and the items it took up.
    pub fn delete_session(&self, key: SessionKey) -> Result<(), StateError> {
        let conn = self.conn();
        conn.execute("DELETE FROM drafts WHERE session = ?1", params![key as i64])
            .and_then(|_| {
                conn.execute(
                    "DELETE FROM session_tracker_items WHERE session = ?1",
                    params![key as i64],
                )
            })
            .and_then(|_| {
                conn.execute(
                    "DELETE FROM session_workflow_entities WHERE session = ?1",
                    params![key as i64],
                )
            })
            .and_then(|_| conn.execute("DELETE FROM failed_starts WHERE session = ?1", params![key as i64]))
            .and_then(|_| conn.execute("DELETE FROM session_flags WHERE session = ?1", params![key as i64]))
            .and_then(|_| {
                conn.execute(
                    "DELETE FROM preview_comments WHERE preview IN (SELECT id FROM previews WHERE session = ?1)",
                    params![key as i64],
                )
            })
            .and_then(|_| {
                conn.execute(
                    "DELETE FROM preview_revisions WHERE preview IN (SELECT id FROM previews WHERE session = ?1)",
                    params![key as i64],
                )
            })
            .and_then(|_| conn.execute("DELETE FROM previews WHERE session = ?1", params![key as i64]))
            .and_then(|_| conn.execute("DELETE FROM sessions WHERE key = ?1", params![key as i64]))
            .map_err(|source| sqlite(self.path(), source))?;
        Ok(())
    }

    /// The largest saved session key: new keys start above it, so a key is never reused.
    pub fn max_session_key(&self) -> Result<Option<SessionKey>, StateError> {
        self.conn()
            .query_row("SELECT MAX(key) FROM sessions", [], |row| row.get::<_, Option<i64>>(0))
            .map(|key| key.map(|k| k as SessionKey))
            .map_err(|source| sqlite(self.path(), source))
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
        let placement: Placement =
            serde_json::from_str(&row.placement).map_err(|e| self.encoding(format!("session state: {e}")))?;
        let item: Option<TrackerItem> = row
            .item
            .map(|item| serde_json::from_str(&item))
            .transpose()
            .map_err(|e| self.encoding(format!("session item: {e}")))?;
        let runtime = match row.runtime.as_str() {
            "sandbox" => SessionRuntime::Sandbox,
            "host" => SessionRuntime::Host,
            other => return Err(self.encoding(format!("session runtime {other:?}"))),
        };
        Ok(Record {
            key: row.key as SessionKey,
            owner: serde_json::from_str(&row.owner).map_err(|e| self.encoding(format!("session owner: {e}")))?,
            project: PathBuf::from(row.project),
            runtime,
            title: row.title,
            reviewer: serde_json::from_str(&row.reviewer).map_err(|e| self.encoding(e.to_string()))?,
            gates: serde_json::from_str(&row.gates).map_err(|e| self.encoding(format!("session gates: {e}")))?,
            started_by: serde_json::from_str(&row.started_by)
                .map_err(|e| self.encoding(format!("session started_by: {e}")))?,
            item,
            placement,
            created_at: row.created_at as u64,
            updated_at: row.updated_at as u64,
            message_at: row.message_at.map(|t| t as u64),
            model: row
                .model
                .map(|model| serde_json::from_str(&model))
                .transpose()
                .map_err(|e| self.encoding(format!("session model: {e}")))?,
        })
    }
}

fn runtime_name(runtime: SessionRuntime) -> &'static str {
    match runtime {
        SessionRuntime::Sandbox => "sandbox",
        SessionRuntime::Host => "host",
    }
}

/// A `sessions` row as stored.
struct Row {
    key: i64,
    project: String,
    runtime: String,
    title: Option<String>,
    item: Option<String>,
    placement: String,
    created_at: i64,
    updated_at: i64,
    message_at: Option<i64>,
    reviewer: String,
    owner: String,
    gates: String,
    started_by: String,
    model: Option<String>,
}

impl Row {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Row {
            key: row.get(0)?,
            project: row.get(1)?,
            runtime: row.get(2)?,
            title: row.get(3)?,
            item: row.get(4)?,
            placement: row.get(5)?,
            created_at: row.get(6)?,
            updated_at: row.get(7)?,
            message_at: row.get(8)?,
            reviewer: row.get(9)?,
            owner: row.get(10)?,
            gates: row.get(11)?,
            model: row.get(13)?,
            started_by: row.get(12)?,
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
mod tests {
    use super::*;
    use crate::session::{Lifecycle, PendingWorkerStatus, Run, Step, StepError, WorkerPlacement};

    fn open(dir: &tempfile::TempDir) -> State {
        State::open(&dir.path().join("piton.db")).unwrap()
    }

    fn record(key: SessionKey, placement: Placement) -> Record {
        Record {
            key,
            owner: Default::default(),
            project: "/p/app".into(),
            runtime: SessionRuntime::Host,
            reviewer: Default::default(),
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

    #[test]
    fn sessions_round_trip_in_every_placement_and_keys_grow() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        assert_eq!(state.max_session_key().unwrap(), None);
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
                    file,
                },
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
                record
            })
            .collect();
        for record in &saved {
            state.put_session(record).unwrap();
        }
        assert_eq!(state.sessions().unwrap(), saved);
        assert_eq!(state.max_session_key().unwrap(), Some(5));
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
                project: "/p/app".into(),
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
            .execute("UPDATE sessions SET placement = '{\"kind\":\"zombie\"}'", [])
            .unwrap();
        assert!(matches!(state.sessions(), Err(StateError::Encoding { .. })));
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
        let folder = |state: &State, key: SessionKey| -> Option<i64> {
            state
                .conn()
                .query_row("SELECT folder FROM sessions WHERE key = ?1", [key as i64], |r| r.get(0))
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
                assert_eq!(folder(&state, key), None);
            }
            let worker = crate::project::WorkerInfo {
                path: path.into(),
                source: "/p/app".into(),
                label: "fix".into(),
                item_id: Some(item.into()),
                base: crate::project::Base::Recorded { branch: "main".into() },
            };
            let clone = state.worker_made(&worker, key).unwrap().0 as i64;
            state.put_session(&placed(key, active())).unwrap();
            assert_eq!(folder(&state, key), Some(clone));
            state.worker_deleted(path, key).unwrap();
            state.put_session(&placed(key, archived())).unwrap();
            clones.push(clone);
        }
        drop(state);
        let state = open(&dir);
        for record in state.sessions().unwrap() {
            state.put_session(&record).unwrap();
        }
        assert_eq!(
            [folder(&state, 1), folder(&state, 2)],
            [Some(clones[0]), Some(clones[1])]
        );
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
