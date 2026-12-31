//! The processes a session's command started that wouldn't end (`surviving_processes`): kept, so the user is warned
//! about each until it's gone, also after the daemon restarts. Each is on one machine. What's read and forgotten here is
//! the host's: the daemon ends processes by these rows, and another machine's pid is some other process here.

use rusqlite::params;

use super::{StateError, db::State, projects::HOST, sqlite};
use crate::{processes::Survivor, session::SessionKey};

impl State {
    /// Keeps one of the host's processes.
    pub fn put_survivor(&self, survivor: &Survivor) -> Result<(), StateError> {
        self.conn()
            .execute(
                &format!(
                    "INSERT OR REPLACE INTO surviving_processes (machine, pid, started, session, name, command) \
                     VALUES ({HOST}, ?1, ?2, ?3, ?4, ?5)"
                ),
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

    /// The host's process is gone.
    pub fn delete_survivor(&self, survivor: &Survivor) -> Result<(), StateError> {
        self.conn()
            .execute(
                &format!("DELETE FROM surviving_processes WHERE machine = {HOST} AND pid = ?1 AND started = ?2"),
                params![survivor.pid, survivor.started as i64],
            )
            .map(drop)
            .map_err(|source| sqlite(self.path(), source))
    }

    /// The host's processes that wouldn't end.
    pub fn survivors(&self) -> Result<Vec<Survivor>, StateError> {
        self.conn()
            .prepare(&format!(
                "SELECT pid, started, session, name, command FROM surviving_processes WHERE machine = {HOST} \
                 ORDER BY started, pid"
            ))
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
    use crate::session::{Lifecycle, Placement};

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

    /// The process still runs when its session is deleted, so it's still tried and forgotten once it's gone.
    #[test]
    fn a_survivor_outlives_its_session() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        let lifecycle = Lifecycle::Stopped {
            file: "/s/a.jsonl".into(),
        };
        let session = crate::state::sessions::tests::record(7, Placement::Source { lifecycle });
        state.put_session(&session).unwrap();
        let survivor = Survivor {
            session: 7,
            pid: 10,
            started: 1,
            name: "sleep".into(),
            command: None,
        };
        state.put_survivor(&survivor).unwrap();
        state.delete_session(7).unwrap();
        assert_eq!(state.sessions().unwrap(), []);
        assert_eq!(state.survivors().unwrap(), std::slice::from_ref(&survivor));
        state.delete_survivor(&survivor).unwrap();
        assert_eq!(state.survivors().unwrap(), []);
    }

    /// Another machine can have a process with the same pid and start time: neither is taken for the other.
    #[test]
    fn another_machine_s_survivor_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        let ours = Survivor {
            session: 7,
            pid: 10,
            started: 1,
            name: "ours".into(),
            command: None,
        };
        let runner = "INSERT INTO machines (role, name, system, added_at) VALUES ('runner', 'mini', 'macos', 1)";
        state.conn().execute(runner, []).unwrap();
        let runner = state.conn().last_insert_rowid();
        let add = |machine: i64, pid: &str| {
            state.conn().execute(
                "INSERT INTO surviving_processes (machine, pid, started, session, name) VALUES (?1, ?2, 1, 8, 'theirs')",
                params![machine, pid],
            )
        };
        let names = || -> Vec<String> {
            let mut kept = state
                .conn()
                .prepare("SELECT name FROM surviving_processes ORDER BY name")
                .unwrap();
            kept.query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        add(runner, "10").unwrap();
        assert_eq!(state.survivors().unwrap(), []);
        state.put_survivor(&ours).unwrap();
        assert_eq!(names(), ["ours", "theirs"]);
        assert_eq!(state.survivors().unwrap(), std::slice::from_ref(&ours));
        state.delete_survivor(&ours).unwrap();
        assert_eq!(names(), ["theirs"]);
        assert!(add(runner + 1, "10").is_err(), "no such machine");
        assert!(add(runner, "ten").is_err(), "no pid");
    }
}
