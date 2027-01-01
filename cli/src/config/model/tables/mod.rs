//! The tables of a project's `config.toml` (at every level of the chain), one file each: the table's type, where each
//! key may be set, the checks the schema alone can't express, and how it merges across levels.
//!
//! Values are optional so a nearer file can leave a key to a farther one; defaults belong to the code that uses a
//! value. Every table is strict: unknown keys are refused.

pub mod bash;
pub mod branches;
pub mod chats;
pub mod forge;
pub mod integration;
pub mod models;
pub mod notifications;
pub mod permissions;
pub mod project_apps;
pub mod rules;
pub mod sandbox;
pub mod sessions;
pub mod shipping;
pub mod sync;
pub mod tools;
pub mod tracker;
pub mod trust;
pub mod web_search;
pub mod workers;
pub mod workflows;

use toml::{Spanned, de::DeValue};

pub use self::{
    branches::{BranchFormat, BranchesTable},
    chats::ChatsTable,
    forge::ForgeTable,
    integration::RoleTable,
    models::ModelsTable,
    permissions::{PermissionMode, PermissionRule, PermissionSettings},
    project_apps::ProjectAppsTable,
    rules::RulesTable,
    sandbox::{
        AllGrant, ClaudeCodeOptions, ClaudeLogin, CommandGrant, CommandPattern, CommandRuntime, Effect, FileAccess,
        Grant, GrantEntries, Listed, NetworkTarget, Origin, PathKey, Preset, Profile, SandboxSettings, SandboxTable,
        ServiceKey, ServiceName, Silence, SilenceTarget,
    },
    sessions::{SessionPermission, SessionsTable},
    shipping::{Shipping, ShippingTable},
    sync::{SyncSettings, SyncTable},
    tools::ToolsTable,
    tracker::TrackerTable,
    trust::{Reconfirm, TrustTable},
    web_search::WebSearchTable,
    workers::{WorkerPermissions, WorkersTable},
    workflows::{Workflows, WorkflowsTable},
};
use crate::config::model::key::Issue;

/// The parts of `config.toml`, each a table read on its own, so a broken `[tracker]` never stops permission
/// checks. A part may sit inside another's table (`[workflows.branches]` in `[workflows]`): the containing part is read
/// without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Table {
    Sandbox,
    Workers,
    Tools,
    Branches,
    Tracker,
    Forge,
    WebSearch,
    Trust,
    Rules,
    Workflows,
    Models,
    Sessions,
    Chats,
    Apps,
    Shipping,
    Sync,
}

impl Table {
    pub const ALL: [Table; 16] = [
        Table::Sandbox,
        Table::Workers,
        Table::Tools,
        Table::Branches,
        Table::Tracker,
        Table::Forge,
        Table::WebSearch,
        Table::Trust,
        Table::Rules,
        Table::Workflows,
        Table::Models,
        Table::Sessions,
        Table::Chats,
        Table::Apps,
        Table::Shipping,
        Table::Sync,
    ];

    /// The table's name in the file, dotted when it's inside another (`workflows.branches`).
    pub fn name(self) -> &'static str {
        match self {
            Table::Sandbox => "sandbox",
            Table::Workers => "workers",
            Table::Tools => "tools",
            Table::Branches => "workflows.branches",
            Table::Tracker => "tracker",
            Table::Forge => "forge",
            Table::WebSearch => "tools.web_search",
            Table::Trust => "trust",
            Table::Rules => "rules",
            Table::Workflows => "workflows",
            Table::Models => "models",
            Table::Sessions => "sessions",
            Table::Chats => "chats",
            Table::Apps => "apps",
            Table::Shipping => "shipping",
            Table::Sync => "sync",
        }
    }

    /// Where the table is in the file: each table's name from the top down.
    pub fn path(self) -> Vec<&'static str> {
        self.name().split('.').collect()
    }

    /// The table named `name`, as [`Self::name`] writes it.
    pub fn of(name: &str) -> Option<Table> {
        Table::ALL.into_iter().find(|table| table.name() == name)
    }

    /// The table that holds `key`: the deepest one the key is in; `None` for a key of no table.
    pub fn of_key(key: &crate::config::KeyPath) -> Option<Table> {
        Table::ALL
            .into_iter()
            .filter(|table| starts_with(key.parts(), &table.path()))
            .max_by_key(|table| table.path().len())
    }

    /// The tables inside this one, each a part of its own.
    pub fn inside(self) -> impl Iterator<Item = Table> {
        let path = self.path();
        Table::ALL
            .into_iter()
            .filter(move |table| *table != self && starts_with(&table.path(), &path))
    }

    /// Where the whole table may be set, checked before its contents are read: a table in the wrong file is refused
    /// for being there, not for what it's missing. `None`: any file, with its keys' own rules.
    pub fn rule(self) -> Option<Rule> {
        match self {
            // Project only: a global one would become the role of every repository that has none.
            Table::Tracker | Table::Forge => Some(Rule::PROJECT),
            Table::Sandbox
            | Table::Workers
            | Table::Tools
            | Table::Branches
            | Table::WebSearch
            | Table::Trust
            | Table::Rules
            | Table::Workflows
            | Table::Models
            | Table::Sessions
            | Table::Chats
            | Table::Apps
            | Table::Shipping
            | Table::Sync => None,
        }
    }

    /// Whether the table decides what an agent may do: what a tool outside a session may never change on its own
    /// (`piton mcp`'s writes without a session).
    pub fn reach(self) -> Reach {
        match self {
            // What the sandbox opens, which tools run unasked, what the daemon does for workers without asking, how
            // a repository's grants are re-checked, where and with which models sessions run, which MCP servers
            // workflows call, where the daemon's token and the project's work go, what of it is shared, and the commands a project app
            // runs.
            Table::Sandbox
            | Table::Workers
            | Table::Tools
            | Table::Trust
            | Table::Sessions
            | Table::Models
            | Table::Tracker
            | Table::Forge
            | Table::Shipping
            | Table::Sync
            | Table::Apps => Reach::Agent,
            Table::Branches | Table::WebSearch | Table::Rules | Table::Workflows | Table::Chats => Reach::Neutral,
        }
    }
}

/// Whether `path` is `start` or below it.
fn starts_with(path: &[impl AsRef<str>], start: &[&str]) -> bool {
    path.len() >= start.len() && path.iter().zip(start).all(|(part, name)| part.as_ref() == *name)
}

/// What changing a table can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// Changes what an agent may do, or how sessions run: the user decides it in a session or edits it by hand.
    Agent,
    /// Changes only behavior inside the bounds the user set.
    Neutral,
}

/// Every key with its own placement rule, as the schema shows it. The tables' [`TableValue::ruled_keys`] report the
/// keys a file sets; a test checks each is listed here. `sessions.defaults.runtime` is ruled only when it's `"host"`.
pub const RULED_KEYS: [(&str, Rule); 8] = [
    ("workflows.branches.username", Rule::USERS_OWN),
    ("trust.reconfirm", Rule::USERS_OWN),
    ("tools.web_search.api_key", Rule::LOCAL),
    ("sessions.defaults.runtime", Rule::USERS_OWN),
    ("shipping.lands_by", Rule::USERS_OWN),
    ("sync.bring_in", Rule::KNOWN_USERS_OWN),
    ("sync.share_new_items", Rule::KNOWN_USERS_OWN),
    ("sync.others_issues", Rule::KNOWN_USERS_OWN),
];

impl Reach {
    /// What changing `key` can do: its table's reach, and a whole table that has others inside it (`workflows = { … }`) always
    /// reaches agents: replacing it would also remove what the write doesn't name. So does a key of no table: the write refuses
    /// it anyway.
    pub fn of_key(key: &crate::config::KeyPath) -> Reach {
        let Some(table) = Table::of_key(key) else {
            return Reach::Agent;
        };
        let whole = key.parts().len() == table.path().len();
        match whole && table.inside().next().is_some() {
            true => Reach::Agent,
            false => table.reach(),
        }
    }
}

/// Which levels may set a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Levels {
    Any,
    /// A project or parent folder's `.piton/`, never the global tier.
    Project,
}

/// Which file of a level's pair (`config.toml`, `config.local.toml`) may hold a key. A repository's `config.toml` is
/// committed, so it's written by whoever commits to the repository, and so is a local file that came with it; which other
/// files are the user's own is [`crate::config::Owner`]'s to say. (What a committed file grants is gated by trust, not by these
/// rules: `crate::trust`.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Files {
    /// Either file, at every level.
    Either,
    /// `config.local.toml` only, at every level, the global tier included: a secret, kept out of any file that might
    /// be shared or synced (`tools.web_search.api_key`).
    Local,
    /// Any file but a repository's committed `config.toml`: a value only the user may choose for themselves, which
    /// needn't be secret (`workflows.branches.username`, `trust.reconfirm`).
    UsersOwn,
    /// Only a file that's known to be the user's own: none of a repository, whether they trust it or not, and none Piton can't
    /// tell about (`sync`, which decides what's published).
    KnownUsersOwn,
}

/// Where a key may be set. Fixed by piton, not configurable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    pub levels: Levels,
    pub files: Files,
}

impl Rule {
    pub const PROJECT: Rule = Rule {
        levels: Levels::Project,
        files: Files::Either,
    };
    pub const LOCAL: Rule = Rule {
        levels: Levels::Any,
        files: Files::Local,
    };
    pub const USERS_OWN: Rule = Rule {
        levels: Levels::Any,
        files: Files::UsersOwn,
    };
    pub const KNOWN_USERS_OWN: Rule = Rule {
        levels: Levels::Any,
        files: Files::KnownUsersOwn,
    };
}

/// Why a table's value doesn't match its schema, and where in the file: the byte range of the value or key at fault,
/// when known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadError {
    pub message: String,
    pub span: Option<std::ops::Range<usize>>,
}

impl ReadError {
    pub fn at(span: std::ops::Range<usize>, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            span: Some(span),
        }
    }
}

impl From<toml::de::Error> for ReadError {
    fn from(error: toml::de::Error) -> Self {
        Self {
            message: error.message().to_string(),
            span: error.span(),
        }
    }
}

/// A table's value: how it's read, the keys it sets with their rules, and the checks the schema can't express.
pub trait TableValue: serde::de::DeserializeOwned {
    /// The table from its value in a parsed file, with each error's position. A table that serde reads directly
    /// keeps the default.
    fn read(value: Spanned<DeValue<'_>>) -> Result<Self, ReadError> {
        // serde reads an empty array as an empty struct: a table key must hold a table.
        match value.get_ref() {
            DeValue::Table(_) => {}
            DeValue::String(_)
            | DeValue::Integer(_)
            | DeValue::Float(_)
            | DeValue::Boolean(_)
            | DeValue::Datetime(_)
            | DeValue::Array(_) => return Err(ReadError::at(value.span(), "must be a table")),
        }
        Self::deserialize(toml::de::ValueDeserializer::from(value)).map_err(ReadError::from)
    }
    /// The keys this value sets (dotted, from the top of the file) with a rule; every other key may be set in any file
    /// at any level.
    fn ruled_keys(&self) -> Vec<(&'static str, Rule)> {
        Vec::new()
    }
    /// Values the schema accepts but piton can't use.
    fn check(&self) -> Result<(), Issue> {
        Ok(())
    }
    /// What this table grants, in a repository's committed file. Tables that grant nothing have none.
    fn grants(&self) -> crate::config::model::grants::Grants {
        crate::config::model::grants::Grants::new()
    }
    /// The table with only the grants `filter` keeps, and the grants left out.
    fn gated(
        self,
        _filter: &crate::config::model::grants::GrantFilter,
    ) -> (Self, Vec<crate::config::model::grants::GrantEntry>) {
        (self, Vec::new())
    }
}

/// How a table merges across levels, farthest first. `[tools.permissions]` merges per runtime instead (see
/// [`PermissionSettings`]).
pub trait Merge: Default {
    /// Folds a nearer level's value into this one.
    fn merge(&mut self, nearer: Self);
}

/// The keys of `keys` that are set, with their rule.
fn present(rule: Rule, keys: &[(&'static str, bool)]) -> Vec<(&'static str, Rule)> {
    keys.iter()
        .filter(|(_, set)| *set)
        .map(|(key, _)| (*key, rule))
        .collect()
}

/// Lists that only add: the base's entries, then the nearer's new ones.
fn union<T: PartialEq>(base: &mut Vec<T>, nearer: Vec<T>) {
    for item in nearer {
        if !base.contains(&item) {
            base.push(item);
        }
    }
}

/// A key the nearer level sets replaces the farther value.
pub(in crate::config::model) fn nearer<T>(base: &mut Option<T>, nearer: Option<T>) {
    if nearer.is_some() {
        *base = nearer;
    }
}

/// Grant paths: absolute, home-relative, or an environment variable the sandbox expands.
fn is_grant_path(path: &str) -> bool {
    path.starts_with('/') || path.starts_with("~/") || path == "~" || path.starts_with('$')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every key a table rules, set in a file, is listed in [`RULED_KEYS`] with the same rule, so the schema shows it.
    #[test]
    fn ruled_keys_are_listed() {
        let file = "[workflows.branches]\nusername = \"a\"\n[trust]\nreconfirm = \"never\"\n[tools.web_search]\napi_key = \"k\"\n\
                    [sessions.defaults]\nruntime = \"host\"\n[shipping]\nlands_by = \"push-only\"\n\
                    [sync]\nbring_in = \"picked\"\nshare_new_items = false\nothers_issues = \"inbox\"\n";
        let doc: toml::Table = toml::from_str(file).unwrap();
        let mut ruled = Vec::new();
        ruled.extend(
            doc["workflows"]["branches"]
                .clone()
                .try_into::<BranchesTable>()
                .unwrap()
                .ruled_keys(),
        );
        ruled.extend(doc["trust"].clone().try_into::<TrustTable>().unwrap().ruled_keys());
        ruled.extend(
            doc["tools"]["web_search"]
                .clone()
                .try_into::<WebSearchTable>()
                .unwrap()
                .ruled_keys(),
        );
        ruled.extend(
            doc["sessions"]
                .clone()
                .try_into::<SessionsTable>()
                .unwrap()
                .ruled_keys(),
        );
        ruled.extend(
            doc["shipping"]
                .clone()
                .try_into::<ShippingTable>()
                .unwrap()
                .ruled_keys(),
        );
        ruled.extend(doc["sync"].clone().try_into::<SyncTable>().unwrap().ruled_keys());
        assert_eq!(ruled, RULED_KEYS.to_vec());
    }

    /// Writes outside a session may change only the tables that don't decide what an agent may do.
    #[test]
    fn reach() {
        let neutral: Vec<_> = Table::ALL
            .into_iter()
            .filter(|t| t.reach() == Reach::Neutral)
            .map(Table::name)
            .collect();
        assert_eq!(
            neutral,
            ["workflows.branches", "tools.web_search", "rules", "workflows", "chats"]
        );
        // A key has the reach of the deepest table it's in; one that holds whole tables, the widest of theirs.
        for (key, reach) in [
            ("workflows.enabled", Reach::Neutral),
            ("workflows.branches.format", Reach::Neutral),
            ("tools.web_search.api_key", Reach::Neutral),
            ("tracker.provider", Reach::Agent),
            ("tracker", Reach::Agent),
            ("sync", Reach::Agent),
            ("sync.share_new_items", Reach::Agent),
            ("forge", Reach::Agent),
            ("shipping.lands_by", Reach::Agent),
            ("tools.permissions.allow", Reach::Agent),
            ("workflows", Reach::Agent),
            ("tools", Reach::Agent),
            ("chats", Reach::Neutral),
            ("nope.x", Reach::Agent),
        ] {
            let key = crate::config::KeyPath::parse(key).unwrap();
            assert_eq!(Reach::of_key(&key), reach, "{key}");
        }
    }

    #[test]
    fn tables_inside_others() {
        let inside = |table: Table| table.inside().map(Table::name).collect::<Vec<_>>();
        assert_eq!(inside(Table::Workflows), ["workflows.branches"]);
        assert_eq!(inside(Table::Tools), ["tools.web_search"]);
        assert!(inside(Table::Tracker).is_empty() && inside(Table::Sandbox).is_empty());
    }
}
