//! `[workflows.forge]`: where pull requests go. Off when missing, or with `provider = "none"`.

use serde::{Deserialize, Serialize};
use toml::{Spanned, de::DeValue};

use super::{
    ReadError, Table,
    integration::{GitHubProvider, McpServerName, Providers, Repository, RoleTable, read_provider},
};
use crate::config::model::key::Issue;

/// `[workflows.forge]` as written.
pub type ForgeTable = RoleTable<ForgeProvider>;

#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum ForgeProvider {
    GitHub(GitHubForge),
}

impl Providers for ForgeProvider {
    const TABLE: Table = Table::Forge;
    const NAMES: &'static [&'static str] = &["github"];
    const ROLE: &'static str = "Where the workflows' pull requests go.";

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
    /// The GitHub MCP server the workflows call.
    pub mcp_server: McpServerName,
    /// The repository pull requests go to.
    pub repository: Repository,
}
