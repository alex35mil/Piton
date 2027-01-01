//! What `piton config check` reports, as data: the errors of each part a workspace resolves and of the global tier's
//! host and client files, the files read, portability warnings, a note about an ignored setting, and whether workflows
//! are on. The CLI prints it; `piton mcp`'s `check` returns it. Trust is the caller's to add: it's decided in
//! `crate::trust`, from this module's inputs.

use std::path::PathBuf;

use serde::Serialize;

use crate::config::{
    Paths, Resolved, Workflows,
    read::{
        global::{client, host, own_files},
        parse::FileOrigin,
    },
};

/// A workspace's configuration, checked.
#[derive(Debug, Clone, Serialize)]
pub struct CheckReport {
    pub workspace: PathBuf,
    pub global: PathBuf,
    /// Each part that can't be used, by name (`sandbox`, `tracker`, …, and the global tier's `host` and `client`).
    pub errors: Vec<PartError>,
    /// Every file read: the workspace's chain, then the global tier's host and client files.
    pub files: Vec<FileOrigin>,
    /// Files that work here but not on another Mac or for another person, and settings that are ignored where they are.
    pub warnings: Vec<String>,
    /// Workflows on, or off with the file that turned them off; `None` when `[workflows]` can't be read (its error is
    /// in `errors`).
    pub workflows: Option<Workflows>,
}

/// One part's error.
#[derive(Debug, Clone, Serialize)]
pub struct PartError {
    pub part: String,
    pub message: String,
}

impl CheckReport {
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Checks `resolved` (a workspace's resolution) and the global tier's own files.
pub fn check(paths: &Paths, resolved: &Resolved) -> CheckReport {
    let mut errors: Vec<PartError> = resolved
        .errors()
        .into_iter()
        .map(|(part, e)| PartError {
            part: part.to_string(),
            message: e.to_string(),
        })
        .collect();
    let mut warnings = Vec::new();
    match host(paths) {
        Ok(host) => warnings.extend(crate::config::DaemonConfig::new(&host, paths.clone()).ignored_socket_note()),
        Err(e) => errors.push(PartError {
            part: "host".into(),
            message: e.to_string(),
        }),
    }
    if let Err(e) = client(paths) {
        errors.push(PartError {
            part: "client".into(),
            message: e.to_string(),
        });
    }
    let files: Vec<FileOrigin> = resolved.files.iter().cloned().chain(own_files(paths)).collect();
    let mut portability: Vec<String> = super::portability::warnings(&files, &resolved.home)
        .into_iter()
        .map(|warning| warning.to_string())
        .collect();
    portability.append(&mut warnings);
    if let Ok(sync) = &resolved.sync {
        portability.extend(sync.ignored.iter().map(ToString::to_string));
    }
    CheckReport {
        workspace: resolved.workspace.clone(),
        global: resolved.global.clone(),
        errors,
        files,
        warnings: portability,
        workflows: resolved.workflows.as_ref().ok().cloned(),
    }
}
