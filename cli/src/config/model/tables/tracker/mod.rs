//! `[workflows.tracker]`: where workflow items live (a GitHub Project or a Linear team), how lifecycle and Priority map
//! to the tracker's own fields, and the label groups workflows apply. Off when missing, or with `provider = "none"`.
//!
//! Keys are snake_case; the keys of `labels.groups` and of each group's `values` are names, kept as written.

pub mod labels;

use serde::{Deserialize, Serialize};
use toml::{Spanned, de::DeValue};

use self::labels::{AppliedGroup, GitHubLabels, ItemType, LinearLabels};
use super::{
    ReadError, Table,
    integration::{
        GitHubHost, GitHubProvider, Line, McpServerName, Number, Providers, Repository, RoleTable, Text, read_provider,
    },
};
use crate::config::model::key::{Issue, Key};

/// `[workflows.tracker]` as written.
pub type TrackerTable = RoleTable<TrackerProvider>;

/// The tracker's provider and its configuration.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum TrackerProvider {
    GitHub(Box<GitHubTracker>),
    Linear(Box<LinearTracker>),
}

impl TrackerProvider {
    /// The label groups that have labels for an item of `item`.
    pub fn label_groups(&self, item: ItemType) -> Vec<AppliedGroup<'_>> {
        match self {
            TrackerProvider::GitHub(github) => labels::applied(github.labels.as_ref(), item),
            TrackerProvider::Linear(linear) => labels::applied(linear.labels.as_ref(), item),
        }
    }
}

impl Providers for TrackerProvider {
    const TABLE: Table = Table::Tracker;
    const NAMES: &'static [&'static str] = &["github", "linear"];
    const ROLE: &'static str = "Where workflow items (Epics and Tasks) live, how their lifecycle and Priority map to the \
                                tracker's fields, and the label groups workflows apply.";

    fn read(provider: &str, value: Spanned<DeValue<'_>>) -> Option<Result<Self, ReadError>> {
        match provider {
            "github" => Some(read_provider(value).map(|table| TrackerProvider::GitHub(Box::new(table)))),
            "linear" => Some(read_provider(value).map(|table| TrackerProvider::Linear(Box::new(table)))),
            _ => None,
        }
    }

    fn check(&self) -> Result<(), Issue> {
        let key = Key::of(&Table::Tracker.path());
        match self {
            TrackerProvider::GitHub(github) => github.check(&key),
            TrackerProvider::Linear(linear) => linear.check(&key),
        }
    }
}

/// Issues of one repository on a GitHub Project board.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitHubTracker {
    /// `github`.
    pub provider: GitHubProvider,
    /// The GitHub server: `github.com` when unset, or a company's own GitHub Enterprise, like `ghe.example.com`. Piton
    /// asks before it sends anything to another server than github.com.
    #[serde(default, skip_serializing_if = "GitHubHost::is_github_com")]
    pub host: GitHubHost,
    /// The GitHub MCP server whose token Piton uses, and which the workflows call.
    pub mcp_server: McpServerName,
    /// The repository whose issues are the items.
    pub repository: Repository,
    /// The GitHub Project board the items are on.
    pub project: GitHubProject,
    /// Managed labels; applied only when configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<GitHubLabels>,
    /// The Project's fields workflows set.
    pub fields: GitHubFields,
}

/// A GitHub Project (v2) board.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitHubProject {
    /// The user or organization that owns the Project.
    pub owner: Text,
    /// `user` or `org`.
    pub owner_type: OwnerType,
    /// The Project's number, from its URL.
    pub number: Number,
}

/// Who owns a GitHub Project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OwnerType {
    User,
    Org,
}

/// The Project's fields workflows set.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitHubFields {
    /// The single-select field that holds an item's lifecycle.
    pub status: StatusField,
    /// The field that holds an item's Priority.
    pub priority: PriorityField,
}

/// A Status field and its option for each lifecycle state.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusField {
    /// The field's name on the Project.
    pub field: Text,
    /// The option for each lifecycle state.
    pub values: StatusValues,
}

/// The tracker's Status option for each lifecycle state.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusValues {
    /// Potential work, not planned yet.
    pub backlog: Text,
    /// Planned, not started.
    pub todo: Text,
    /// Being worked on.
    pub in_progress: Text,
    /// Submitted: its pull request is open.
    pub in_review: Text,
    /// Shipped.
    pub done: Text,
    /// Dropped.
    pub canceled: Text,
}

impl StatusValues {
    fn names(&self) -> [&Text; 6] {
        [
            &self.backlog,
            &self.todo,
            &self.in_progress,
            &self.in_review,
            &self.done,
            &self.canceled,
        ]
    }
}

/// Priority: a field of the issue or of the Project item, with its options from most to least urgent.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PriorityField {
    /// Where the field is: `issue` (an issue field) or `project` (a Project field).
    pub scope: PriorityScope,
    /// The field's name.
    pub field: Text,
    /// Its options, from most to least urgent; never "not set".
    pub values: Vec<Line>,
}

/// Where a Priority field is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PriorityScope {
    Issue,
    Project,
}

/// What workflows write for an item with no Priority; never an option's name.
const PRIORITY_NOT_SET: &str = "not set";

impl GitHubTracker {
    fn check(&self, key: &Key) -> Result<(), Issue> {
        let fields = key.name("fields");
        distinct(
            &fields.name("status").name("values"),
            "Status values",
            self.fields.status.values.names(),
        )?;
        self.fields.priority.check(&fields.name("priority"))?;
        let mut project_fields = vec![&self.fields.status.field];
        match self.fields.priority.scope {
            PriorityScope::Project => project_fields.push(&self.fields.priority.field),
            PriorityScope::Issue => {}
        }
        distinct(&fields, "Project field names", project_fields)?;
        labels::check_github(self.labels.as_ref(), &key.name("labels"))
    }
}

impl PriorityField {
    fn check(&self, key: &Key) -> Result<(), Issue> {
        let values = key.name("values");
        if self.values.is_empty() {
            return Err(Issue::new(values, "must list at least one option"));
        }
        for (i, value) in self.values.iter().enumerate() {
            if value.as_str() == PRIORITY_NOT_SET {
                return Err(Issue::new(
                    values.index(i),
                    format!("{PRIORITY_NOT_SET:?} means no Priority; it can't be an option"),
                ));
            }
            if self.values[..i].contains(value) {
                return Err(Issue::new(
                    values.index(i),
                    format!("{:?} is listed twice", value.as_str()),
                ));
            }
        }
        Ok(())
    }
}

/// Issues and Projects of one Linear team.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinearTracker {
    /// `linear`.
    pub provider: LinearProvider,
    /// The Linear MCP server the workflows call.
    pub mcp_server: McpServerName,
    /// The team's name, key, or ID.
    pub team: Text,
    /// Managed labels; applied only when configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<LinearLabels>,
    /// The workflow state for each lifecycle state, for issues and for Projects.
    pub statuses: LinearStatuses,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
pub enum LinearProvider {
    #[serde(rename = "linear")]
    Linear,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinearStatuses {
    /// Issues' (Tasks') workflow states.
    pub issues: StatusValues,
    /// Projects' (Epics') statuses.
    pub projects: StatusValues,
}

impl LinearTracker {
    fn check(&self, key: &Key) -> Result<(), Issue> {
        let statuses = key.name("statuses");
        distinct(
            &statuses.name("issues"),
            "issue Status values",
            self.statuses.issues.names(),
        )?;
        distinct(
            &statuses.name("projects"),
            "Project Status values",
            self.statuses.projects.names(),
        )?;
        labels::check_linear(self.labels.as_ref(), &key.name("labels"))
    }
}

/// Refuses a name given twice among `names`.
fn distinct<'a>(key: &Key, what: &str, names: impl IntoIterator<Item = &'a Text>) -> Result<(), Issue> {
    let mut seen: Vec<&str> = Vec::new();
    for name in names {
        if seen.contains(&name.as_str()) {
            return Err(Issue::new(
                key.clone(),
                format!("{what} must be distinct: {:?} is used twice", name.as_str()),
            ));
        }
        seen.push(name.as_str());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
