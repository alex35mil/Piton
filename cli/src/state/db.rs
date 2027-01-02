//! Opening the database, its schema's migrations, and the backup before migrating.
//!
//! `PRAGMA user_version` is the schema version. At open, ordered migrations bring an older database up to date in one
//! transaction, after a `VACUUM INTO` backup of the previous version; a database newer than this binary is refused, and
//! so is one from before version 1 of this design (`file.rs`), which only the conversion reads.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};
use tokio::sync::watch;

use super::{
    StateError, before_conversion, file::DatabaseFile, io, not_a_state, remains, set_owner_only, shown_items, sqlite,
};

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
    /// [`State::follow_work`].
    work_changes: watch::Sender<u64>,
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
            work_changes: watch::channel(0).0,
        };
        // Before WAL, so a new database's main file says what it is from its first commit on.
        state.migrate(MIGRATIONS)?;
        state
            .conn
            .pragma_update(None, "journal_mode", "WAL")
            .map_err(|source| sqlite(path, source))?;
        state.ensure_host()?;
        state.count_work().map_err(|source| sqlite(path, source))?;
        Ok(state)
    }

    /// Counts up with each commit that changed what the apps show of the user's work ([`shown_items::SHOWN`]), whoever wrote
    /// it: the database says which tables a transaction changed.
    fn count_work(&mut self) -> rusqlite::Result<()> {
        let changed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (row, undone, work) = (changed.clone(), changed.clone(), self.work_changes.clone());
        self.conn.update_hook(Some(move |_, _: &str, table: &str, _| {
            if shown_items::SHOWN.contains(&table) {
                row.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }))?;
        self.conn.rollback_hook(Some(move || {
            undone.store(false, std::sync::atomic::Ordering::Relaxed);
        }))?;
        self.conn.commit_hook(Some(move || {
            if changed.swap(false, std::sync::atomic::Ordering::Relaxed) {
                count_up(&work);
            }
            false
        }))
    }

    /// How often what the apps show of the user's work changed. Whoever reads the database after hearing of a change finds it
    /// there: it's told while the writer still has the state's lock.
    pub fn follow_work(&self) -> watch::Receiver<u64> {
        self.work_changes.subscribe()
    }

    /// The count now.
    pub fn work_changes(&self) -> u64 {
        *self.work_changes.borrow()
    }

    /// Something that's shown with the work changed, and isn't in the database.
    pub fn work_changed(&self) {
        count_up(&self.work_changes);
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

    /// How often what's recorded about trust (`trust.rs`) was written since the database was opened, a write that failed
    /// left out: what the session list shows of the settings is worked out again after a change.
    pub fn trust_changes(&self) -> u64 {
        self.trust_changes.get()
    }

    pub(super) fn trust_changed(&self) {
        self.trust_changes.set(self.trust_changes.get() + 1);
    }

    /// This host's identity: stable for the database's life, carried over by export and import, so clients see a
    /// replacement Mac as the same host.
    pub fn host_id(&self) -> Result<String, StateError> {
        self.conn
            .query_row("SELECT host_id FROM host WHERE id = 1", [], |row| row.get(0))
            .map_err(|source| sqlite(&self.path, source))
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

fn count_up(work: &watch::Sender<u64>) {
    work.send_modify(|count| *count += 1);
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
