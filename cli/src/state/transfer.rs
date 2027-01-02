//! Moving the database to a replacement Mac (`piton state export|import`), and the read-only check `piton setup` uses.
//! Neither ever migrates a database it only reads: a running daemon may hold it.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};

use super::{
    StateError, before_conversion,
    db::{MIGRATIONS, State},
    file::DatabaseFile,
    io, not_a_state, remains, set_owner_only, sqlite,
};
use crate::{config::Known, project::repository::Repository, work_files::ContentId};

/// Writes a consistent copy of the database at `from` to `to`, which must not exist. Opens it read-only and never
/// migrates: a running daemon may hold it, at a version this binary would migrate. Refuses beside the last changes of a
/// database that was moved away from `to`: SQLite would delete them.
pub fn export(from: &Path, to: &Path) -> Result<(), StateError> {
    if to.symlink_metadata().is_ok() {
        return Err(StateError::Exists { path: to.to_path_buf() });
    }
    match DatabaseFile::at(to)? {
        DatabaseFile::Missing => {}
        DatabaseFile::Remains => return Err(remains(to)),
        DatabaseFile::Empty | DatabaseFile::State | DatabaseFile::Old | DatabaseFile::Other => {
            return Err(StateError::Exists { path: to.to_path_buf() });
        }
    }
    let conn = open_existing(from)?;
    conn.execute("VACUUM INTO ?1", params![to.to_string_lossy()])
        .map_err(|source| sqlite(from, source))?;
    set_owner_only(to)
}

/// The files beside a database that its rows name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedFiles {
    /// Items' files (`work_files::Contents`), removed ones too.
    pub contents: Vec<ContentId>,
    /// The images of unsent prompts (`session::attachments`): each draft's key, and the image's ID.
    pub images: Vec<(String, String)>,
}

/// Reads the whole copy at `path`, so one of a damaged database isn't taken for good. The files it needs.
pub fn check_copy(path: &Path) -> Result<NamedFiles, StateError> {
    let conn = open_existing(path)?;
    let found: String = conn
        .pragma_query_value(None, "quick_check", |row| row.get(0))
        .map_err(|source| sqlite(path, source))?;
    if found != "ok" {
        return Err(StateError::Damaged {
            path: path.to_path_buf(),
            reason: found,
        });
    }
    let contents: Vec<String> = conn
        .prepare("SELECT DISTINCT content FROM item_files")
        .and_then(|mut statement| statement.query_map([], |row| row.get(0)).and_then(Iterator::collect))
        .map_err(|source| sqlite(path, source))?;
    let images = conn
        .prepare("SELECT d.key, i.value ->> 'id' FROM drafts d, json_each(d.images) i")
        .and_then(|mut statement| {
            statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .and_then(Iterator::collect)
        })
        .map_err(|source| sqlite(path, source))?;
    Ok(NamedFiles {
        contents: contents.into_iter().filter_map(ContentId::kept).collect(),
        images,
    })
}

/// Whether the database at `path` is one this binary can use: it exists, is a state database, and is neither newer nor
/// from before the conversion.
/// Read-only; never migrates.
pub fn check(path: &Path) -> Result<(), StateError> {
    open_existing(path).map(drop)
}

/// What the user answered about `key`, read-only, for `piton config` and `piton sandbox` outside the daemon: never when
/// there's no database yet.
pub fn read_trust(path: &Path, key: super::TrustKey<'_>) -> Result<super::TrustAnswer, StateError> {
    let conn = match open_existing(path) {
        Ok(conn) => conn,
        Err(StateError::Missing { .. }) => return Ok(super::TrustAnswer::Never),
        Err(e) => return Err(e),
    };
    super::trust::read_trust(&conn, path, key)
}

/// `State::local_file`, read-only.
pub fn read_local_file(path: &Path, file: &Path, source: &Repository) -> Result<Known, StateError> {
    let conn = match open_existing(path) {
        Ok(conn) => conn,
        Err(StateError::Missing { .. }) => return Ok(Known::Nothing),
        Err(e) => return Err(e),
    };
    super::trust::read_local_file(&conn, path, file, source)
}

/// `source`'s worker rows, read-only, for `piton worker info` outside the daemon: none when there's no database yet.
pub fn read_workers(path: &Path, source: &Path) -> Result<Vec<crate::relations::WorkerRow>, StateError> {
    let conn = match open_existing(path) {
        Ok(conn) => conn,
        Err(StateError::Missing { .. }) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    super::projects::workers(&conn, path, source)
}

/// Opens an existing database read-only after checking what it is and its version.
fn open_existing(path: &Path) -> Result<Connection, StateError> {
    use rusqlite::OpenFlags;
    let missing = || StateError::Missing {
        path: path.to_path_buf(),
    };
    if !path.is_file() {
        return Err(missing());
    }
    match DatabaseFile::at(path)? {
        DatabaseFile::State => {}
        DatabaseFile::Missing => return Err(missing()),
        DatabaseFile::Empty | DatabaseFile::Other => return Err(not_a_state(path)),
        DatabaseFile::Remains => return Err(remains(path)),
        DatabaseFile::Old => return Err(before_conversion(path)),
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|source| sqlite(path, source))?;
    let found: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|source| sqlite(path, source))?;
    let supported = MIGRATIONS.len() as i64;
    if found > supported {
        return Err(StateError::Newer {
            path: path.to_path_buf(),
            found,
            supported,
        });
    }
    Ok(conn)
}

/// Replaces the database at `to` with the export at `from` (migrated to this version), keeping its `host_id`. Refuses
/// over a database that holds state unless `force`, and always over one from before the conversion, or the last changes
/// of one. The daemon must not be running: it holds the database open.
pub fn import(from: &Path, to: &Path, force: bool) -> Result<(), StateError> {
    match DatabaseFile::at(from)? {
        // Copying a missing one says so below.
        DatabaseFile::State | DatabaseFile::Missing => {}
        DatabaseFile::Empty | DatabaseFile::Other => return Err(not_a_state(from)),
        DatabaseFile::Remains => return Err(remains(from)),
        DatabaseFile::Old => return Err(before_conversion(from)),
    }
    match (DatabaseFile::at(to)?, force) {
        (DatabaseFile::Old, _) => return Err(before_conversion(to)),
        (DatabaseFile::Remains, _) => return Err(remains(to)),
        (DatabaseFile::Other, false) => return Err(not_a_state(to)),
        (DatabaseFile::State, false) => {
            let tables = State::open(to)?.tables_with_state()?;
            if !tables.is_empty() {
                return Err(StateError::HasState {
                    path: to.to_path_buf(),
                    tables: tables.join(", "),
                });
            }
        }
        (DatabaseFile::Missing | DatabaseFile::Empty, _) | (DatabaseFile::State | DatabaseFile::Other, true) => {}
    }
    // Check and migrate a copy next to the target, then swap it in, so a failed import changes nothing.
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).map_err(|source| io(dir, source))?;
    }
    let staging = staging_folder(to)?;
    let staged = staging.join(super::FILE);
    let imported = std::fs::copy(from, &staged)
        .map_err(|source| io(from, source))
        .and_then(|_| State::open(&staged).map(drop))
        .and_then(|()| remove_database(to))
        .and_then(|()| std::fs::rename(&staged, to).map_err(|source| io(to, source)));
    let _ = std::fs::remove_dir_all(&staging);
    imported
}

/// A new, empty folder beside `to`, on the same volume. Never one that's there already, which could be the user's.
fn staging_folder(to: &Path) -> Result<PathBuf, StateError> {
    let mut number = 0;
    loop {
        let mut name = to.as_os_str().to_owned();
        name.push(format!(".import-{}-{number}", std::process::id()));
        let folder = PathBuf::from(name);
        match std::fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => number += 1,
            Err(source) => return Err(io(&folder, source)),
        }
    }
}

/// Removes a database file and its WAL companions.
fn remove_database(path: &Path) -> Result<(), StateError> {
    for suffix in ["", "-wal", "-shm"] {
        let file = PathBuf::from(format!("{}{suffix}", path.display()));
        match std::fs::remove_file(&file) {
            Ok(()) => {}
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => return Err(io(&file, source)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{FILE, TrustKey};

    #[test]
    fn export_and_import_keep_the_host() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state").join(FILE);
        let state = State::open(&path).unwrap();
        let host = state.host_id().unwrap();
        let exported = dir.path().join("export.db");
        drop(state);
        export(&path, &exported).unwrap();
        assert!(matches!(export(&path, &exported), Err(StateError::Exists { .. })));
        // Export never creates a database.
        let none = dir.path().join("none").join(FILE);
        assert!(matches!(
            export(&none, &dir.path().join("x.db")),
            Err(StateError::Missing { .. })
        ));
        assert!(!none.exists());

        // A fresh database on the replacement Mac has only its identity: import replaces it.
        let other = dir.path().join("other").join(FILE);
        let fresh = State::open(&other).unwrap();
        assert_ne!(fresh.host_id().unwrap(), host);
        drop(fresh);
        import(&exported, &other, false).unwrap();
        assert_eq!(State::open(&other).unwrap().host_id().unwrap(), host);

        // Over a database that holds state, only with force.
        Connection::open(&other)
            .unwrap()
            .execute_batch("INSERT INTO projects (scope, name) VALUES (1, 'p');")
            .unwrap();
        assert!(matches!(
            import(&exported, &other, false),
            Err(StateError::HasState { tables, .. }) if tables == "projects"
        ));
        import(&exported, &other, true).unwrap();

        // Something that isn't an export is refused and changes nothing.
        let junk = dir.path().join("junk.db");
        Connection::open(&junk)
            .unwrap()
            .execute_batch("CREATE TABLE t (x INTEGER);")
            .unwrap();
        assert!(matches!(import(&junk, &other, true), Err(StateError::NotAState { .. })));
        assert_eq!(State::open(&other).unwrap().host_id().unwrap(), host);

        // Something that isn't a state database is replaced only with force, and otherwise stays as it is.
        let before = std::fs::read(&junk).unwrap();
        assert!(matches!(
            import(&exported, &junk, false),
            Err(StateError::NotAState { .. })
        ));
        assert_eq!(std::fs::read(&junk).unwrap(), before);
        assert!(matches!(check(&junk), Err(StateError::NotAState { .. })));
        import(&exported, &junk, true).unwrap();
        assert_eq!(State::open(&junk).unwrap().host_id().unwrap(), host);
    }

    /// An earlier Piton's database is never read, replaced, or taken in, whatever is forced, and neither are the last
    /// changes of one that was moved.
    #[test]
    fn leaves_a_database_from_before_the_conversion_alone() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("current.db");
        drop(State::open(&current).unwrap());
        let exported = dir.path().join("export.db");
        export(&current, &exported).unwrap();

        // Its last changes are only in its `-wal`, as a killed daemon leaves them.
        let live = dir.path().join("live.db");
        let conn = Connection::open(&live).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0; CREATE TABLE host (id); PRAGMA user_version = 36;",
        )
        .unwrap();
        let old = dir.path().join("old.db");
        let wal = dir.path().join("old.db-wal");
        std::fs::copy(&live, &old).unwrap();
        std::fs::copy(dir.path().join("live.db-wal"), &wal).unwrap();
        let (main, changes) = (std::fs::read(&old).unwrap(), std::fs::read(&wal).unwrap());

        let refused =
            |result: Result<(), StateError>| assert!(matches!(result, Err(StateError::BeforeConversion { .. })));
        let here = Repository::at(dir.path()).unwrap();
        let project = TrustKey::Repository {
            source: &here,
            clone: None,
        };
        refused(check(&old));
        refused(export(&old, &dir.path().join("copy.db")));
        refused(read_trust(&old, project).map(drop));
        refused(read_workers(&old, Path::new("/p")).map(drop));
        for force in [false, true] {
            refused(import(&old, &current, force));
            refused(import(&exported, &old, force));
        }
        assert_eq!(std::fs::read(&old).unwrap(), main);
        assert_eq!(std::fs::read(&wal).unwrap(), changes);
        assert!(!dir.path().join("old.db-shm").exists());
        assert!(!dir.path().join("copy.db").exists());

        std::fs::remove_file(&old).unwrap();
        for force in [false, true] {
            assert!(matches!(
                import(&exported, &old, force),
                Err(StateError::Remains { .. })
            ));
        }
        // SQLite deletes a `-wal` it finds beside a database it creates.
        assert!(matches!(export(&current, &old), Err(StateError::Remains { .. })));
        assert!(matches!(import(&old, &current, true), Err(StateError::Remains { .. })));
        assert!(matches!(check(&old), Err(StateError::Missing { .. })));
        assert_eq!(read_trust(&old, project).unwrap(), super::super::TrustAnswer::Never);
        assert_eq!(std::fs::read(&wal).unwrap(), changes);
        assert!(!old.exists());

        // The same with an empty file in its place.
        std::fs::write(&old, "").unwrap();
        let refused = |result: Result<(), StateError>| assert!(matches!(result, Err(StateError::Remains { .. })));
        refused(check(&old));
        refused(State::open(&old).map(drop));
        refused(read_trust(&old, project).map(drop));
        refused(read_workers(&old, Path::new("/p")).map(drop));
        for force in [false, true] {
            refused(import(&exported, &old, force));
            refused(import(&old, &current, force));
        }
        assert_eq!(std::fs::read(&wal).unwrap(), changes);
    }

    /// An empty file isn't a database to read or take in, though a new one can be made there.
    #[test]
    fn an_empty_file_is_only_a_place_for_a_new_database() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("current.db");
        let host = State::open(&current).unwrap().host_id().unwrap();
        let exported = dir.path().join("export.db");
        export(&current, &exported).unwrap();
        let empty = dir.path().join("empty.db");
        std::fs::write(&empty, "").unwrap();
        assert!(matches!(check(&empty), Err(StateError::NotAState { .. })));
        assert!(matches!(
            read_trust(
                &empty,
                TrustKey::Repository {
                    source: &Repository::at(dir.path()).unwrap(),
                    clone: None
                }
            ),
            Err(StateError::NotAState { .. })
        ));
        for force in [false, true] {
            assert!(matches!(
                import(&empty, &current, force),
                Err(StateError::NotAState { .. })
            ));
        }
        import(&exported, &empty, false).unwrap();
        assert_eq!(State::open(&empty).unwrap().host_id().unwrap(), host);
    }

    /// Importing stages its copy in a folder of its own: a database someone moved aside beside the target stays, and an
    /// export kept there imports.
    #[test]
    fn importing_leaves_the_files_beside_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("piton.db");
        let host = State::open(&current).unwrap().host_id().unwrap();
        let exported = dir.path().join("export.db");
        export(&current, &exported).unwrap();
        let aside = dir.path().join("piton.db.import");
        Connection::open(&aside)
            .unwrap()
            .execute_batch("CREATE TABLE host (id); PRAGMA user_version = 36;")
            .unwrap();
        let before = std::fs::read(&aside).unwrap();
        import(&exported, &current, false).unwrap();
        assert_eq!(std::fs::read(&aside).unwrap(), before);

        std::fs::rename(&exported, &aside).unwrap();
        import(&aside, &current, false).unwrap();
        assert!(aside.is_file());
        assert_eq!(State::open(&current).unwrap().host_id().unwrap(), host);
        let staged = std::fs::read_dir(dir.path()).unwrap().filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".import-")
        });
        assert_eq!(staged.count(), 0);
    }
}
