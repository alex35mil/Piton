//! Where a pi runs: inside the sandbox, or directly on the host.

use serde::{Deserialize, Serialize};

use crate::config::Choice;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionRuntime {
    /// pi inside nono.
    Sandbox,
    /// pi directly on the host.
    Host,
}

impl SessionRuntime {
    /// Each runtime as Settings offers it.
    pub const CHOICES: [Choice; 2] = [
        Choice::described("sandbox", "Only what Settings › Sandbox allows"),
        Choice::described("host", "No sandbox: anything you can do on this Mac"),
    ];
}
