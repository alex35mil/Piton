//! The daemon's side of the processes its sessions start (`crate::processes`): following them, the memory a command may
//! use, and telling the session, the user's devices, and the state database about the ones that wouldn't end.

use std::sync::Arc;

use super::Daemon;
use crate::{
    notifications::Trigger,
    processes::{Registry, Report, shown_command, table},
    session::{ProcessNews, SessionCmd, SessionKey, lock},
};

impl Daemon {
    /// What every session's pi and commands started.
    pub fn processes(&self) -> &Arc<Registry> {
        &self.processes
    }

    /// Hears what the registry does from now on, and takes up the processes an earlier daemon couldn't end.
    pub(super) fn follow_processes(self: &Arc<Self>) {
        match lock(&self.state).survivors() {
            Ok(survivors) => self.processes.remember(survivors),
            Err(e) => crate::log!("processes: can't read the ones that wouldn't end: {e}"),
        }
        // Before any session resumes: one that ended meanwhile is no news.
        self.retry_survivors();
        let daemon = Arc::downgrade(self);
        self.processes.report_to(move |report| {
            if let Some(daemon) = daemon.upgrade() {
                daemon.processes_reported(report);
            }
        });
        tokio::spawn(watch(self.clone()));
    }

    /// Tries again to end the processes that wouldn't, and forgets those that are gone.
    fn retry_survivors(&self) {
        for survivor in self.processes.retry() {
            crate::log!(
                "session {}: {} (pid {}) is gone",
                survivor.session,
                survivor.name,
                survivor.pid
            );
            if let Err(e) = lock(&self.state).delete_survivor(&survivor) {
                crate::log!("processes: can't forget one that ended: {e}");
            }
            self.tell_survivors(survivor.session);
        }
    }

    fn processes_reported(self: &Arc<Self>, report: Report) {
        match report {
            Report::Stopped { session, command, over } => {
                crate::log!("session {session}: background processes stopped: {over}");
                let what = match command.as_deref().map(shown_command) {
                    Some(command) => format!("what `{command}` left running"),
                    None => "a background job of this session".into(),
                };
                self.tell_session(
                    session,
                    ProcessNews::Stopped {
                        text: format!("Piton stopped {what}: {over}."),
                    },
                );
            }
            Report::Survived { survivors } => {
                for survivor in &survivors {
                    crate::log!(
                        "session {}: {} (pid {}) didn't end after SIGKILL",
                        survivor.session,
                        survivor.name,
                        survivor.pid
                    );
                    if let Err(e) = lock(&self.state).put_survivor(survivor) {
                        crate::log!("processes: can't save the one that wouldn't end: {e}");
                    }
                    self.notify(
                        survivor.session,
                        &Trigger::ProcessLeft {
                            text: survivor.warning(),
                        },
                    );
                }
                let mut sessions: Vec<SessionKey> = survivors.iter().map(|s| s.session).collect();
                sessions.dedup();
                for session in sessions {
                    self.tell_survivors(session);
                }
            }
        }
    }

    /// Hands `session` its processes that wouldn't end: when they change, and when its pi starts again.
    pub(super) fn tell_survivors(&self, session: SessionKey) {
        let survivors = self.processes.survivors(session);
        self.tell_session(session, ProcessNews::Survivors { survivors });
    }

    fn tell_session(&self, session: SessionKey, news: ProcessNews) {
        if let Some(handle) = self.session(session) {
            let _ = handle.tx.send(SessionCmd::Processes(news));
        }
    }

    /// The memory one command's processes may use together: `[pi.commands] memory_percent` of the Mac's.
    fn command_memory(&self) -> u64 {
        match table::memory() {
            Some(memory) => memory / 100 * u64::from(self.config().command_memory_percent),
            None => u64::MAX,
        }
    }
}

/// Follows the sessions' processes for the daemon's life.
async fn watch(daemon: Arc<Daemon>) {
    loop {
        daemon.processes.due().await;
        daemon.processes.look(daemon.command_memory()).await;
        daemon.retry_survivors();
    }
}
