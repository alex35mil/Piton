//! Opening the database, its schema's migrations, and the backup before migrating.
//!
//! `PRAGMA user_version` is the schema version. At open, ordered migrations bring an older database up to date in one
//! transaction, after a `VACUUM INTO` backup of the previous version; a database newer than this binary is refused, and
//! so is one from before version 1 of this design (`file.rs`), which only the conversion reads.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};

use super::{StateError, before_conversion, file::DatabaseFile, io, not_a_state, remains, set_owner_only, sqlite};

/// The database file in the daemon's state folder.
pub const FILE: &str = "piton.db";

/// Each migration takes the schema from its index to the next version; the schema version is their count.
pub(super) const MIGRATIONS: &[&str] = &[include_str!("schema.sql")];

/// Tables whose rows are this host's identity rather than state an import would lose.
const IDENTITY_TABLES: &[&str] = &["host", "machines", "scopes"];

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
    /// Opens (creating when absent) and migrates the database at `path`. One this binary can't use is refused before
    /// anything touches it.
    pub fn open(path: &Path) -> Result<Self, StateError> {
        match DatabaseFile::at(path)? {
            DatabaseFile::Missing | DatabaseFile::Empty | DatabaseFile::State => {}
            DatabaseFile::Remains => return Err(remains(path)),
            DatabaseFile::Old => return Err(before_conversion(path)),
            DatabaseFile::Other => return Err(not_a_state(path)),
        }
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
        // Before WAL, so a new database's main file says what it is from its first commit on.
        state.migrate(MIGRATIONS)?;
        state
            .conn
            .pragma_update(None, "journal_mode", "WAL")
            .map_err(|source| sqlite(path, source))?;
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
            .and_then(|_| super::projects::ensure_places(&self.conn, crate::session::now_ms()))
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
    Ok(random_bytes(path)?.iter().map(|b| format!("{b:02x}")).collect())
}

/// Random bytes for an ID nobody else has, kept in the database at `path`.
pub(super) fn random_bytes(path: &Path) -> Result<[u8; 16], StateError> {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut random| random.read_exact(&mut bytes))
        .map_err(|source| io(path, source))?;
    Ok(bytes)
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
        let journal: String = state
            .conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        assert_eq!(journal, "wal");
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

    /// What this binary can't use is refused, and stays exactly as it is.
    #[test]
    fn refuses_what_is_not_its_own_without_touching_it() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old.db");
        Connection::open(&old)
            .unwrap()
            .execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE host (id); PRAGMA user_version = 36;")
            .unwrap();
        let other = dir.path().join("other.db");
        Connection::open(&other)
            .unwrap()
            .execute_batch("CREATE TABLE t (x);")
            .unwrap();
        let moved = dir.path().join("moved.db");
        std::fs::write(dir.path().join("moved.db-wal"), "its last changes").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o644)).unwrap();
        let listed = || {
            let mut files: Vec<_> = std::fs::read_dir(dir.path())
                .unwrap()
                .map(|entry| {
                    let path = entry.unwrap().path();
                    let meta = std::fs::metadata(&path).unwrap();
                    let bytes = std::fs::read(&path).unwrap();
                    (path, meta.permissions().mode(), meta.modified().unwrap(), bytes)
                })
                .collect();
            files.sort();
            files
        };
        let before = listed();
        let refused = State::open(&old).unwrap_err();
        assert!(matches!(refused, StateError::BeforeConversion { .. }));
        assert!(refused.to_string().contains("conversion"), "{refused}");
        assert!(matches!(State::open(&other), Err(StateError::NotAState { .. })));
        assert!(matches!(State::open(&moved), Err(StateError::Remains { .. })));
        assert_eq!(listed(), before);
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
        assert_eq!(
            DatabaseFile::at(&backup_path(&path, MIGRATIONS.len() as i64)).unwrap(),
            DatabaseFile::State
        );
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
