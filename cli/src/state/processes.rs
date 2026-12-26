//! The processes a session's command started that wouldn't end (`surviving_processes`): kept, so the user is warned
//! about each until it's gone, also after the daemon restarts.

use rusqlite::params;

use super::{StateError, db::State, sqlite};
use crate::{processes::Survivor, session::SessionKey};

impl State {
    pub fn put_survivor(&self, survivor: &Survivor) -> Result<(), StateError> {
        self.conn()
            .execute(
                "INSERT OR REPLACE INTO surviving_processes (pid, started, session, name, command) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    survivor.pid,
                    survivor.started as i64,
                    survivor.session as i64,
                    survivor.name,
                    survivor.command
                ],
            )
            .map(drop)
            .map_err(|source| sqlite(self.path(), source))
    }

    /// The process is gone.
    pub fn delete_survivor(&self, survivor: &Survivor) -> Result<(), StateError> {
        self.conn()
            .execute(
                "DELETE FROM surviving_processes WHERE pid = ?1 AND started = ?2",
                params![survivor.pid, survivor.started as i64],
            )
            .map(drop)
            .map_err(|source| sqlite(self.path(), source))
    }

    pub fn survivors(&self) -> Result<Vec<Survivor>, StateError> {
        self.conn()
            .prepare("SELECT pid, started, session, name, command FROM surviving_processes ORDER BY started, pid")
            .and_then(|mut s| {
                s.query_map([], |row| {
                    Ok(Survivor {
                        pid: row.get(0)?,
                        started: row.get::<_, i64>(1)? as u64,
                        session: row.get::<_, i64>(2)? as SessionKey,
                        name: row.get(3)?,
                        command: row.get(4)?,
                    })
                })
                .and_then(Iterator::collect)
            })
            .map_err(|source| sqlite(self.path(), source))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survivors_outlive_the_daemon_until_they_are_gone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("piton.db");
        let survivor = |pid, command: Option<&str>| Survivor {
            session: 7,
            pid,
            started: 1_766_600_000_000_000,
            name: "swiftpm-testing-helper".into(),
            command: command.map(str::to_string),
        };
        let (first, second) = (survivor(10, Some("swift test")), survivor(11, None));
        let state = State::open(&path).unwrap();
        state.put_survivor(&first).unwrap();
        state.put_survivor(&first).unwrap();
        state.put_survivor(&second).unwrap();
        drop(state);
        let state = State::open(&path).unwrap();
        assert_eq!(state.survivors().unwrap(), [first.clone(), second.clone()]);
        state.delete_survivor(&first).unwrap();
        assert_eq!(state.survivors().unwrap(), [second]);
    }
}
