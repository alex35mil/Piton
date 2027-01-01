//! `[shipping]`: how finished work lands on its target branch. The user's choice alone: a repository's committed
//! `config.toml` can't hold it, and what a file near a project sets is only a proposal the user agrees to
//! (`crate::agreements`), since no file there proves who wrote it. The global tier's is the user's own.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{Rule, TableValue, present};
use crate::config::model::level::LevelKind;

/// How finished work lands on its target branch.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShippingTable {
    /// How work lands: `pull-request`, `local-merge`, `commits-on-target`, or `push-only`. Unset: a pull request in a
    /// project with a `[forge]`, else a local merge. Set for every project in the global tier. A parent folder's file or
    /// a project's `config.local.toml` proposes it, and Piton asks before it counts. Never in a repository's committed
    /// `config.toml`. Nothing acts on it yet: agents ship as their workflow says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lands_by: Option<Landing>,
}

/// How work lands: `pull-request` (the forge merges it), `local-merge` (merged in the project's own checkout),
/// `commits-on-target` (commits go straight on the target branch), or `push-only` (the branch is pushed, and the user or
/// the forge does the rest).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Landing {
    PullRequest,
    LocalMerge,
    CommitsOnTarget,
    PushOnly,
}

impl Landing {
    /// What a question and a message call it.
    pub fn describe(self) -> &'static str {
        match self {
            Landing::PullRequest => "a pull request",
            Landing::LocalMerge => "a merge in the project's own checkout",
            Landing::CommitsOnTarget => "commits straight on the target branch",
            Landing::PushOnly => "only pushing the branch",
        }
    }
}

impl TableValue for ShippingTable {
    fn ruled_keys(&self) -> Vec<(&'static str, Rule)> {
        present(Rule::USERS_OWN, &[("shipping.lands_by", self.lands_by.is_some())])
    }
}

/// How work lands in a workspace: what applies without asking, and what a file near the project wants instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Shipping {
    /// The global tier's choice, else the default.
    pub lands_by: Landing,
    /// Another choice, which counts once the user agreed to it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposed: Option<ProposedLanding>,
}

/// What a parent folder's or the project's local file sets, and which file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProposedLanding {
    pub lands_by: Landing,
    pub path: PathBuf,
}

/// `pull-request` was chosen for a project that has no forge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("shipping.lands_by = \"pull-request\" needs a [forge]")]
pub struct NeedsForge;

impl Shipping {
    /// The decision from each file's `[shipping]`, in merge order (farthest first), and whether there's a forge.
    pub fn decide<'a>(
        parts: impl IntoIterator<Item = (ShippingTable, LevelKind, &'a Path)>,
        forge: bool,
    ) -> Result<Self, NeedsForge> {
        let mut own = None;
        let mut near = None;
        for (table, level, path) in parts {
            let Some(lands_by) = table.lands_by else { continue };
            match level {
                LevelKind::Global => own = Some(lands_by),
                LevelKind::Parent | LevelKind::Repository => {
                    near = Some(ProposedLanding {
                        lands_by,
                        path: path.to_path_buf(),
                    });
                }
            }
        }
        let lands_by = own.unwrap_or(match forge {
            true => Landing::PullRequest,
            false => Landing::LocalMerge,
        });
        let proposed = near.filter(|near| near.lands_by != lands_by);
        let asked = [Some(lands_by), proposed.as_ref().map(|p| p.lands_by)];
        match !forge && asked.contains(&Some(Landing::PullRequest)) {
            true => Err(NeedsForge),
            false => Ok(Self { lands_by, proposed }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decide(files: &[(LevelKind, &str)], forge: bool) -> Result<(Landing, Option<Landing>), NeedsForge> {
        let parts = files.iter().map(|(level, lands_by)| {
            let table = toml::from_str(&format!("lands_by = \"{lands_by}\"\n")).unwrap();
            (table, *level, Path::new("/f"))
        });
        Shipping::decide(parts, forge).map(|s| (s.lands_by, s.proposed.map(|p| p.lands_by)))
    }

    #[test]
    fn the_default_follows_the_forge() {
        assert_eq!(decide(&[], true), Ok((Landing::PullRequest, None)));
        assert_eq!(decide(&[], false), Ok((Landing::LocalMerge, None)));
    }

    #[test]
    fn only_the_global_file_decides_and_nearer_ones_propose() {
        use LevelKind::{Global, Parent, Repository};
        assert_eq!(decide(&[(Global, "push-only")], true), Ok((Landing::PushOnly, None)));
        for level in [Parent, Repository] {
            assert_eq!(
                decide(&[(level, "commits-on-target")], true),
                Ok((Landing::PullRequest, Some(Landing::CommitsOnTarget)))
            );
            // Also when it's the built-in default: the user chose otherwise.
            assert_eq!(
                decide(&[(Global, "push-only"), (level, "pull-request")], true),
                Ok((Landing::PushOnly, Some(Landing::PullRequest)))
            );
            assert_eq!(
                decide(&[(Global, "push-only"), (level, "push-only")], true),
                Ok((Landing::PushOnly, None)),
                "nothing to ask"
            );
        }
        assert_eq!(
            decide(&[(Parent, "push-only"), (Repository, "local-merge")], true),
            Ok((Landing::PullRequest, Some(Landing::LocalMerge))),
            "the nearest"
        );
    }

    #[test]
    fn a_pull_request_needs_a_forge() {
        for level in [LevelKind::Global, LevelKind::Repository] {
            assert_eq!(decide(&[(level, "pull-request")], false), Err(NeedsForge));
        }
    }
}
