//! The session's part in its app runs (`crate::app_runs`): where a run's commands run, which only the session knows, what
//! its sandbox blocked for one, and the runs its widgets show.

use super::*;
use crate::app_runs::{Logs, Place, ShownAppRun};

impl SessionTask {
    /// Where a new run's commands run: this session's own sandbox, or the host, which the user allowed or the session
    /// runs on. What the sandbox blocks for it goes to `logs`.
    pub(super) fn app_run_place(&mut self, host: bool, logs: Arc<Logs>) -> Place {
        let tag = self.calls.next_app_run_tag();
        let mut runtime = match &self.commands {
            Some(commands) => commands.app_run_runtime(host, &tag),
            // A session on the host has no sandbox to run it in.
            None => crate::agent::Runtime::Host {
                by: crate::agent::Why::Session,
            },
        };
        let holds = match (&mut runtime, &mut self.network) {
            (crate::agent::Runtime::Session(policy), Some(network)) => network.issue(&tag, policy),
            (
                crate::agent::Runtime::Session(_)
                | crate::agent::Runtime::Widened { .. }
                | crate::agent::Runtime::Host { .. },
                _,
            ) => super::super::Holds::default(),
        };
        self.app_run_logs.insert(tag, logs);
        Place {
            runtime,
            shell: self.shell.clone(),
            env: crate::agent::host_env(&self.env),
            holds,
        }
    }

    /// Says `text` in the output of the run whose sandbox is tagged `tag`.
    pub(super) fn note_app_run(&self, tag: &str, text: &str) {
        if let Some(logs) = self.app_run_logs.get(tag) {
            logs.note(text);
        }
    }

    pub(super) fn app_runs_changed(&mut self, runs: Vec<ShownAppRun>) {
        self.context.app_runs = runs;
        self.publish_context();
    }
}
