//! What is at the database's path, told before SQLite opens it: opening a database for writing changes it, and a
//! read-only opening leaves a `-wal` and `-shm` beside it. An earlier Piton's database must stay exactly as it is, since
//! the conversion reads it, and it's the way back.

use std::{
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

use super::{StateError, io};

/// Marks a database of this design ("PITO"), whatever its version. `schema.sql` sets it in the first transaction, before
/// the database has a `-wal`, so the main file always has it.
const APPLICATION_ID: u32 = 0x5049_544F;

/// SQLite's file header: what every database starts with, and where its version and application ID are.
const MAGIC: &[u8] = b"SQLite format 3\0";
const USER_VERSION: usize = 60;
const APPLICATION: usize = 68;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DatabaseFile {
    Missing,
    /// No bytes yet, as SQLite leaves a database before its first write.
    Empty,
    /// No database, but a `-wal` with content: the last changes of one that was moved. SQLite would drop them.
    Remains,
    /// One of this design.
    State,
    /// An earlier Piton's: no application ID, and a version, or a `-wal` that holds one it had no time to write back.
    /// Another program's database can look the same. It counts as Piton's, since a wrong guess the other way could cost
    /// the user's data.
    Old,
    Other,
}

impl DatabaseFile {
    pub(super) fn at(path: &Path) -> Result<Self, StateError> {
        let mut header = Vec::new();
        match std::fs::File::open(path) {
            Ok(file) => {
                file.take((APPLICATION + 4) as u64)
                    .read_to_end(&mut header)
                    .map_err(|source| io(path, source))?;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Ok(match wal_has_content(path)? {
                    true => DatabaseFile::Remains,
                    false => DatabaseFile::Missing,
                });
            }
            Err(source) => return Err(io(path, source)),
        }
        if header.is_empty() {
            return Ok(match wal_has_content(path)? {
                true => DatabaseFile::Remains,
                false => DatabaseFile::Empty,
            });
        }
        let (Some(version), Some(application)) = (number(&header, USER_VERSION), number(&header, APPLICATION)) else {
            return Ok(DatabaseFile::Other);
        };
        if !header.starts_with(MAGIC) {
            return Ok(DatabaseFile::Other);
        }
        Ok(match application {
            APPLICATION_ID => DatabaseFile::State,
            0 if version != 0 || wal_has_content(path)? => DatabaseFile::Old,
            _ => DatabaseFile::Other,
        })
    }
}

/// The big-endian number at `offset` of a database's header.
fn number(header: &[u8], offset: usize) -> Option<u32> {
    let bytes = header.get(offset..offset + 4)?;
    bytes.try_into().ok().map(u32::from_be_bytes)
}

fn wal_has_content(path: &Path) -> Result<bool, StateError> {
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    let wal = PathBuf::from(wal);
    match std::fs::metadata(&wal) {
        Ok(found) => Ok(found.len() > 0),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(source) => Err(io(&wal, source)),
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;
    use crate::state::State;

    fn database(path: &Path, sql: &str) {
        Connection::open(path).unwrap().execute_batch(sql).unwrap();
    }

    #[test]
    fn tells_what_is_at_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let found = |name: &str| DatabaseFile::at(&at(name)).unwrap();
        assert_eq!(found("missing.db"), DatabaseFile::Missing);
        std::fs::write(at("empty.db"), "").unwrap();
        assert_eq!(found("empty.db"), DatabaseFile::Empty);
        std::fs::write(at("text.db"), "not a database").unwrap();
        assert_eq!(found("text.db"), DatabaseFile::Other);
        std::fs::write(at("long.db"), "not a database ".repeat(20)).unwrap();
        assert_eq!(found("long.db"), DatabaseFile::Other);
        database(&at("unversioned.db"), "CREATE TABLE t (x);");
        assert_eq!(found("unversioned.db"), DatabaseFile::Other);
        database(
            &at("another.db"),
            "PRAGMA application_id = 7; PRAGMA user_version = 1; CREATE TABLE t (x);",
        );
        assert_eq!(found("another.db"), DatabaseFile::Other);
        database(&at("old.db"), "CREATE TABLE host (id); PRAGMA user_version = 36;");
        assert_eq!(found("old.db"), DatabaseFile::Old);
        // A path that can't be read is never taken for a missing one.
        assert!(matches!(DatabaseFile::at(dir.path()), Err(StateError::Io { .. })));
    }

    /// The main file has the application ID from the first commit on, not only once SQLite wrote the `-wal` back.
    #[test]
    fn a_new_database_is_recognized_while_it_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("piton.db");
        let state = State::open(&path).unwrap();
        assert_eq!(DatabaseFile::at(&path).unwrap(), DatabaseFile::State);
        // As a killed daemon leaves it: the main file and what's in its `-wal`.
        let killed = dir.path().join("killed.db");
        std::fs::copy(&path, &killed).unwrap();
        std::fs::copy(dir.path().join("piton.db-wal"), dir.path().join("killed.db-wal")).unwrap();
        assert_eq!(DatabaseFile::at(&killed).unwrap(), DatabaseFile::State);
        assert_eq!(
            State::open(&killed).unwrap().host_id().unwrap(),
            state.host_id().unwrap()
        );
    }
}
