//! `[workers]`: `[workers.clone]`, how a worker's clone is made, and `[workers.permissions]`: what the daemon may do for a
//! worker without asking the user. A worker is an agent together with its clone; what a session's agent may ask for is
//! `[sessions.permissions]`.

use serde::{Deserialize, Serialize};

use super::{Merge, TableValue, nearer, permissions::PermissionMode, union};
use crate::{
    config::model::{
        grants::{GrantEntry, GrantFilter, Grants},
        key::{Issue, Key},
    },
    project::validate_relative,
};

/// Workers: agents that each work in a clone of their own, a copy-on-write copy of the source checkout.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkersTable {
    /// The clone a worker works in.
    #[serde(default, skip_serializing_if = "CloneTable::is_empty")]
    pub clone: CloneTable,
    /// What Piton may do for a worker without asking you: each `ask` (the default), `allow`, or `deny`.
    #[serde(default, skip_serializing_if = "WorkerPermissions::is_empty")]
    pub permissions: WorkerPermissions,
}

/// `[workers.clone]`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CloneTable {
    /// Paths relative to the source not copied into a new worker's clone. Union across levels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_paths: Vec<String>,
}

impl CloneTable {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// `[workers.permissions]`: `"ask"` (unset), `"allow"`, or `"deny"`; the nearest level that sets it wins.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkerPermissions {
    /// Updating protected files the sandbox can't write, whoever started it: a new worker's that differ from the
    /// source's, and the source's update after a worker is deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_protected_files: Option<PermissionMode>,
}

/// The key `update_protected_files` is granted under.
const UPDATE_PROTECTED_FILES: &str = "workers.permissions.update_protected_files";

impl WorkerPermissions {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Whether protected files are updated: unset asks.
    pub fn update_protected_files(&self) -> PermissionMode {
        self.update_protected_files.unwrap_or(PermissionMode::Ask)
    }
}

/// `"allow"` loosens what Piton does without asking, so it's a grant in a repository's committed file; `"ask"` and
/// `"deny"` only restrict.
fn grant(mode: &PermissionMode) -> Option<GrantEntry> {
    match mode {
        PermissionMode::Allow => Some(GrantEntry::set(UPDATE_PROTECTED_FILES, "allow")),
        PermissionMode::Ask | PermissionMode::Deny => None,
    }
}

impl TableValue for WorkersTable {
    fn check(&self) -> Result<(), Issue> {
        for (i, path) in self.clone.skipped_paths.iter().enumerate() {
            validate_relative(path).map_err(|reason| {
                Issue::new(
                    Key::of(&["workers", "clone", "skipped_paths"]).index(i),
                    format!("{path:?}: {reason}"),
                )
            })?;
        }
        Ok(())
    }
    fn grants(&self) -> Grants {
        self.permissions
            .update_protected_files
            .iter()
            .filter_map(grant)
            .collect()
    }
    fn gated(mut self, filter: &GrantFilter) -> (Self, Vec<GrantEntry>) {
        let mut out = Vec::new();
        filter.retain_option(&mut self.permissions.update_protected_files, grant, &mut out);
        (self, out)
    }
}

impl Merge for WorkersTable {
    fn merge(&mut self, n: Self) {
        union(&mut self.clone.skipped_paths, n.clone.skipped_paths);
        nearer(
            &mut self.permissions.update_protected_files,
            n.permissions.update_protected_files,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<WorkersTable, toml::de::Error> {
        toml::from_str(text)
    }

    #[test]
    fn skipped_paths_stay_inside_the_source() {
        assert!(parse("[clone]\nskipped_paths = [\"../x\"]\n").unwrap().check().is_err());
        assert!(parse("[clone]\nskipped_paths = [\"build\"]\n").unwrap().check().is_ok());
    }

    /// Unset asks, the nearest level that sets it wins, and only a committed `"allow"` is a grant trust decides.
    #[test]
    fn updating_protected_files_asks_unless_set() {
        let table = |mode: &str| parse(&format!("[permissions]\nupdate_protected_files = \"{mode}\"\n")).unwrap();
        let get = |table: &WorkersTable| table.permissions.update_protected_files();
        assert_eq!(get(&WorkersTable::default()), PermissionMode::Ask);
        let mut merged = table("allow");
        merged.merge(WorkersTable::default());
        assert_eq!(
            get(&merged),
            PermissionMode::Allow,
            "a level that doesn't set it leaves it"
        );
        merged.merge(table("deny"));
        assert_eq!(get(&merged), PermissionMode::Deny);
        assert!(merged.grants().is_empty());

        let grants: Vec<String> = table("allow").grants().iter().map(ToString::to_string).collect();
        assert_eq!(grants, ["workers.permissions.update_protected_files = \"allow\""]);
        let (kept, out) = table("allow").gated(&GrantFilter::None);
        assert_eq!((get(&kept), out.len()), (PermissionMode::Ask, 1));
        let (kept, out) = table("allow").gated(&GrantFilter::All);
        assert_eq!((get(&kept), out.len()), (PermissionMode::Allow, 0));
    }

    /// Strict, the keys this table had before included.
    #[test]
    fn unknown_keys_are_refused() {
        for text in [
            "skip = [\"x\"]\n",
            "[permissions]\ncreate_by_agent = \"allow\"\n",
            "[permissions]\ndelete_by_agent = \"allow\"\n",
            "[permissions]\nprotected_files_update = \"allow\"\n",
            "[permissions]\nupdate_protected_files = \"yes\"\n",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}
