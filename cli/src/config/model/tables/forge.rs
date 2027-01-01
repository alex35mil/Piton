//! `[forge]`: where a project's pull requests go. Off when missing, or with `provider = "none"`. It needs neither a
//! tracker nor the workflows. What a file sets here is a proposal: another server than github.com, or another repository
//! than the clone's, counts once the user agreed (`crate::agreements`).

use serde::{Deserialize, Serialize};
use toml::{Spanned, de::DeValue};

use super::{
    ReadError, Table,
    integration::{GitHubHost, GitHubProvider, McpServerName, Providers, Repository, RoleTable, read_provider},
};
use crate::config::model::key::Issue;

/// `[forge]` as written.
pub type ForgeTable = RoleTable<ForgeProvider>;

#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum ForgeProvider {
    GitHub(GitHubForge),
}

impl Providers for ForgeProvider {
    const TABLE: Table = Table::Forge;
    const NAMES: &'static [&'static str] = &["github"];
    const ROLE: &'static str = "Where the project's pull requests go, with or without a tracker and the workflows.";

    fn read(provider: &str, value: Spanned<DeValue<'_>>) -> Option<Result<Self, ReadError>> {
        match provider {
            "github" => Some(read_provider(value).map(ForgeProvider::GitHub)),
            _ => None,
        }
    }

    fn check(&self) -> Result<(), Issue> {
        match self {
            ForgeProvider::GitHub(_) => Ok(()),
        }
    }
}

/// Pull requests of one GitHub repository.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitHubForge {
    /// `github`.
    pub provider: GitHubProvider,
    /// The GitHub server: `github.com` when unset, or a company's own GitHub Enterprise, like `ghe.example.com`. Piton
    /// asks before it sends anything to another server than github.com.
    #[serde(default, skip_serializing_if = "GitHubHost::is_github_com")]
    pub host: GitHubHost,
    /// The GitHub MCP server whose token Piton uses, and which the workflows call.
    pub mcp_server: McpServerName,
    /// The repository pull requests go to.
    pub repository: Repository,
}
