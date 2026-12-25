//! The agent stops a process one of its session's commands left running (`process_stop`). Inside the sandbox a command
//! can't signal another call's processes, so the daemon does it, for this session's commands only. It never asks.

use serde::Serialize;

use crate::{daemon::Daemon, processes, session::SessionKey};

/// What's answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProcessStopResponse {
    /// Everything the process's command started ended; `stopped` names what ran.
    ProcessStopped {
        stopped: String,
    },
    ProcessStopRefused {
        message: String,
    },
}

pub async fn stop(daemon: &Daemon, session: SessionKey, pid: i32) -> ProcessStopResponse {
    match daemon.processes().stop_process(session, pid).await {
        Ok(stopped) => {
            let stopped = processes::names(&stopped);
            crate::log!("session {session}: the agent stopped {stopped}");
            ProcessStopResponse::ProcessStopped { stopped }
        }
        Err(refusal) => ProcessStopResponse::ProcessStopRefused {
            message: refusal.to_string(),
        },
    }
}
