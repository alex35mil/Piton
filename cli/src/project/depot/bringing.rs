//! What the steps that bring a clone its content share: the clone, how Git runs for it, and how a step fails.

use std::{path::Path, time::Duration};

use crate::project::{remote::CommandFailure, update::GitRunner};

/// How Git runs for a clone, and how long a remote may be silent.
pub struct Bringing<'a> {
    pub runner: &'a dyn GitRunner,
    pub checkout: &'a Path,
    pub silence: Duration,
}

/// Why something wasn't brought.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failed {
    /// A command that talks to a remote.
    Remote {
        /// The server it talks to, for the user.
        host: String,
        failure: CommandFailure,
    },
    Other(String),
}

impl From<String> for Failed {
    fn from(message: String) -> Self {
        Failed::Other(message)
    }
}

impl Bringing<'_> {
    /// Runs a depot's command that talks to the server `host`.
    pub(super) fn remote(&self, host: String, command: std::process::Command) -> Result<String, Failed> {
        let done = self.runner.remote(command, self.silence);
        done.map_err(|failure| Failed::Remote { host, failure })
    }
}
