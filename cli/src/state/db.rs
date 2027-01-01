//! Opening the database, its schema's migrations, and the backup before migrating.
//!
//! `PRAGMA user_version` is the schema version. At open, ordered migrations bring an older database up to date in one
//! transaction, after a `VACUUM INTO` backup of the previous version; a database newer than this binary is refused.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};

use super::{StateError, io, set_owner_only, sqlite};

/// The database file in the daemon's state folder.
pub const FILE: &str = "piton.db";

/// Each migration takes the schema from its index to the next version; the schema version is their count.
pub(super) const MIGRATIONS: &[&str] = &[
    // 1: the host's identity.
    "CREATE TABLE host (id INTEGER PRIMARY KEY CHECK (id = 1), host_id TEXT NOT NULL);",
    // 2: the user's trust decisions, per source checkout: the answer, the grants it was given for (JSON), and when.
    "CREATE TABLE trust (source TEXT PRIMARY KEY, decision TEXT NOT NULL CHECK (decision IN ('trusted', 'declined')), \
     grants TEXT NOT NULL, decided_at TEXT NOT NULL);",
    // 3: Piton sessions (their record, with where they run and their state as one JSON sum type, `state/sessions.rs`),
    // drafts (a prompt box's unsent text and what it's for, a JSON sum type; at most one per session), and the projects
    // sessions were created in. Times are Unix milliseconds.
    "CREATE TABLE sessions (key INTEGER PRIMARY KEY, project TEXT NOT NULL, mode TEXT NOT NULL, title TEXT, \
     item TEXT, placement TEXT NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL); \
     CREATE TABLE drafts (key TEXT PRIMARY KEY, text TEXT NOT NULL, target TEXT NOT NULL, \
     session INTEGER UNIQUE REFERENCES sessions (key), updated_at INTEGER NOT NULL); \
     CREATE TABLE projects (source TEXT PRIMARY KEY, last_used INTEGER NOT NULL);",
    // 4: a draft's images: their listing (JSON, in order; the files are in the state folder's `attachments/`).
    "ALTER TABLE drafts ADD COLUMN images TEXT NOT NULL DEFAULT '[]';",
    // 5: when a session's conversation last moved: its newest message's time (Unix milliseconds), as its pi reported it.
    "ALTER TABLE sessions ADD COLUMN message_at INTEGER;",
    // 6: work relations (`state/relations.rs`, `crate::relations`): tracker items with their last-known Status and Phase
    // (JSON `Kept` values); workflow entities, planned (no directory, no shape) or started, per source checkout, with
    // their parent and branch contract (JSON `WorkflowEntityShape`); their pull requests with last-known state and
    // checks; the log of kept state changes; the tracker items each session took up, in order; and the workers the
    // daemon made.
    "CREATE TABLE tracker_items (id TEXT PRIMARY KEY, reference TEXT, title TEXT NOT NULL, url TEXT, status TEXT, \
     phase TEXT); \
     CREATE TABLE workflow_entities (id INTEGER PRIMARY KEY, source TEXT NOT NULL, directory TEXT, tracker_item TEXT, \
     title TEXT, parent INTEGER, position INTEGER, shape TEXT, plan TEXT, UNIQUE (source, directory), \
     UNIQUE (source, tracker_item), CHECK ((directory IS NULL) = (shape IS NULL)), \
     CHECK ((tracker_item IS NULL) = (title IS NOT NULL))); \
     CREATE INDEX workflow_entities_parent ON workflow_entities (parent); \
     CREATE TABLE pull_requests (repository TEXT NOT NULL, number INTEGER NOT NULL, workflow_entity INTEGER NOT NULL, \
     url TEXT NOT NULL, head TEXT NOT NULL, target TEXT NOT NULL, part INTEGER, part_title TEXT, state TEXT, \
     checks TEXT, recorded_at INTEGER NOT NULL, PRIMARY KEY (repository, number), \
     CHECK ((part IS NULL) = (part_title IS NULL))); \
     CREATE INDEX pull_requests_workflow_entity ON pull_requests (workflow_entity); \
     CREATE TABLE state_changes (id INTEGER PRIMARY KEY AUTOINCREMENT, subject TEXT NOT NULL, change TEXT NOT NULL, \
     source TEXT NOT NULL, at INTEGER NOT NULL); \
     CREATE INDEX state_changes_subject ON state_changes (subject); \
     CREATE TABLE session_tracker_items (session INTEGER NOT NULL, position INTEGER NOT NULL, \
     tracker_item TEXT NOT NULL, taken_at INTEGER NOT NULL, PRIMARY KEY (session, position)); \
     CREATE TABLE workers (path TEXT PRIMARY KEY, source TEXT NOT NULL, item TEXT, base TEXT NOT NULL, \
     created_at INTEGER NOT NULL);",
    // 7: a started workflow entity's workflow state (JSON the pi package's schema defines; the daemon doesn't interpret
    // it), and its revision, which every write of the state compares and bumps.
    "ALTER TABLE workflow_entities ADD COLUMN workflow TEXT; \
     ALTER TABLE workflow_entities ADD COLUMN revision INTEGER NOT NULL DEFAULT 0;",
    // 8: the session runtime, including new-session draft targets. Old sessions follow main for reviews.
    "ALTER TABLE sessions RENAME COLUMN mode TO runtime; \
     ALTER TABLE sessions ADD COLUMN reviewer TEXT NOT NULL DEFAULT '{\"kind\":\"follow\"}'; \
     UPDATE drafts SET target = json_remove(json_set(target, '$.runtime', json_extract(target, '$.mode')), '$.mode') \
     WHERE json_extract(target, '$.kind') = 'new_session' AND json_type(target, '$.mode') IS NOT NULL;",
    // 9: chats (`state/chats.rs`, `crate::chat`): who each session is for (JSON `Owner`: standalone, or a chat's); each
    // chat by its scope (JSON `ChatScope`, unique by `ChatScope::key`) with the session that runs it; its chain of pi
    // files in order, each with when it started, last had a message, and ended, and whether the archive has it; and the
    // archive's full-text index of finished files' turns.
    "ALTER TABLE sessions ADD COLUMN owner TEXT NOT NULL DEFAULT '{\"kind\":\"standalone\"}'; \
     CREATE TABLE chats (id INTEGER PRIMARY KEY, scope_key TEXT NOT NULL UNIQUE, scope TEXT NOT NULL, session INTEGER, \
     created_at INTEGER NOT NULL); \
     CREATE TABLE chat_links (chat INTEGER NOT NULL, position INTEGER NOT NULL, file TEXT NOT NULL, \
     started_at INTEGER NOT NULL, last_message_at INTEGER, ended_at INTEGER, indexed INTEGER NOT NULL DEFAULT 0, \
     PRIMARY KEY (chat, position)); \
     CREATE INDEX chat_links_file ON chat_links (file); \
     CREATE VIRTUAL TABLE chat_archive USING fts5 (text, chat UNINDEXED, file UNINDEXED, turn UNINDEXED, at UNINDEXED);",
    // 10: why a chat's pi file started (`chat::Rotation`'s names): none for a chat's first file, and for the links
    // recorded before this migration, whose reason wasn't kept.
    "ALTER TABLE chat_links ADD COLUMN reason TEXT;",
    // 11: where a chat is (`chat::Place`): listed (NULL), or in its project's History since then (Unix ms), as a
    // parent's chat goes when its worker is deleted.
    "ALTER TABLE chats ADD COLUMN retired_at INTEGER;",
    // 12: which workflow gates wait for the user (`session::gates::Gates`): a session's, saved sessions at today's
    // behavior; a chat's, NULL while it follows the configured defaults.
    "ALTER TABLE sessions ADD COLUMN gates TEXT NOT NULL \
     DEFAULT '{\"plan\":false,\"submit\":true,\"ship\":true}'; \
     ALTER TABLE chats ADD COLUMN gates TEXT;",
    // 13: who started a session (`session::StartedBy`): the user, or a chat's agent; saved sessions are the user's.
    "ALTER TABLE sessions ADD COLUMN started_by TEXT NOT NULL DEFAULT '{\"kind\":\"user\"}';",
    // 14: messages between agents (`state/messages.rs`, `crate::messages`): each with its recipient and sender (JSON
    // `Recipient` and `Sender`, the recipient also as its key for lookups), the sender's name, its kind (JSON
    // `MessageKind`), text, when it was sent (Unix ms), and where its delivery is (JSON `Delivery`); and the chat that
    // started a parent's chat (its agent's `start_session`), which that chat's messages to its parent go to.
    "CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, recipient_key TEXT NOT NULL, recipient TEXT NOT NULL, \
     sender TEXT NOT NULL, sender_name TEXT NOT NULL, kind TEXT NOT NULL, text TEXT NOT NULL, \
     sent_at INTEGER NOT NULL, delivery TEXT NOT NULL); \
     CREATE INDEX messages_recipient ON messages (recipient_key); \
     ALTER TABLE chats ADD COLUMN started_by INTEGER;",
    // 15: the models the user chose for a chat (JSON `pi::models::ModelChoice`), kept across its sessions; NULL while it
    // follows the configured defaults.
    "ALTER TABLE chats ADD COLUMN models TEXT;",
    // 16: a child waiting for the user is no longer one of a child's events (no parent can answer it): its notices go,
    // delivered or not, since a row whose kind no longer decodes would make its recipient's messages unreadable.
    "DELETE FROM messages WHERE json_extract(kind, '$.kind') = 'notice' \
     AND json_extract(kind, '$.event.event') = 'waiting_for_user';",
    // 17: the child events a chat subscribed to beyond the ones always sent (JSON `messages::events::Subscriptions`;
    // NULL: none). A notice is now from the child it's about, and a session's end is no longer an event: notices from
    // the old sender, and ended ones, go, delivered or not, since a row that no longer decodes would make its
    // recipient's messages unreadable.
    "ALTER TABLE chats ADD COLUMN child_events TEXT;
     DELETE FROM messages WHERE json_extract(sender, '$.kind') = 'piton' \
     OR json_extract(kind, '$.event.event') = 'ended';",
    // 18: any standalone session starts sessions, not only a thread (`session::StartedBy::Session`): a session a thread
    // started is recorded as started by that session.
    "UPDATE sessions SET started_by = json_set(started_by, '$.kind', 'session') \
     WHERE json_extract(started_by, '$.kind') = 'thread';",
    // 19: the model and thinking level a session runs with, as its pi last reported them (JSON
    // `pi::models::SessionModel`; NULL until it reported one): every launch passes it.
    "ALTER TABLE sessions ADD COLUMN model TEXT;",
    // 20: the user's devices that take notifications (`state/devices.rs`): each by its app's own id, with where to reach
    // it (JSON `notifications::relay::Address`); and the sessions whose notification the user hasn't dealt with, with when
    // the newest was made (Unix ms).
    "CREATE TABLE devices (id TEXT PRIMARY KEY, address TEXT NOT NULL, registered_at INTEGER NOT NULL); \
     CREATE TABLE open_notifications (session INTEGER PRIMARY KEY, at INTEGER NOT NULL);",
    // 21: the same sessions, kept whether or not a device was told: the ones where something happened the user hasn't
    // seen, with when the newest did (Unix ms).
    "ALTER TABLE open_notifications RENAME TO unread_sessions;",
    // 22: the processes a session's command started that wouldn't end (`state/processes.rs`), each by its pid and when it
    // started (Unix microseconds), with the command's text (NULL: the session's pi started it).
    "CREATE TABLE surviving_processes (pid INTEGER NOT NULL, started INTEGER NOT NULL, session INTEGER NOT NULL, \
     name TEXT NOT NULL, command TEXT, PRIMARY KEY (pid, started));",
    // 23: what a parent's item was found to be when its chat was started or opened (JSON `relations::ParentKind`): how
    // the list shows a parent the relations don't record yet; NULL for the other chats, and until one is.
    "ALTER TABLE chats ADD COLUMN parent_kind TEXT;",
    // 24: the sessions whose start failed and that don't run yet (`state/failed_starts.rs`), each with what's kept about
    // it (JSON `session::failed_start::FailedStart`): when the user is told, that they were, or that it was retried.
    "CREATE TABLE failed_starts (session INTEGER PRIMARY KEY, start TEXT NOT NULL);",
    // 25: the worker deletions that aren't over (`state/worker_deletions.rs`), each by where its clone is moved (JSON
    // `project::deletion::WorkerDeletion`).
    "CREATE TABLE worker_deletions (aside TEXT PRIMARY KEY, deletion TEXT NOT NULL);",
    // 26: the sessions the user flagged (`state/flags.rs`), each with its kind's key (`session::flag::FlagKey`), its
    // note, and when it was flagged or last edited (Unix ms).
    "CREATE TABLE session_flags (session INTEGER PRIMARY KEY, kind TEXT NOT NULL, note TEXT, at INTEGER NOT NULL);",
    // 27: what sessions' agents showed the user (`state/previews.rs`, `crate::previews`): each preview by its session and
    // title, with the newest revision the user opened; and its revisions, each with when it was shown (Unix ms), its
    // variants (JSON), and the folder its pages are in (in the state folder's `previews/`).
    "CREATE TABLE previews (id INTEGER PRIMARY KEY AUTOINCREMENT, session INTEGER NOT NULL, title TEXT NOT NULL, \
     seen INTEGER NOT NULL DEFAULT 0, UNIQUE (session, title)); \
     CREATE TABLE preview_revisions (preview INTEGER NOT NULL, number INTEGER NOT NULL, at INTEGER NOT NULL, \
     variants TEXT NOT NULL, folder TEXT NOT NULL, PRIMARY KEY (preview, number));",
    // 28: the user's comments on previews (`state/preview_comments.rs`, `crate::previews::comments`), each with the app's
    // key for it, its place (revision, variant, size and target as JSON), its text, when it was made and sent (Unix ms;
    // NULL: a draft), the message it went with, and the agent's answer with the revision it came with; and how often each
    // preview's changed.
    "CREATE TABLE preview_comments (preview INTEGER NOT NULL, number INTEGER NOT NULL, key TEXT NOT NULL, \
     revision INTEGER NOT NULL, variant INTEGER NOT NULL, size TEXT NOT NULL, target TEXT NOT NULL, \
     text TEXT NOT NULL, at INTEGER NOT NULL, sent_at INTEGER, sent_with TEXT, answered_in INTEGER, answer TEXT, \
     PRIMARY KEY (preview, number), UNIQUE (preview, key)); \
     CREATE INDEX preview_comments_sent_with ON preview_comments (sent_with); \
     ALTER TABLE previews ADD COLUMN changes INTEGER NOT NULL DEFAULT 0;",
    // 29: the project apps (`state/project_apps.rs`): the live ones, each with what it was started with (JSON
    // `project_apps::Spec`) and its processes (JSON, each by its pid and when it started, Unix microseconds); and the
    // ones the user always allows on the host, each with exactly the definition they saw (JSON `ProjectAppDefinition`).
    "CREATE TABLE app_runs (id TEXT PRIMARY KEY, spec TEXT NOT NULL, processes TEXT NOT NULL); \
     CREATE TABLE app_run_host_answers (source TEXT NOT NULL, name TEXT NOT NULL, definition TEXT NOT NULL, \
     PRIMARY KEY (source, name));",
    // 30: a comment's target says what it's on (`crate::target`): every one so far is on a page.
    "UPDATE preview_comments SET target = json_set(target, '$.on', 'page');",
    // 31: what starts a run is one part of its definition (`Launch`): a row that no longer decodes would keep every run a
    // killed daemon left from being ended. The answers for the old definitions are asked for again.
    "DELETE FROM app_runs; DELETE FROM app_run_host_answers;",
    // 32: a draft's text is its parts (JSON `session::message_text::MessageText`), so it can have references.
    "UPDATE drafts SET text = CASE text WHEN '' THEN '[]' ELSE json_array(json_object('text', text)) END;",
    // 33: the merge queues (`state/merge_queue.rs`): for each branch agents ship into, who's in line, in order (JSON
    // `merge_queue::Queue`).
    "CREATE TABLE merge_queues (repository TEXT NOT NULL, branch TEXT NOT NULL, entries TEXT NOT NULL, \
     PRIMARY KEY (repository, branch));",
    // 34: where each started entity's work stands (JSON `relations::stage::Stage`), in place of the tracker's Phase, with
    // the entity each session works on (a local Task has no item to find it by). A stage starts from what was kept: the
    // Status, else the Phase, else whether a plan was published.
    "ALTER TABLE workflow_entities ADD COLUMN stage TEXT; \
     UPDATE workflow_entities SET stage = COALESCE((SELECT CASE \
         WHEN json_extract(i.status, '$.value.lifecycle') = 'done' THEN '{\"stage\":\"closed\",\"outcome\":\"done\"}' \
         WHEN json_extract(i.status, '$.value.lifecycle') = 'canceled' THEN '{\"stage\":\"closed\",\"outcome\":\"canceled\"}' \
         WHEN json_extract(i.status, '$.value.lifecycle') = 'in_review' \
           OR json_extract(i.phase, '$.value') = 'self_review' \
           THEN '{\"stage\":\"ready\",\"content\":{\"kind\":\"unread\"}}' \
         WHEN json_extract(i.phase, '$.value') = 'execution' THEN '{\"stage\":\"implementing\"}' \
         WHEN json_extract(i.phase, '$.value') = 'planning' THEN '{\"stage\":\"planning\"}' \
       END FROM tracker_items i WHERE i.id = workflow_entities.tracker_item), \
       CASE WHEN plan IS NULL THEN '{\"stage\":\"planning\"}' ELSE '{\"stage\":\"implementing\"}' END) \
     WHERE shape IS NOT NULL; \
     CREATE TABLE session_workflow_entities (session INTEGER PRIMARY KEY, workflow_entity INTEGER NOT NULL); \
     INSERT INTO session_workflow_entities (session, workflow_entity) \
       SELECT t.session, e.id FROM session_tracker_items t \
       JOIN sessions s ON s.key = t.session \
       JOIN workflow_entities e ON e.tracker_item = t.tracker_item AND e.source = s.project AND e.shape IS NOT NULL \
       WHERE t.position = (SELECT MAX(position) FROM session_tracker_items WHERE session = t.session); \
     DELETE FROM state_changes WHERE json_extract(change, '$.kind') = 'phase'; \
     ALTER TABLE tracker_items DROP COLUMN phase;",
    // 35: finished work's stage says how it finished: `shipped` or `canceled`, in place of `closed` with an outcome; what
    // each entity's Status owes the tracker (JSON `relations::Publication`; none: nothing), and the Status it moved to that
    // its parent hasn't been told (a `Lifecycle`'s name).
    "UPDATE workflow_entities SET stage = CASE json_extract(stage, '$.outcome') \
       WHEN 'done' THEN '{\"stage\":\"shipped\"}' ELSE '{\"stage\":\"canceled\"}' END \
     WHERE json_extract(stage, '$.stage') = 'closed'; \
     ALTER TABLE workflow_entities ADD COLUMN publication TEXT; \
     ALTER TABLE workflow_entities ADD COLUMN moved_to TEXT;",
    // 36: the open blockers of each started entity (`state/blockers.rs`): what blocks it (JSON
    // `relations::blocker::BlockerKey`), and whether it waits for that or the user waived it (JSON `Hold`).
    "CREATE TABLE workflow_entity_blockers (workflow_entity INTEGER NOT NULL, blocker TEXT NOT NULL, hold TEXT NOT NULL, \
     PRIMARY KEY (workflow_entity, blocker));",
];

/// Tables whose rows are this host's identity rather than state an import would lose.
const IDENTITY_TABLES: &[&str] = &["host"];

pub struct State {
    path: PathBuf,
    conn: Connection,
    /// [`State::trust_changes`].
    trust_changes: std::cell::Cell<u64>,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl State {
    /// Opens (creating when absent) and migrates the database at `path`.
    pub fn open(path: &Path) -> Result<Self, StateError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|source| io(dir, source))?;
        }
        let conn = Connection::open(path).map_err(|source| sqlite(path, source))?;
        set_owner_only(path)?;
        let mut state = Self {
            path: path.to_path_buf(),
            conn,
            trust_changes: Default::default(),
        };
        state
            .conn
            .pragma_update(None, "journal_mode", "WAL")
            .map_err(|source| sqlite(path, source))?;
        state.migrate(MIGRATIONS)?;
        state.ensure_host()?;
        Ok(state)
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn conn(&self) -> &Connection {
        &self.conn
    }

    fn version(&self) -> Result<i64, StateError> {
        self.conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|source| sqlite(&self.path, source))
    }

    fn migrate(&mut self, migrations: &[&str]) -> Result<(), StateError> {
        let found = self.version()?;
        let supported = migrations.len() as i64;
        if found > supported {
            return Err(StateError::Newer {
                path: self.path.clone(),
                found,
                supported,
            });
        }
        if found == supported {
            return Ok(());
        }
        // A database with data gets a copy of its previous version first; a new one has nothing to keep. Only the
        // latest copy is kept.
        if found > 0 {
            let backup = backup_path(&self.path, found);
            let _ = std::fs::remove_file(&backup);
            self.conn
                .execute("VACUUM INTO ?1", params![backup.to_string_lossy()])
                .map_err(|source| sqlite(&self.path, source))?;
            for older in 1..found {
                let _ = std::fs::remove_file(backup_path(&self.path, older));
            }
        }
        let path = self.path.clone();
        let tx = self.conn.transaction().map_err(|source| sqlite(&path, source))?;
        for migration in &migrations[found as usize..] {
            tx.execute_batch(migration).map_err(|source| sqlite(&path, source))?;
        }
        tx.pragma_update(None, "user_version", supported)
            .map_err(|source| sqlite(&path, source))?;
        tx.commit().map_err(|source| sqlite(&path, source))
    }

    fn ensure_host(&self) -> Result<(), StateError> {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO host (id, host_id) VALUES (1, ?1)",
                params![new_host_id(&self.path)?],
            )
            .map_err(|source| sqlite(&self.path, source))?;
        Ok(())
    }

    /// This host's identity: stable for the database's life, carried over by export and import, so clients see a
    /// replacement Mac as the same host.
    pub fn host_id(&self) -> Result<String, StateError> {
        self.conn
            .query_row("SELECT host_id FROM host WHERE id = 1", [], |row| row.get(0))
            .map_err(|source| sqlite(&self.path, source))
    }

    /// What's recorded for `key`; `None` when there's nothing.
    pub fn trust(&self, key: TrustKey<'_>) -> Result<Option<TrustRecord>, StateError> {
        read_trust(&self.conn, &self.path, key)
    }

    /// How often what's recorded about trust was written since the database was opened, a write that failed left out: what the session list shows of the
    /// settings is worked out again after a change.
    pub fn trust_changes(&self) -> u64 {
        self.trust_changes.get()
    }

    fn trust_changed(&self) {
        self.trust_changes.set(self.trust_changes.get() + 1);
    }

    /// Records what's known for `key`, replacing anything earlier.
    pub fn set_trust(&self, key: TrustKey<'_>, record: &TrustRecord) -> Result<(), StateError> {
        self.write_trust(key, record)?;
        self.trust_changed();
        Ok(())
    }

    /// Forgets what's recorded for `key`: the next launch there looks, or asks, again. Whether there was something.
    pub fn reset_trust(&self, key: TrustKey<'_>) -> Result<bool, StateError> {
        let removed = self.delete_trust(key)?;
        self.trust_changed();
        Ok(removed)
    }

    fn write_trust(&self, key: TrustKey<'_>, record: &TrustRecord) -> Result<(), StateError> {
        let grants = serde_json::to_string(&record.grants).map_err(|e| StateError::Encoding {
            path: self.path.clone(),
            reason: e.to_string(),
        })?;
        self.conn
            .execute(
                "INSERT INTO trust (source, decision, grants, decided_at) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT (source) DO UPDATE SET decision = ?2, grants = ?3, decided_at = ?4",
                params![key.source(), record.decision.name(), grants, record.decided_at],
            )
            .map_err(|source| sqlite(&self.path, source))?;
        Ok(())
    }

    fn delete_trust(&self, key: TrustKey<'_>) -> Result<bool, StateError> {
        self.conn
            .execute("DELETE FROM trust WHERE source = ?1", params![key.source()])
            .map(|n| n > 0)
            .map_err(|source| sqlite(&self.path, source))
    }

    /// Records each of `records`, or forgets the key of one that's `None`: all of them, or none when one fails.
    pub fn replace_trust(&self, records: &[(TrustKey<'_>, Option<TrustRecord>)]) -> Result<(), StateError> {
        let failed = |source| sqlite(&self.path, source);
        // Dropped without a commit, it's rolled back.
        let tx = self.conn.unchecked_transaction().map_err(failed)?;
        for (key, record) in records {
            match record {
                Some(record) => self.write_trust(*key, record)?,
                None => self.delete_trust(*key).map(drop)?,
            }
        }
        tx.commit().map_err(failed)?;
        self.trust_changed();
        Ok(())
    }

    /// The tables with rows besides this host's identity: state an import over this database would lose.
    pub(super) fn tables_with_state(&self) -> Result<Vec<String>, StateError> {
        let path = &self.path;
        let mut statement = self
            .conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
            .map_err(|source| sqlite(path, source))?;
        let names: Vec<String> = statement
            .query_map([], |row| row.get(0))
            .and_then(Iterator::collect)
            .map_err(|source| sqlite(path, source))?;
        // A full-text index's own tables (`<index>_data`, `_config`, ...) hold rows even when it's empty: its virtual
        // table stands for them.
        let virtual_tables: Vec<String> = self
            .conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND sql LIKE 'CREATE VIRTUAL TABLE%'")
            .and_then(|mut s| s.query_map([], |row| row.get(0)).and_then(Iterator::collect))
            .map_err(|source| sqlite(path, source))?;
        let mut with_rows = Vec::new();
        for name in names {
            let shadow = virtual_tables
                .iter()
                .any(|v| name.strip_prefix(v.as_str()).is_some_and(|rest| rest.starts_with('_')));
            if IDENTITY_TABLES.contains(&name.as_str()) || shadow {
                continue;
            }
            let any: bool = self
                .conn
                .query_row(&format!("SELECT EXISTS (SELECT 1 FROM \"{name}\")"), [], |row| {
                    row.get(0)
                })
                .map_err(|source| sqlite(path, source))?;
            if any {
                with_rows.push(name);
            }
        }
        Ok(with_rows)
    }
}

/// What a row of `trust` is about. Each kind has its own form of `source`, so no two share a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustKey<'a> {
    /// The user's answer for a source checkout: its path.
    Repository(&'a Path),
    /// The user's answer for the settings of a folder above projects.
    Folder(&'a Path),
    /// No answer: a project's local file was seen in its repository. Kept as declined, with no grants.
    CameWithGit(&'a Path),
    /// The user's answer for the fnox files of a repository in a project, while they hold these contents.
    Fnox { project: &'a Path, contents: &'a str },
}

impl TrustKey<'_> {
    /// A path is absolute, so a prefixed one is never a repository's.
    fn source(self) -> String {
        match self {
            TrustKey::Repository(source) => source.to_string_lossy().into_owned(),
            TrustKey::Folder(folder) => format!("folder:{}", folder.display()),
            TrustKey::CameWithGit(file) => format!("git:{}", file.display()),
            TrustKey::Fnox { project, contents } => format!("fnox:{contents}:{}", project.display()),
        }
    }
}

/// What the user decided about a repository's grants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Trusted,
    Declined,
}

impl Decision {
    fn name(self) -> &'static str {
        match self {
            Decision::Trusted => "trusted",
            Decision::Declined => "declined",
        }
    }
}

/// One recorded decision: the answer, the grants the user was shown when giving it, and when (RFC 3339, UTC).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustRecord {
    pub decision: Decision,
    pub grants: crate::config::Grants,
    pub decided_at: String,
}

/// What's recorded for `key` in an open database (also used read-only, outside the daemon).
pub(super) fn read_trust(conn: &Connection, path: &Path, key: TrustKey<'_>) -> Result<Option<TrustRecord>, StateError> {
    use rusqlite::OptionalExtension;
    let row: Option<(String, String, String)> = conn
        .query_row(
            "SELECT decision, grants, decided_at FROM trust WHERE source = ?1",
            params![key.source()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|e| sqlite(path, e))?;
    let Some((decision, grants, decided_at)) = row else {
        return Ok(None);
    };
    let corrupt = |reason: String| StateError::Encoding {
        path: path.to_path_buf(),
        reason,
    };
    let decision = match decision.as_str() {
        "trusted" => Decision::Trusted,
        "declined" => Decision::Declined,
        other => return Err(corrupt(format!("trust decision {other:?}"))),
    };
    let grants = serde_json::from_str(&grants).map_err(|e| corrupt(format!("trusted grants: {e}")))?;
    Ok(Some(TrustRecord {
        decision,
        grants,
        decided_at,
    }))
}

/// The copy of schema version `version` kept before migrating past it.
fn backup_path(path: &Path, version: i64) -> PathBuf {
    PathBuf::from(format!("{}.v{version}.bak", path.display()))
}

/// 128 random bits, hex.
fn new_host_id(path: &Path) -> Result<String, StateError> {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut random| random.read_exact(&mut bytes))
        .map_err(|source| io(path, source))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db(dir: &tempfile::TempDir) -> PathBuf {
        dir.path().join("state").join(FILE)
    }

    #[test]
    fn creates_and_keeps_the_host_across_opens() {
        let dir = tempfile::tempdir().unwrap();
        let path = db(&dir);
        let state = State::open(&path).unwrap();
        let host = state.host_id().unwrap();
        assert_eq!(host.len(), 32);
        drop(state);

        // A restart: same host.
        let state = State::open(&path).unwrap();
        assert_eq!(state.host_id().unwrap(), host);
        assert_eq!(state.version().unwrap(), MIGRATIONS.len() as i64);
        assert!(state.tables_with_state().unwrap().is_empty());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        // A new database has nothing to back up.
        assert!(!backup_path(&path, 0).exists());
    }

    /// A write that fails changes nothing, so nothing is worked out again for it.
    #[test]
    fn only_writes_of_trust_that_worked_count() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&db(&dir)).unwrap();
        let key = TrustKey::CameWithGit(Path::new("/Users/a/repo/.piton/config.local.toml"));
        let record = crate::trust::sighting();
        assert_eq!(state.trust_changes(), 0);
        state.set_trust(key, &record).unwrap();
        assert_eq!(state.trust_changes(), 1);
        state.conn.execute_batch("PRAGMA query_only = 1").unwrap();
        assert!(state.set_trust(key, &record).is_err());
        assert!(state.reset_trust(key).is_err());
        assert_eq!(state.trust_changes(), 1);
        state.conn.execute_batch("PRAGMA query_only = 0").unwrap();
        state.reset_trust(key).unwrap();
        assert_eq!(state.trust_changes(), 2);
    }

    #[test]
    fn keeps_trust_per_source() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&db(&dir)).unwrap();
        let path = Path::new("/Users/a/repo");
        let source = TrustKey::Repository(path);
        assert_eq!(state.trust(source).unwrap(), None);
        let record = TrustRecord {
            decision: Decision::Trusted,
            grants: [crate::config::GrantEntry::item("sandbox.presets", "rust")].into(),
            decided_at: "2026-11-24T00:00:00Z".into(),
        };
        state.set_trust(source, &record).unwrap();
        assert_eq!(state.trust(source).unwrap(), Some(record.clone()));
        assert_eq!(
            state.trust(TrustKey::Repository(Path::new("/Users/a/other"))).unwrap(),
            None
        );
        assert_eq!(state.trust(TrustKey::Folder(path)).unwrap(), None);
        assert_eq!(state.trust(TrustKey::CameWithGit(path)).unwrap(), None);
        let declined = TrustRecord {
            decision: Decision::Declined,
            grants: Default::default(),
            decided_at: "2026-11-25T00:00:00Z".into(),
        };
        state.set_trust(TrustKey::Folder(path), &record).unwrap();
        state.set_trust(source, &declined).unwrap();
        assert_eq!(state.trust(source).unwrap(), Some(declined));
        assert_eq!(state.tables_with_state().unwrap(), ["trust"]);
        assert!(state.reset_trust(source).unwrap());
        assert!(!state.reset_trust(source).unwrap());
        assert_eq!(state.trust(source).unwrap(), None);
        assert_eq!(state.trust(TrustKey::Folder(path)).unwrap(), Some(record));
    }

    /// The second record can't be written: the first one's change goes too.
    #[test]
    fn trust_is_replaced_whole_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&db(&dir)).unwrap();
        let [first, second] = ["/r/a", "/r/b"].map(|file| TrustKey::CameWithGit(Path::new(file)));
        let record = |decision| TrustRecord {
            decision,
            grants: Default::default(),
            decided_at: "2026-12-31T00:00:00Z".into(),
        };
        let (before, after) = (record(Decision::Declined), record(Decision::Trusted));
        state.set_trust(first, &before).unwrap();
        state
            .conn
            .execute_batch(
                "CREATE TEMP TRIGGER full BEFORE INSERT ON trust WHEN NEW.source = 'git:/r/b' \
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END",
            )
            .unwrap();
        let claims = [(first, Some(after.clone())), (second, Some(after.clone()))];
        let changes = state.trust_changes();
        assert!(state.replace_trust(&claims).is_err());
        assert_eq!(state.trust_changes(), changes, "nothing changed");
        assert_eq!(state.trust(first).unwrap(), Some(before));
        assert_eq!(state.trust(second).unwrap(), None);
        state.conn.execute_batch("DROP TRIGGER full").unwrap();
        state.replace_trust(&claims).unwrap();
        assert_eq!(state.trust_changes(), changes + 1);
        assert_eq!(state.trust(second).unwrap(), Some(after.clone()));
        state.replace_trust(&[(first, None), (second, Some(after))]).unwrap();
        assert_eq!(state.trust(first).unwrap(), None);
    }

    /// A database from before trust was kept gets the table, keeping its host.
    #[test]
    fn migrates_the_first_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = db(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        conn.execute("INSERT INTO host (id, host_id) VALUES (1, 'h')", [])
            .unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        drop(conn);
        let state = State::open(&path).unwrap();
        assert_eq!(state.host_id().unwrap(), "h");
        assert_eq!(state.trust(TrustKey::Repository(Path::new("/r"))).unwrap(), None);
        assert!(backup_path(&path, 1).exists());
    }

    #[test]
    fn migrates_new_session_targets_without_applying_new_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = db(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(&path).unwrap();
        for migration in &MIGRATIONS[..7] {
            conn.execute_batch(migration).unwrap();
        }
        conn.execute("INSERT INTO drafts (key,text,target,updated_at) VALUES ('draft','hello',?1,10)",
            [r#"{"kind":"new_session","project":"/app","checkout":{"kind":"source"},"mode":"host","choice":{"thinking":"high"}}"#]).unwrap();
        conn.pragma_update(None, "user_version", 7).unwrap();
        drop(conn);
        let state = State::open(&path).unwrap();
        let drafts = state.drafts().unwrap();
        assert_eq!(
            drafts[0].text,
            crate::session::message_text::MessageText::plain("hello")
        );
        let target = serde_json::to_value(&drafts[0].target).unwrap();
        assert_eq!(target["runtime"], "host");
        assert_eq!(target["choice"]["thinking"], "high");
        assert_eq!(target["choice"]["reviewer"]["kind"], "follow");
        assert!(target.get("mode").is_none());
    }

    /// A database at version 11 with a session: it gets today's gates (booleans) and was started by the user.
    #[test]
    fn migrates_version_11_sessions_to_gates_and_their_starter() {
        let dir = tempfile::tempdir().unwrap();
        let path = db(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(&path).unwrap();
        for migration in &MIGRATIONS[..11] {
            conn.execute_batch(migration).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO host (id, host_id) VALUES (1, 'h'); \
             INSERT INTO sessions (key, project, runtime, title, placement, created_at, updated_at) VALUES \
             (3, '/p/app', 'sandbox', 't', \
             '{\"kind\":\"source\",\"lifecycle\":{\"state\":\"stopped\",\"file\":\"/s.jsonl\"}}', 1, 2);",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 11).unwrap();
        drop(conn);

        let state = State::open(&path).unwrap();
        assert_eq!(state.version().unwrap(), MIGRATIONS.len() as i64);
        let sessions = state.sessions().unwrap();
        assert_eq!(sessions[0].gates, crate::session::gates::Gates::default());
        assert_eq!(sessions[0].started_by, crate::session::StartedBy::User);
    }

    /// A database at version 29 with comments on a page: each target says it's on one.
    #[test]
    fn migrates_version_29_targets_to_what_they_are_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = db(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(&path).unwrap();
        for migration in &MIGRATIONS[..29] {
            conn.execute_batch(migration).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO host (id, host_id) VALUES (1, 'h'); \
             INSERT INTO preview_comments (preview, number, key, revision, variant, size, target, text, at) VALUES \
             (1, 1, 'a', 1, 0, '{}', '{\"kind\":\"position\",\"x\":1.0,\"y\":2.0}', 't', 1), \
             (1, 2, 'b', 1, 0, '{}', '{\"kind\":\"element\",\"tag\":\"p\",\"selector\":\"p\",\
             \"bounds\":{\"x\":0.0,\"y\":0.0,\"width\":1.0,\"height\":1.0}}', 't', 1);",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 29).unwrap();
        drop(conn);

        let state = State::open(&path).unwrap();
        let mut rows = state
            .conn
            .prepare("SELECT target FROM preview_comments ORDER BY number")
            .unwrap();
        let described: Vec<String> = rows
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .map(|target| {
                serde_json::from_str::<crate::target::Target>(&target.unwrap())
                    .unwrap()
                    .described()
            })
            .collect();
        assert_eq!(described, ["the point 1, 2 of the page", "p (selector `p`)"]);
    }

    /// A database at version 15 with a waiting-for-user notice among a chat's messages: the notice goes, and the chat's
    /// other messages read.
    #[test]
    fn migrates_version_15_messages_without_waiting_for_user_notices() {
        let dir = tempfile::tempdir().unwrap();
        let path = db(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(&path).unwrap();
        for migration in &MIGRATIONS[..15] {
            conn.execute_batch(migration).unwrap();
        }
        let insert = |kind: &str, text: &str| {
            format!(
                "INSERT INTO messages (recipient_key, recipient, sender, sender_name, kind, text, sent_at, delivery) \
                 VALUES ('chat:4', '{{\"kind\":\"chat\",\"chat\":4}}', \
                 '{{\"kind\":\"agent\",\"session\":7,\"chat\":null}}', '#7', '{kind}', \
                 '{text}', 1, '{{\"state\":\"waiting\"}}');"
            )
        };
        conn.execute_batch(&format!(
            "INSERT INTO host (id, host_id) VALUES (1, 'h'); {} {}",
            insert(
                "{\"kind\":\"notice\",\"event\":{\"event\":\"waiting_for_user\"}}",
                "waits"
            ),
            insert("{\"kind\":\"message\"}", "done"),
        ))
        .unwrap();
        conn.pragma_update(None, "user_version", 15).unwrap();
        drop(conn);

        let state = State::open(&path).unwrap();
        assert_eq!(state.version().unwrap(), MIGRATIONS.len() as i64);
        let waiting = state
            .undelivered_messages(crate::messages::Recipient::Chat { chat: 4 })
            .unwrap();
        assert_eq!(waiting.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), ["done"]);
    }

    /// A database at version 16 with notices from the old sender, and an ended one: they go, the chat's other messages
    /// read, and its chats subscribe to nothing.
    #[test]
    fn migrates_version_16_notices_to_their_child_sender() {
        let dir = tempfile::tempdir().unwrap();
        let path = db(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(&path).unwrap();
        for migration in &MIGRATIONS[..16] {
            conn.execute_batch(migration).unwrap();
        }
        let insert = |sender: &str, kind: &str, text: &str| {
            format!(
                "INSERT INTO messages (recipient_key, recipient, sender, sender_name, kind, text, sent_at, delivery) \
                 VALUES ('chat:4', '{{\"kind\":\"chat\",\"chat\":4}}', '{sender}', 'x', '{kind}', '{text}', 1, \
                 '{{\"state\":\"delivered\",\"at\":2}}');"
            )
        };
        let piton = "{\"kind\":\"piton\"}";
        let agent = "{\"kind\":\"agent\",\"session\":7,\"chat\":null}";
        conn.execute_batch(&format!(
            "INSERT INTO host (id, host_id) VALUES (1, 'h'); \
             INSERT INTO chats (id, scope_key, scope, created_at) VALUES (4, 'app', '{{\"kind\":\"app\"}}', 1); {} {} {}",
            insert(
                piton,
                "{\"kind\":\"notice\",\"event\":{\"event\":\"status\",\"status\":{\"kind\":\"lifecycle\",\"lifecycle\":\"done\"}}}",
                "done notice"
            ),
            insert(piton, "{\"kind\":\"notice\",\"event\":{\"event\":\"ended\"}}", "ended"),
            insert(agent, "{\"kind\":\"message\"}", "done"),
        ))
        .unwrap();
        conn.pragma_update(None, "user_version", 16).unwrap();
        drop(conn);

        let state = State::open(&path).unwrap();
        assert_eq!(state.version().unwrap(), MIGRATIONS.len() as i64);
        let left: Vec<String> = state
            .conn()
            .prepare("SELECT text FROM messages ORDER BY id")
            .and_then(|mut s| s.query_map([], |row| row.get(0)).and_then(Iterator::collect))
            .unwrap();
        assert_eq!(left, ["done"]);
        assert_eq!(state.message(3).unwrap().unwrap().text, "done");
        assert_eq!(
            state.chat_subscriptions(4).unwrap(),
            crate::messages::events::Subscriptions::default()
        );
    }

    /// A database at version 17 with a session a thread started: it's recorded as started by that session; the others
    /// keep who started them.
    #[test]
    fn migrates_version_17_thread_starts_to_session_starts() {
        let dir = tempfile::tempdir().unwrap();
        let path = db(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(&path).unwrap();
        for migration in &MIGRATIONS[..17] {
            conn.execute_batch(migration).unwrap();
        }
        let insert = |key: u32, started_by: &str| {
            format!(
                "INSERT INTO sessions (key, project, runtime, title, placement, created_at, updated_at, started_by) \
                 VALUES ({key}, '/p/app', 'sandbox', 't', \
                 '{{\"kind\":\"source\",\"lifecycle\":{{\"state\":\"stopped\",\"file\":\"/s.jsonl\"}}}}', 1, 2, \
                 '{started_by}');"
            )
        };
        conn.execute_batch(&format!(
            "INSERT INTO host (id, host_id) VALUES (1, 'h'); {} {} {}",
            insert(3, "{\"kind\":\"thread\",\"session\":9}"),
            insert(4, "{\"kind\":\"chat\",\"chat\":2}"),
            insert(5, "{\"kind\":\"user\"}"),
        ))
        .unwrap();
        conn.pragma_update(None, "user_version", 17).unwrap();
        drop(conn);

        let state = State::open(&path).unwrap();
        assert_eq!(state.version().unwrap(), MIGRATIONS.len() as i64);
        let mut sessions = state.sessions().unwrap();
        sessions.sort_by_key(|s| s.key);
        let started: Vec<_> = sessions.iter().map(|s| s.started_by).collect();
        assert_eq!(
            started,
            [
                crate::session::StartedBy::Session { session: 9 },
                crate::session::StartedBy::Chat { chat: 2 },
                crate::session::StartedBy::User,
            ]
        );
    }

    /// A database at version 33: each started entity's stage comes from its item's Status, else its Phase, else whether
    /// its plan was published, and each session works on its latest item's entity.
    #[test]
    fn migrates_version_33_entities_to_their_stage() {
        use crate::relations::stage::{ReadyContent, Stage};
        let dir = tempfile::tempdir().unwrap();
        let path = db(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(&path).unwrap();
        for migration in &MIGRATIONS[..33] {
            conn.execute_batch(migration).unwrap();
        }
        let unread = || Stage::Ready {
            content: ReadyContent::Unread,
        };
        // Its item's lifecycle and Phase as kept (none: never kept), whether its plan was published, and its stage.
        let cases: [(Option<&str>, Option<&str>, bool, Stage); 9] = [
            (Some("in_progress"), Some("planning"), true, Stage::Planning),
            (Some("in_progress"), Some("execution"), true, Stage::Implementing),
            (Some("in_progress"), Some("self_review"), true, unread()),
            (Some("in_review"), None, true, unread()),
            (Some("done"), None, true, Stage::Shipped),
            (Some("canceled"), Some("execution"), true, Stage::Canceled),
            (Some("in_progress"), None, true, Stage::Implementing),
            (Some("in_progress"), None, false, Stage::Planning),
            (None, None, false, Stage::Planning),
        ];
        conn.execute_batch("INSERT INTO host (id, host_id) VALUES (1, 'h');")
            .unwrap();
        for (n, (status, phase, planned, _)) in cases.iter().enumerate() {
            let kept = |value: String| format!("{{\"value\":{value},\"source\":{{\"kind\":\"read\"}},\"at\":1}}");
            let status = status.map(|s| kept(format!("{{\"kind\":\"lifecycle\",\"lifecycle\":\"{s}\"}}")));
            let phase = phase.map(|p| kept(format!("\"{p}\"")));
            let item = format!("github:o/r#{n}");
            conn.execute(
                "INSERT INTO tracker_items (id, title, status, phase) VALUES (?1, 'T', ?2, ?3)",
                rusqlite::params![item, status, phase],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO workflow_entities (source, directory, tracker_item, shape, plan, workflow, revision) VALUES \
                 ('/p', ?1, ?2, '{\"kind\":\"task\",\"branch\":{\"name\":\"b\",\"start\":\"main\",\"target\":\"main\"}}', ?3, \
                 '{}', 1)",
                rusqlite::params![format!("tasks/{n}"), item, planned.then_some("https://plan")],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO sessions (key, project, runtime, placement, created_at, updated_at) VALUES \
                 (?1, '/p', 'sandbox', '{\"kind\":\"source\",\"lifecycle\":{\"state\":\"stopped\"}}', 1, 1)",
                [n as i64 + 1],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO session_tracker_items (session, position, tracker_item, taken_at) VALUES (?1, 0, ?2, 1)",
                rusqlite::params![n as i64 + 1, item],
            )
            .unwrap();
        }
        // A child its parent planned has no stage until it starts.
        conn.execute_batch(
            "INSERT INTO tracker_items (id, title) VALUES ('github:o/r#99', 'Planned'); \
             INSERT INTO workflow_entities (source, tracker_item) VALUES ('/p', 'github:o/r#99'); \
             INSERT INTO state_changes (subject, change, source, at) VALUES ('{}', '{\"kind\":\"phase\",\"phase\":null}', '{}', 1);",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 33).unwrap();
        drop(conn);

        let state = State::open(&path).unwrap();
        assert_eq!(state.version().unwrap(), MIGRATIONS.len() as i64);
        let stages = state.session_stages().unwrap();
        assert_eq!(stages.len(), cases.len());
        for (n, (status, phase, planned, stage)) in cases.iter().enumerate() {
            assert_eq!(
                &stages[&(n as u64 + 1)],
                stage,
                "{status:?} {phase:?} planned: {planned}"
            );
        }
        let count = |sql: &str| -> i64 { state.conn().query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM workflow_entities WHERE stage IS NULL"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM state_changes"), 0, "the Phase's log went");
    }

    /// A database at version 14 with a chat: the chat keeps its gates and follows the configured models.
    #[test]
    fn migrates_version_14_chats_to_their_models() {
        let dir = tempfile::tempdir().unwrap();
        let path = db(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(&path).unwrap();
        for migration in &MIGRATIONS[..14] {
            conn.execute_batch(migration).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO host (id, host_id) VALUES (1, 'h'); \
             INSERT INTO chats (id, scope_key, scope, created_at, gates) VALUES \
             (1, 'app', '{\"kind\":\"app\"}', 1, '{\"plan\":true,\"submit\":true,\"ship\":true}');",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 14).unwrap();
        drop(conn);

        let state = State::open(&path).unwrap();
        assert_eq!(state.version().unwrap(), MIGRATIONS.len() as i64);
        let chat = state.chat(1).unwrap().unwrap();
        assert_eq!(chat.models, crate::chat::models::ChatModels::Default);
        assert!(chat.gates.is_some_and(|g| g.plan));
    }

    /// A database at version 22 with an Epic's chat: the chat reads, with no kind until it's started or opened again.
    #[test]
    fn migrates_version_22_chats_to_their_parent_kind() {
        let dir = tempfile::tempdir().unwrap();
        let path = db(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(&path).unwrap();
        for migration in &MIGRATIONS[..22] {
            conn.execute_batch(migration).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO host (id, host_id) VALUES (1, 'h'); \
             INSERT INTO chats (id, scope_key, scope, session, created_at) VALUES (1, 'parent:/p:github:o/r#10', \
             '{\"kind\":\"parent\",\"source\":\"/p\",\"item\":{\"id\":\"github:o/r#10\",\"title\":\"Epic 10\"}}', 7, 1);",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 22).unwrap();
        drop(conn);

        let state = State::open(&path).unwrap();
        assert_eq!(state.version().unwrap(), MIGRATIONS.len() as i64);
        let chat = state.chat(1).unwrap().unwrap();
        assert_eq!((chat.session, chat.parent_kind), (Some(7), None));
    }

    /// A database at version 5, with sessions and drafts, gets the relations' tables, empty, and keeps its rows.
    #[test]
    fn migrates_version_5_to_the_relations() {
        let dir = tempfile::tempdir().unwrap();
        let path = db(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(&path).unwrap();
        for migration in &MIGRATIONS[..5] {
            conn.execute_batch(migration).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO host (id, host_id) VALUES (1, 'h'); \
             INSERT INTO sessions (key, project, mode, title, item, placement, created_at, updated_at) VALUES \
             (3, '/p/app', 'sandbox', 't', '{\"id\":\"github:o/r#1\",\"reference\":\"#1\",\"title\":\"Fix\"}', \
             '{\"kind\":\"source\",\"lifecycle\":{\"state\":\"stopped\",\"file\":\"/s.jsonl\"}}', 1, 2); \
             INSERT INTO drafts (key, text, target, session, updated_at) VALUES ('d1', 'hi', \
             '{\"kind\":\"session\",\"session\":3}', 3, 4);",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 5).unwrap();
        drop(conn);

        let state = State::open(&path).unwrap();
        assert_eq!(state.version().unwrap(), MIGRATIONS.len() as i64);
        assert!(backup_path(&path, 5).exists());
        let sessions = state.sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(
            sessions[0].item.as_ref().map(|i| i.id.to_string()),
            Some("github:o/r#1".into())
        );
        assert_eq!(state.drafts().unwrap().len(), 1);
        for table in [
            "tracker_items",
            "workflow_entities",
            "pull_requests",
            "state_changes",
            "session_tracker_items",
            "workers",
        ] {
            let rows: i64 = state
                .conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(rows, 0, "{table}");
        }
        assert_eq!(state.tables_with_state().unwrap(), ["drafts", "sessions"]);
    }

    #[test]
    fn migrates_version_6_to_workflow_entity_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = db(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(&path).unwrap();
        for migration in &MIGRATIONS[..6] {
            conn.execute_batch(migration).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO host (id, host_id) VALUES (1, 'h'); \
             INSERT INTO tracker_items (id, title) VALUES ('github:o/r#1', 'Fix'); \
             INSERT INTO workflow_entities (source, directory, tracker_item, shape) VALUES ('/p/app', 'tasks/1-fix', 'github:o/r#1', \
             '{\"kind\":\"task\",\"branch\":{\"name\":\"1-fix\",\"start\":\"main\",\"target\":\"main\"}}');",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 6).unwrap();
        drop(conn);

        let state = State::open(&path).unwrap();
        assert_eq!(state.version().unwrap(), MIGRATIONS.len() as i64);
        assert!(backup_path(&path, 6).exists());
        let (directory, workflow, revision): (String, Option<String>, i64) = state
            .conn
            .query_row("SELECT directory, workflow, revision FROM workflow_entities", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!((directory.as_str(), workflow, revision), ("tasks/1-fix", None, 0));
    }

    #[test]
    fn refuses_a_newer_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = db(&dir);
        drop(State::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
        drop(conn);
        assert!(matches!(State::open(&path), Err(StateError::Newer { found: 99, .. })));
    }

    /// A database at an older version is copied before the newer migrations run, and the copy keeps the old version.
    #[test]
    fn backs_up_before_migrating() {
        let dir = tempfile::tempdir().unwrap();
        let path = db(&dir);
        let mut state = State::open(&path).unwrap();
        let host = state.host_id().unwrap();
        let next = [MIGRATIONS, &["CREATE TABLE later (x INTEGER);"]].concat();
        state.migrate(&next).unwrap();
        assert_eq!(state.version().unwrap(), next.len() as i64);

        let backup = Connection::open(backup_path(&path, MIGRATIONS.len() as i64)).unwrap();
        let version: i64 = backup.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
        assert_eq!(version, MIGRATIONS.len() as i64);
        let kept: String = backup
            .query_row("SELECT host_id FROM host WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, host);
        let later: bool = backup
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'later')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!later, "the backup is the previous version");

        // A later migration keeps only the latest copy.
        let third = [next.as_slice(), &["CREATE TABLE third (x INTEGER);"]].concat();
        state.migrate(&third).unwrap();
        assert!(backup_path(&path, next.len() as i64).exists());
        assert!(!backup_path(&path, MIGRATIONS.len() as i64).exists());
        let next = third;

        // A failing migration leaves the database at its version.
        let broken = [next.as_slice(), &["CREATE TABLE later (x INTEGER);"]].concat();
        assert!(state.migrate(&broken).is_err());
        assert_eq!(state.version().unwrap(), next.len() as i64);
    }
}
