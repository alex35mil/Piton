//! `piton mcp`: Piton's MCP server on stdin and stdout (`crate::mcp`). Inside a session it uses the session's view and
//! channel; outside one it reads the configuration itself, and the daemon needn't run.

use std::{path::Path, process::ExitCode};

pub fn run(workspace: Option<&Path>, config_home: Option<&Path>) -> ExitCode {
    match crate::mcp::run(workspace, config_home) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("piton mcp: {e}");
            ExitCode::from(2)
        }
    }
}
