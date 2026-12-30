//! `[workflows]`: whether a project uses the pi package's Epic and Task workflows, and whether its agents take turns to
//! merge. Set at any level and in either
//! file, so the global tier can hold the user's default and a project can override it; the nearer `enabled` wins.
//! Unset everywhere, workflows are on.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::TableValue;

/// Whether the project uses the pi package's Epic and Task workflows.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowsTable {
    /// `false`: no workflow commands, skills, tools, rule, or Project Policies. The nearest level that sets it wins;
    /// unset everywhere, workflows are on. Applies to the next session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Whether agents that ship into the same branch take turns (default `true`): one at a time takes the branch's new
    /// commits in, runs its checks, and merges, while the others wait without running any. `false`: each checks and merges
    /// on its own. The nearest level that sets it wins. Applies at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_queue: Option<bool>,
}

impl TableValue for WorkflowsTable {}

/// Whether a workspace uses workflows, as its chain decides. Serialized as `{"state": "on", "merge_queue"}`, with
/// whether agents take turns to merge, or `{"state": "off", "path"}`: the file whose `enabled = false` turned them off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Workflows {
    On { merge_queue: bool },
    Off { path: PathBuf },
}

impl Workflows {
    /// The decision from each file's `[workflows]`, in merge order (farthest first): the nearest value of
    /// each key wins, and none means on.
    pub fn decide<'a>(parts: impl IntoIterator<Item = (WorkflowsTable, &'a Path)>) -> Self {
        let mut merge_queue = true;
        let mut turned_off = None;
        for (table, path) in parts {
            match table.enabled {
                None => {}
                Some(true) => turned_off = None,
                Some(false) => turned_off = Some(path.to_path_buf()),
            }
            merge_queue = table.merge_queue.unwrap_or(merge_queue);
        }
        match turned_off {
            Some(path) => Workflows::Off { path },
            None => Workflows::On { merge_queue },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(text: &str) -> WorkflowsTable {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn reads_only_enabled() {
        assert_eq!(table("enabled = false\n").enabled, Some(false));
        assert_eq!(table("").enabled, None);
        assert!(toml::from_str::<WorkflowsTable>("enabled = \"no\"\n").is_err());
        assert!(toml::from_str::<WorkflowsTable>("tracker = true\n").is_err());
    }

    #[test]
    fn the_nearest_setting_wins() {
        let global = Path::new("/g/config.toml");
        let repo = Path::new("/r/.piton/config.local.toml");
        assert_eq!(Workflows::decide([]), Workflows::On { merge_queue: true });
        assert_eq!(
            Workflows::decide([(table("enabled = false\n"), global)]),
            Workflows::Off { path: global.into() }
        );
        assert_eq!(
            Workflows::decide([(table("enabled = false\n"), global), (table("enabled = true\n"), repo)]),
            Workflows::On { merge_queue: true }
        );
        // The merge queue has its own nearest value.
        assert_eq!(
            Workflows::decide([
                (table("merge_queue = false\n"), global),
                (table("enabled = true\n"), repo)
            ]),
            Workflows::On { merge_queue: false }
        );
        assert_eq!(
            Workflows::decide([
                (table("merge_queue = false\n"), global),
                (table("merge_queue = true\n"), repo)
            ]),
            Workflows::On { merge_queue: true }
        );
        // A nearer file that doesn't set it leaves the farther decision.
        assert_eq!(
            Workflows::decide([(table("enabled = false\n"), global), (table(""), repo)]),
            Workflows::Off { path: global.into() }
        );
    }
}
