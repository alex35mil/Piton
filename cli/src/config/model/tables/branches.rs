//! `[workflows.branches]`: how workflows name branches. Merged per key, so a level can set the format and leave the username to
//! `config.local.toml`.

use serde::{Deserialize, Serialize};

use super::{Merge, Rule, TableValue, nearer, present};
use crate::config::Choice;

/// How the Epic and Task workflows name branches. Each key merges on its own, the nearest level winning.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BranchesTable {
    /// The branch name of every Epic and Task: `identifier-title`, `username/identifier-title`, or `tracker`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<BranchFormat>,
    /// The `<username>/` prefix of `username/identifier-title` branches. Personal: never in a repository's committed
    /// `config.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
}

/// The branch name of every Epic and Task: `identifier-title` (the tracker's identifier then a slug of the title, like
/// `12-fix-login`), `username/identifier-title` (the same after `<username>/`, from `workflows.branches.username`), or `tracker`
/// (Linear's own issue branch names; Linear trackers only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
pub enum BranchFormat {
    #[serde(rename = "identifier-title")]
    IdentifierTitle,
    #[serde(rename = "username/identifier-title")]
    UsernameIdentifierTitle,
    #[serde(rename = "tracker")]
    Tracker,
}

impl BranchFormat {
    pub const CHOICES: [Choice; 3] = [
        Choice::titled("identifier-title", "Identifier and Title", "12-fix-login"),
        Choice::titled(
            "username/identifier-title",
            "Username, Identifier, and Title",
            "alex/12-fix-login",
        ),
        Choice::titled("tracker", "Tracker's Name", "Linear's own branch name for the issue"),
    ];
}

impl TableValue for BranchesTable {
    /// A name: never in a project's committed `config.toml`.
    fn ruled_keys(&self) -> Vec<(&'static str, Rule)> {
        present(
            Rule::USERS_OWN,
            &[("workflows.branches.username", self.username.is_some())],
        )
    }
}

impl Merge for BranchesTable {
    fn merge(&mut self, n: Self) {
        nearer(&mut self.format, n.format);
        nearer(&mut self.username, n.username);
    }
}
