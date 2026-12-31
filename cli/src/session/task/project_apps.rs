//! The session's part in its project apps (`crate::project_apps`): where a run's commands run, which only the session
//! knows, what its sandbox blocked for one, and the runs its widgets show.

use super::*;
use crate::project_apps::{Logs, Place, ShownProjectApp};

impl SessionTask {
    /// Where a new run's commands run: this session's own sandbox, or the host, which the user allowed or the session
    /// runs on. What the sandbox blocks for it goes to `logs`.
    pub(super) fn project_app_place(&mut self, host: bool, logs: Arc<Logs>) -> Place {
        let tag = self.calls.next_project_app_tag();
        let mut runtime = match &self.commands {
            Some(commands) => commands.project_app_runtime(host, &tag),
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
        self.project_app_logs.insert(tag, logs);
        Place {
            runtime,
            shell: self.shell.clone(),
            env: crate::agent::host_env(&self.env),
            holds,
        }
    }

    /// Says `text` in the output of the run whose sandbox is tagged `tag`.
    pub(super) fn note_project_app(&self, tag: &str, text: &str) {
        if let Some(logs) = self.project_app_logs.get(tag) {
            logs.note(text);
        }
    }

    pub(super) fn project_apps_changed(&mut self, runs: Vec<ShownProjectApp>) {
        self.context.project_apps = runs;
        self.publish_context();
    }
}
