//! What a project and its folders are, whatever their paths: numbers the state database gives and never reuses
//! (`state/projects.rs`, the only place that turns a path into one). A path is a fact about a project's source or a
//! worker's clone, so it can change while the number stays.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// A project's number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectId(pub u64);

impl std::fmt::Display for ProjectId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// A project as what outlives a connection names it: its number, and the host that gave it. Another host counts its own from 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectOnHost {
    pub id: ProjectId,
    /// The host's `host_id`.
    pub host: String,
}

/// The number of a project folder: a source, a worker's clone, or the Assistant's folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FolderId(pub u64);

/// A scope's number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ScopeId(pub u64);

/// A project as the apps get it: its number, its name, and where its source is now.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ProjectRef {
    pub id: ProjectId,
    pub name: String,
    pub path: PathBuf,
}
