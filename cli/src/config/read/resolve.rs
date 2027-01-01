//! A chain of folders into one merged value, or one error, per part: each table of `config.toml`, the MCP servers,
//! policies, the project agent's instructions, and instruction folders.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde::Serialize;

use super::{
    ownership::{self, LOCAL_FILES, LOCAL_MCP, LocalOrigin, Reach, SettingsUnclear, settings_source},
    parse::{ConfigDoc, FileOrigin, RoleServer, load_mcp, read_config, read_text},
};
pub use crate::launch::SessionRuntime;
use crate::{
    config::{
        ConfigError,
        model::{
            duration::Timeout,
            grants::{Approval, GrantEntry, GrantFilter, Grants, KeptGrants, Owner},
            key::Location,
            level::{Chain, Level, LevelKind},
            paths::{FilePair, PITON_DIR, Paths, Sharing},
            tables::{
                BranchesTable, ChatsTable, Merge, ModelsTable, Origin, PermissionSettings, ProjectAppsTable, RoleTable,
                RulesTable, SandboxSettings, SandboxTable, SessionsTable, Shipping, ShippingTable, SyncSettings,
                SyncTable, Table, TableValue, ToolsTable, TrustTable, WebSearchTable, WorkersTable, Workflows,
                WorkflowsTable,
                bash::{self, BashTable},
                forge::ForgeProvider,
                sessions::{CapPool, DEFAULT_MAX_WORKING, WorkingCap},
                sync::{Ignored, NotYours},
                tracker::TrackerProvider,
            },
        },
    },
    processes::open_files::explain,
    project::{
        Relation, Workspace,
        repository::{Repository, SettingsSource},
    },
};

/// An integration role (`[tracker]` or `[forge]`) as the nearest table sets it. Serialized as `{"state": "on", "path",
/// "config"}`, `{"state": "off", "reason": "absent"}`, or `{"state": "off", "reason": "disabled", "path"}`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Role<P> {
    On { path: PathBuf, config: P },
    Off(RoleOff),
}

/// Why a role is off.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum RoleOff {
    /// No table in the chain.
    Absent,
    /// `provider = "none"` in the nearest table.
    Disabled { path: PathBuf },
}

/// Each integration role's server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoleServers {
    pub tracker: RoleServer,
    pub forge: RoleServer,
}

/// One part of a workspace's configuration: its merged value, or why its files can't be used. Each consumer fails only
/// on the parts it reads, so a broken `[tracker]` never stops permission checks. Serialized as `{"ok": value}` or
/// `{"error": {"message": ...}}`.
pub type Section<T> = Result<T, ConfigError>;

/// Everything resolved for one workspace: one part per table of `config.toml`, the MCP servers, policies, and
/// instruction folders. The global tier's host and client files aren't part of a workspace (see `read::global`).
#[derive(Debug, Serialize)]
pub struct Resolved {
    pub workspace: PathBuf,
    /// The checkout whose `.piton/` was read (a worker's source).
    pub source: PathBuf,
    /// The workspace's own checkout.
    pub checkout: PathBuf,
    pub global: PathBuf,
    /// The user's home folder (from the user database), for `~` in path values.
    pub home: PathBuf,
    pub runtime: SessionRuntime,
    #[serde(serialize_with = "section")]
    pub sandbox: Section<SandboxTable>,
    #[serde(serialize_with = "section")]
    pub workers: Section<WorkersTable>,
    #[serde(serialize_with = "section")]
    pub tools: Section<ResolvedTools>,
    #[serde(serialize_with = "section")]
    #[serde(rename = "workflows.branches")]
    pub branches: Section<BranchesTable>,
    /// The tracker: the nearest `[tracker]`, whole and validated.
    #[serde(serialize_with = "section")]
    #[serde(rename = "tracker")]
    pub tracker: Section<Role<TrackerProvider>>,
    /// The forge: the nearest `[forge]`, likewise.
    #[serde(serialize_with = "section")]
    #[serde(rename = "forge")]
    pub forge: Section<Role<ForgeProvider>>,
    /// Which server each of the two is on, known also when its table can't be used.
    pub role_servers: RoleServers,
    #[serde(serialize_with = "section")]
    #[serde(rename = "tools.web_search")]
    pub web_search: Section<WebSearchTable>,
    /// `[trust]` of the user's own files.
    #[serde(serialize_with = "section")]
    pub trust: Section<TrustTable>,
    #[serde(serialize_with = "section")]
    pub models: Section<ModelsTable>,
    #[serde(serialize_with = "section")]
    pub sessions: Section<SessionsTable>,
    /// `[sessions] max_working` and the pool of the level that sets it: fails when a `[sessions]` file can't be read.
    #[serde(skip)]
    pub working_cap: Section<WorkingCap>,
    #[serde(serialize_with = "section")]
    pub chats: Section<ChatsTable>,
    /// `[apps]`, each of the project's apps whole.
    #[serde(serialize_with = "section")]
    pub apps: Section<ProjectAppsTable>,
    /// `[shipping]`: how work lands, and what a file near the project proposes instead.
    #[serde(serialize_with = "section")]
    pub shipping: Section<Shipping>,
    /// `[sync]` of the user's own files, and the files where it's ignored.
    #[serde(serialize_with = "section")]
    pub sync: Section<SyncSettings>,
    /// Every level's servers.
    #[serde(serialize_with = "section")]
    pub mcp: Section<ResolvedMcp>,
    /// The global tier's servers alone: what pi loads in a project it doesn't trust, so an untrusted project's files
    /// can't break them.
    #[serde(serialize_with = "section")]
    pub mcp_global: Section<ResolvedMcp>,
    /// Every `POLICIES[.local].md`, farthest first, a level's shared file before its local one.
    #[serde(serialize_with = "section")]
    pub policies: Section<Vec<FileValue<String>>>,
    /// Each chat role's own instructions from the user ([`RoleInstructions`]).
    #[serde(serialize_with = "section")]
    pub role_instructions: Section<RoleInstructions>,
    /// Rule and skill folders from the `.agents/` chain.
    #[serde(serialize_with = "section")]
    pub instructions: Section<Instructions>,
    /// `[rules]`: the base rules' switches, each rule's nearest.
    #[serde(serialize_with = "section")]
    pub rules: Section<RulesTable>,
    /// `[workflows]`: whether the workspace uses workflows, and which file turned them off.
    #[serde(serialize_with = "section")]
    pub workflows: Section<Workflows>,
    /// The grants left out because the user hasn't trusted what they came with (`crate::trust`).
    pub untrusted: Vec<GrantEntry>,
    /// The same, by the file each is in.
    #[serde(skip)]
    pub left_out: LeftOut,
    /// Every file read, with its level.
    pub files: Vec<FileOrigin>,
    /// Every path whose appearance, change, or removal changes the result: each level folder and each candidate
    /// file, existing or not. Clients cache the result until one of these changes.
    pub watch: Vec<PathBuf>,
}

impl Resolved {
    /// One part by its name in the output (`sandbox`, `tools`, `tracker`, …): its value, or why its files can't be used.
    /// `None` for a name that isn't a part.
    pub fn part(&self, part: &str) -> Option<Result<serde_json::Value, String>> {
        let mut json = serde_json::to_value(self).ok()?;
        let serde_json::Value::Object(mut section) = json.get_mut(part)?.take() else {
            return None;
        };
        Some(match (section.remove("ok"), section.remove("error")) {
            (Some(value), None) => Ok(value),
            (None, Some(error)) => Err(error
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string()),
            (Some(_), Some(_)) | (None, None) => return None,
        })
    }

    /// Every part's name, for messages.
    pub const PARTS: [&'static str; 21] = [
        "sandbox",
        "workers",
        "tools",
        "workflows.branches",
        "tracker",
        "forge",
        "tools.web_search",
        "trust",
        "models",
        "sessions",
        "chats",
        "apps",
        "shipping",
        "sync",
        "mcp",
        "mcp_global",
        "policies",
        "role_instructions",
        "instructions",
        "rules",
        "workflows",
    ];

    /// Every part that can't be used, by its name in the output.
    pub fn errors(&self) -> Vec<(&'static str, &ConfigError)> {
        let Resolved {
            sandbox,
            workers,
            tools,
            branches,
            tracker,
            forge,
            web_search,
            trust,
            models,
            sessions,
            // Its error is `sessions`'.
            working_cap: _,
            chats,
            apps,
            shipping,
            sync,
            mcp,
            mcp_global,
            policies,
            role_instructions,
            instructions,
            rules,
            workflows,
            role_servers: _,
            untrusted: _,
            left_out: _,
            workspace: _,
            source: _,
            checkout: _,
            global: _,
            home: _,
            runtime: _,
            files: _,
            watch: _,
        } = self;
        [
            ("sandbox", sandbox.as_ref().err()),
            ("workers", workers.as_ref().err()),
            ("tools", tools.as_ref().err()),
            ("workflows.branches", branches.as_ref().err()),
            ("tracker", tracker.as_ref().err()),
            ("forge", forge.as_ref().err()),
            ("tools.web_search", web_search.as_ref().err()),
            ("trust", trust.as_ref().err()),
            ("models", models.as_ref().err()),
            ("sessions", sessions.as_ref().err()),
            ("chats", chats.as_ref().err()),
            ("apps", apps.as_ref().err()),
            ("shipping", shipping.as_ref().err()),
            ("sync", sync.as_ref().err()),
            ("mcp", mcp.as_ref().err()),
            ("mcp_global", mcp_global.as_ref().err()),
            ("policies", policies.as_ref().err()),
            ("role_instructions", role_instructions.as_ref().err()),
            ("instructions", instructions.as_ref().err()),
            ("rules", rules.as_ref().err()),
            ("workflows", workflows.as_ref().err()),
        ]
        .into_iter()
        .filter_map(|(name, error)| error.map(|error| (name, error)))
        .collect()
    }
}

pub(super) fn section<T: Serialize, S: serde::Serializer>(
    value: &Section<T>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeMap;
    #[derive(Serialize)]
    struct Error {
        message: String,
    }
    let mut map = serializer.serialize_map(Some(1))?;
    match value {
        Ok(value) => map.serialize_entry("ok", value)?,
        Err(error) => map.serialize_entry(
            "error",
            &Error {
                message: error.to_string(),
            },
        )?,
    }
    map.end()
}

/// `[tools]` resolved: its permission rules, and the bash tool's settings.
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedTools {
    pub permissions: ResolvedPermissions,
    pub bash: ResolvedBash,
}

/// `[tools.bash]` resolved, its default filled in.
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedBash {
    /// The limit of a command the agent gave none.
    #[serde(serialize_with = "time_limit")]
    pub timeout: Timeout,
}

/// A time limit for the pi package, which passes it on in seconds and names it as the file writes it.
fn time_limit<S: serde::Serializer>(timeout: &Timeout, serializer: S) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum Limit {
        After { seconds: f64, text: String },
        Never,
    }
    match timeout {
        Timeout::After(limit) => Limit::After {
            seconds: limit.get().as_secs_f64(),
            text: limit.to_string(),
        },
        Timeout::Never => Limit::Never,
    }
    .serialize(serializer)
}

/// The merged permission rules, and each table they came from.
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedPermissions {
    pub merged: PermissionSettings,
    /// Each permission table of the current runtime that sets something, in merge order, with its own rules: for
    /// inspection (which file sets a rule).
    pub sources: Vec<PermissionSource>,
}

/// The `.agents/` chain's folders. Every candidate is listed, existing or not: clients watch them.
#[derive(Debug, Clone, Serialize)]
pub struct Instructions {
    /// Rule folders, farthest first: `<level>/rules`.
    pub rules: Vec<PathBuf>,
    /// Skill folders piton adds to pi's own discovery, farthest first (pi discovers the repository's own).
    pub skills: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PermissionSource {
    pub path: PathBuf,
    pub level: LevelKind,
    /// `shared` (`[tools.permissions]`) or the runtime (`[tools.permissions.<runtime>]`).
    pub scope: PermissionScope,
    /// Which file of the level's pair.
    pub sharing: Sharing,
    pub settings: PermissionSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionScope {
    Shared,
    Host,
    Sandbox,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileValue<T> {
    pub path: PathBuf,
    pub value: T,
}

/// MCP servers by name, the nearest entry replacing the whole entry; names that differ only by `-` and `_` conflict.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ResolvedMcp {
    pub servers: Vec<McpServer>,
    #[serde(rename = "autoEnableCodemode", skip_serializing_if = "Option::is_none")]
    pub auto_enable_codemode: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct McpServer {
    pub name: String,
    pub config: serde_json::Map<String, serde_json::Value>,
    pub origin: McpOrigin,
}

/// Where a resolved MCP server's entry comes from. Serialized as `{"kind": "file", "path", "level"}` or
/// `{"kind": "built_in"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum McpOrigin {
    /// An `mcp[.local].json` file, and its level: pi loads only global entries in a project it doesn't trust.
    File { path: PathBuf, level: LevelKind },
    /// Piton's own server (`piton mcp`), which every resolution starts with; any file's entry of the same name replaces
    /// it.
    BuiltIn,
}

impl McpOrigin {
    /// What to name it in a message: the file, or Piton itself.
    pub fn describe(&self) -> String {
        match self {
            McpOrigin::File { path, .. } => path.display().to_string(),
            McpOrigin::BuiltIn => "Piton (built in)".into(),
        }
    }
}

/// The name of Piton's built-in MCP server.
pub const PITON_MCP_SERVER: &str = "piton";

/// Piton's own MCP server, run by `binary`: `<binary> mcp`.
fn built_in_mcp(binary: &Path) -> McpServer {
    let mut config = serde_json::Map::new();
    config.insert("command".into(), binary.to_string_lossy().into_owned().into());
    config.insert("args".into(), serde_json::json!(["mcp"]));
    McpServer {
        name: PITON_MCP_SERVER.into(),
        config,
        origin: McpOrigin::BuiltIn,
    }
}

/// A level's `config.toml` or `config.local.toml` as read: its document, or why it can't be used. The error is kept
/// as text so every part that reads the file can report it.
enum Doc {
    Read(ConfigDoc),
    Failed {
        path: PathBuf,
        owner: Owner,
        sharing: Sharing,
        error: FailedRead,
    },
}

enum FailedRead {
    Io(std::io::ErrorKind, String),
    Invalid { at: Option<Location>, reason: String },
}

impl From<ConfigError> for FailedRead {
    fn from(error: ConfigError) -> Self {
        match error {
            // As the user reads it: the text loses the system's error number.
            ConfigError::Read { source, .. } => FailedRead::Io(source.kind(), explain(&source)),
            ConfigError::Invalid { at, reason, .. } => FailedRead::Invalid { at, reason },
            other @ (ConfigError::NotInProjectConfig { .. }
            | ConfigError::ProjectOnly { .. }
            | ConfigError::GlobalOnly { .. }
            | ConfigError::LocalOnly { .. }
            | ConfigError::NotTheUsersOwn { .. }
            | ConfigError::GitNotRun(_)
            | ConfigError::Conflict { .. }) => FailedRead::Invalid {
                at: None,
                reason: other.to_string(),
            },
        }
    }
}

impl Doc {
    fn get(&self) -> Result<&ConfigDoc, ConfigError> {
        match self {
            Doc::Read(doc) => Ok(doc),
            Doc::Failed { path, error, .. } => Err(match error {
                FailedRead::Io(kind, message) => ConfigError::Read {
                    path: path.clone(),
                    source: std::io::Error::new(*kind, message.clone()),
                },
                FailedRead::Invalid { at, reason } => ConfigError::Invalid {
                    path: path.clone(),
                    at: at.clone(),
                    reason: reason.clone(),
                },
            }),
        }
    }
}

/// The grants a resolution left out, by the file each is in: what `piton sandbox show`, `piton config check`, and
/// `explain` name.
pub type LeftOut = BTreeMap<PathBuf, Grants>;

/// Every grant of `left_out` once, sorted.
fn flat(left_out: &LeftOut) -> Vec<GrantEntry> {
    let all: Grants = left_out.values().flatten().cloned().collect();
    all.into_iter().collect()
}

/// Every level's configuration files, read once, in merge order: per level the shared file, then the local one. Each
/// file's grants are kept as its owner says ([`KeptGrants`], which `crate::trust` makes).
struct Docs {
    docs: Vec<Doc>,
    left_out: std::cell::RefCell<LeftOut>,
}

impl Docs {
    fn read(levels: &[Level], files: &mut Vec<FileOrigin>, kept: &KeptGrants) -> Self {
        let mut docs = Vec::new();
        for level in levels {
            let pair = FilePair::project(&level.dir);
            for (sharing, path) in pair.paths() {
                let path = path.to_path_buf();
                let owner = kept.owner(level, &path, sharing);
                match read_config(&path, level.kind, sharing, owner.clone()) {
                    Ok(None) => {}
                    Ok(Some(doc)) => {
                        files.push(FileOrigin {
                            path,
                            level: level.kind,
                        });
                        docs.push(Doc::Read(doc));
                    }
                    Err(error) => docs.push(Doc::Failed {
                        path,
                        owner,
                        sharing,
                        error: error.into(),
                    }),
                }
            }
        }
        Self {
            docs,
            left_out: Default::default(),
        }
    }

    /// Each file's `table` part that it sets, in merge order, with the grants its owner keeps. A file that can't be read
    /// fails every part.
    fn parts<T: TableValue>(&self, table: Table) -> Result<Vec<(T, &ConfigDoc)>, ConfigError> {
        let mut parts = Vec::new();
        for doc in &self.docs {
            let doc = doc.get()?;
            if let Some(value) = doc.part::<T>(table)? {
                let value = match doc.owner.filter() {
                    Some(filter) => {
                        let (value, out) = value.gated(filter);
                        if !out.is_empty() {
                            let mut left_out = self.left_out.borrow_mut();
                            left_out.entry(doc.origin.path.clone()).or_default().extend(out);
                        }
                        value
                    }
                    None => value,
                };
                parts.push((value, doc));
            }
        }
        Ok(parts)
    }

    /// What the files in `dir` that aren't the user's own grant, in every gated part: what trust is asked about. A part
    /// that can't be read grants nothing here; its error is the part's own.
    fn grants(&self, dir: &Path) -> Grants {
        let mut grants = Grants::new();
        for doc in &self.docs {
            let Ok(doc) = doc.get() else { continue };
            if doc.owner.filter().is_none() || doc.origin.path.parent() != Some(dir) {
                continue;
            }
            if let Ok(Some(table)) = doc.part::<SandboxTable>(Table::Sandbox) {
                grants.extend(table.grants());
            }
            if let Ok(Some(table)) = doc.part::<ToolsTable>(Table::Tools) {
                grants.extend(TableValue::grants(&table));
            }
            if let Ok(Some(table)) = doc.part::<SessionsTable>(Table::Sessions) {
                grants.extend(table.grants());
            }
            if let Ok(Some(table)) = doc.part::<ModelsTable>(Table::Models) {
                grants.extend(table.grants());
            }
            if let Ok(Some(table)) = doc.part::<WorkersTable>(Table::Workers) {
                grants.extend(TableValue::grants(&table));
            }
            if let Ok(Some(table)) = doc.part::<TrustTable>(Table::Trust) {
                grants.extend(table.grants());
            }
        }
        grants
    }

    /// The nearest `[sessions] max_working` and where it's counted: the folder whose `.piton/` sets it, or the global
    /// pool when only the global files set it (or none does).
    fn working_cap(&self) -> Section<WorkingCap> {
        let nearest = self
            .parts::<SessionsTable>(Table::Sessions)?
            .into_iter()
            .rev()
            .find_map(|(table, doc)| table.max_working.map(|max| (max, doc)));
        Ok(match nearest {
            None => WorkingCap {
                max: DEFAULT_MAX_WORKING,
                pool: CapPool::Global,
            },
            Some((max, doc)) => WorkingCap {
                max,
                pool: match doc.origin.level {
                    LevelKind::Global => CapPool::Global,
                    // `<folder>/.piton/config[.local].toml`.
                    LevelKind::Parent | LevelKind::Repository => CapPool::Folder {
                        path: doc
                            .origin
                            .path
                            .parent()
                            .and_then(Path::parent)
                            .unwrap_or(&doc.origin.path)
                            .to_path_buf(),
                    },
                },
            },
        })
    }

    /// One part merged across the chain, farthest first, by its table's merge rule.
    fn merged<T: TableValue + Merge>(&self, table: Table) -> Section<T> {
        let mut merged = T::default();
        for (value, _) in self.parts::<T>(table)? {
            merged.merge(value);
        }
        Ok(merged)
    }

    /// Whether the chain uses workflows: the nearest `[workflows] enabled`, on when none sets it.
    fn workflows(&self) -> Section<Workflows> {
        let parts = self.parts::<WorkflowsTable>(Table::Workflows)?;
        Ok(Workflows::decide(
            parts.into_iter().map(|(table, doc)| (table, doc.origin.path.as_path())),
        ))
    }

    /// How work lands. `forge` is the resolved role: its broken table says nothing about whether there's one.
    fn shipping(&self, forge: &Section<Role<ForgeProvider>>, source: &Path) -> Section<Shipping> {
        let invalid = |reason: String| ConfigError::invalid(source.join(PITON_DIR), reason);
        let forge = match forge {
            Ok(Role::On { .. }) => true,
            Ok(Role::Off(_)) => false,
            Err(e) => return Err(invalid(format!("how work lands depends on the forge: {e}"))),
        };
        let parts = self.parts::<ShippingTable>(Table::Shipping)?;
        let parts = parts
            .into_iter()
            .map(|(table, doc)| (table, doc.origin.level, doc.origin.path.as_path()));
        Shipping::decide(parts, forge).map_err(|e| invalid(e.to_string()))
    }

    /// What's exchanged with the tracker, by the user's own files. Any other file isn't read for it, so nothing in one can
    /// make the user's answers fail.
    fn sync(&self) -> Section<SyncSettings> {
        let mut parts = Vec::new();
        let mut ignored = Vec::new();
        for doc in &self.docs {
            let (path, owner, sharing) = match doc {
                Doc::Read(doc) => (&doc.origin.path, &doc.owner, doc.sharing),
                Doc::Failed {
                    path, owner, sharing, ..
                } => (path, owner, *sharing),
            };
            match NotYours::of(owner, sharing) {
                Some(why) => {
                    if doc.get().is_ok_and(|doc| doc.has(Table::Sync)) {
                        ignored.push(Ignored {
                            path: path.clone(),
                            why,
                        });
                    }
                }
                None => {
                    if let Some(table) = doc.get()?.part::<SyncTable>(Table::Sync)? {
                        parts.push((table, path.clone()));
                    }
                }
            }
        }
        Ok(SyncSettings::decide(parts, ignored))
    }

    /// Where an integration role is, by the nearest file that has its table, or that can't be read.
    fn role_server(&self, table: Table) -> RoleServer {
        let of = |doc: &Doc| match doc {
            Doc::Read(doc) => doc.role_server(table),
            Doc::Failed { path, .. } => Some(RoleServer::Unclear { path: path.clone() }),
        };
        self.docs.iter().rev().find_map(of).unwrap_or(RoleServer::Usual)
    }

    /// An integration role: the nearest file's table, whole.
    fn role<P>(&self, table: Table) -> Section<Role<P>>
    where
        RoleTable<P>: TableValue,
    {
        Ok(match self.parts::<RoleTable<P>>(table)?.pop() {
            None => Role::Off(RoleOff::Absent),
            Some((RoleTable::Off(_), doc)) => Role::Off(RoleOff::Disabled {
                path: doc.origin.path.clone(),
            }),
            Some((RoleTable::On(config), doc)) => Role::On {
                path: doc.origin.path.clone(),
                config,
            },
        })
    }
}

/// Resolves a workspace: both chains, each part on its own, with the grants `kept` keeps.
/// Fails as a whole only when a level folder exists but can't be listed, since skipping it could drop a deny rule.
pub fn resolve(
    workspace: &Workspace,
    paths: &Paths,
    runtime: SessionRuntime,
    kept: &KeptGrants,
) -> Result<Resolved, ConfigError> {
    let chain = Chain::for_workspace(workspace, &paths.home, &paths.global);
    read_chain(&chain, &workspace.path, &paths.home, runtime, kept)
}

/// The global tier's `config.toml` alone: the defaults every project inherits, without any project's files.
pub fn resolve_global_project(paths: &Paths) -> Result<Resolved, ConfigError> {
    let chain = Chain::global_only(&paths.global);
    read_chain(
        &chain,
        &paths.global,
        &paths.home,
        SessionRuntime::Host,
        &KeptGrants::none(),
    )
}

/// What a trust decision is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustSubject {
    /// A project's repository: its committed file, and its local files that came with it.
    Repository,
    /// The settings of a folder above projects that are in a Git repository: whether they're the user's own.
    Folder,
    /// The files in a Git repository that fnox loads for a workspace.
    Fnox,
}

/// What a trust decision is about, with what only that one is kept by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustAbout {
    Repository,
    Folder,
    /// The answer is for these contents (`launch/fnox_files.rs`) in the repository at the source: changed ones are another
    /// question.
    Fnox {
        contents: String,
    },
}

impl TrustAbout {
    pub fn subject(&self) -> TrustSubject {
        match self {
            TrustAbout::Repository => TrustSubject::Repository,
            TrustAbout::Folder => TrustSubject::Folder,
            TrustAbout::Fnox { .. } => TrustSubject::Fnox,
        }
    }
}

/// What one trust decision is made from: what its files grant, and the nearest `[trust]` of the user's own files.
#[derive(Debug, Clone)]
pub struct TrustInputs {
    pub about: TrustAbout,
    /// What the user is asked about: the checkout whose `.piton/` was read (a worker's source), the folder, or the
    /// workspace fnox's files are loaded for.
    pub source: PathBuf,
    /// The workspace's own checkout, where pi reads `.pi/` and `.agents/skills/`.
    pub checkout: PathBuf,
    pub grants: Grants,
    /// Those of `grants` that never apply before the user saw them, however long they've trusted the rest.
    pub shown_first: Grants,
    pub trust: TrustTable,
    /// The servers its MCP files add, which pi loads only once it's trusted.
    pub mcp_servers: Vec<String>,
    /// What all of this was read from: what an answer is kept for.
    pub read_from: ReadFrom,
}

/// Which repositories a decision's files were in when they were read.
#[derive(Debug, Clone)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub enum ReadFrom {
    /// The one at the source, and the one in the checkout when that's a worker.
    Checkout {
        source: Repository,
        clone: Option<Repository>,
    },
    /// Those a folder's settings come from, or why nobody can tell.
    Settings(Result<SettingsSource, SettingsUnclear>),
    /// There's no project: only the folders above were read.
    NoProject,
}

impl ReadFrom {
    /// Whether the checkout's repositories are the ones `source` and `clone` found before.
    pub fn continues(&self, source: &Repository, clone: Option<&Repository>) -> bool {
        match self {
            ReadFrom::Checkout {
                source: now,
                clone: its,
            } => {
                now.continues(source)
                    && match (its, clone) {
                        (Some(now), Some(then)) => now.continues(then),
                        (None, None) => true,
                        (Some(_), None) | (None, Some(_)) => false,
                    }
            }
            ReadFrom::Settings(_) | ReadFrom::NoProject => false,
        }
    }

    /// Whether the checkout's repositories are still where they were.
    pub fn is_there(&self) -> bool {
        match self {
            ReadFrom::Checkout { source, clone } => std::iter::once(source).chain(clone).all(|r| r.is_at(r.path())),
            ReadFrom::Settings(_) | ReadFrom::NoProject => true,
        }
    }
}

/// What trust is read for.
#[derive(Debug, Clone, Copy)]
pub enum TrustRead<'a> {
    Workspace(&'a Workspace),
    /// The settings of a folder, and of those above it, with no project below.
    Folder(&'a Path),
}

/// What a workspace's trust is decided from: the folders above it that need a decision of their own, farthest first, then
/// the repository, and where the project's local files came from.
#[derive(Debug, Clone)]
pub struct WorkspaceInputs {
    pub folders: Vec<TrustInputs>,
    pub repository: TrustInputs,
    /// The local files that aren't the user's own, by path.
    pub locals: Vec<(PathBuf, LocalOrigin)>,
    /// Every folder above whose settings were read, with where they came from: `None` when that's no repository. One that
    /// can't be told isn't here, since nothing it adds applies.
    pub above: Vec<(PathBuf, Option<SettingsSource>)>,
    levels: Vec<Level>,
}

impl WorkspaceInputs {
    /// The nearest `[trust]` of the files that are the user's own under `kept`.
    pub fn trust_table(&self, kept: &KeptGrants) -> Result<TrustTable, ConfigError> {
        Docs::read(&self.levels, &mut Vec::new(), kept).merged(Table::Trust)
    }
}

/// What's known about a project's local file from before (`crate::trust`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Known {
    Nothing,
    /// It was seen in the repository: it stays the repository's when Git no longer has it.
    CameWithGit,
    /// The user said it's theirs: its history no longer counts, only what Git has now.
    Claimed,
}

/// What trust is decided from. `known` says what was recorded about a local file of a repository. Everything is read from
/// the repositories that were looked at first: they're looked at again at the end.
pub fn trust_inputs(
    read: &TrustRead<'_>,
    paths: &Paths,
    known: &dyn Fn(&Path, &Repository) -> Known,
) -> Result<WorkspaceInputs, ConfigError> {
    let look = |path: &Path| {
        Repository::at(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })
    };
    let (workspace, looked) = match read {
        TrustRead::Workspace(workspace) => {
            let looked = ReadFrom::Checkout {
                source: look(workspace.source())?,
                clone: match &workspace.relation {
                    Relation::Source => None,
                    Relation::Worker { .. } => Some(look(&workspace.checkout)?),
                },
            };
            ((*workspace).clone(), looked)
        }
        // The chain of what's inside it: the folder is then the nearest one above.
        TrustRead::Folder(folder) => {
            let inside = folder.join(PITON_DIR);
            let workspace = Workspace {
                path: inside.clone(),
                checkout: inside,
                relation: Relation::Source,
            };
            (workspace, ReadFrom::NoProject)
        }
    };
    let workspace = &workspace;
    let chain = Chain::for_workspace(workspace, &paths.home, &paths.global);
    let (piton, _) = existing_levels(&chain)?;
    let own = chain.source.join(PITON_DIR);

    let mut parents: Vec<PathBuf> = Vec::new();
    for level in chain.piton.iter().chain(&chain.agents) {
        if level.kind == LevelKind::Parent
            && let Some(folder) = level.dir.parent()
            && !parents.iter().any(|f| f == folder)
        {
            parents.push(folder.to_path_buf());
        }
    }
    parents.sort_by_key(|folder| folder.components().count());
    let parents: Vec<_> = parents
        .into_iter()
        .map(|folder| {
            let source = settings_source(&folder, &paths.home);
            (folder, source)
        })
        .collect();

    let mut owners = BTreeMap::new();
    let mut locals = Vec::new();
    let mut lines = Grants::new();
    let source = match &looked {
        ReadFrom::Checkout { source, .. } => Some(source),
        ReadFrom::Settings(_) | ReadFrom::NoProject => None,
    };
    for (name, source) in LOCAL_FILES.into_iter().filter_map(|name| Some((name, source?))) {
        let file = own.join(name);
        let (reach, sighted) = match known(&file, source) {
            Known::Nothing => (Reach::History, false),
            Known::CameWithGit => (Reach::Now, true),
            Known::Claimed => (Reach::Now, false),
        };
        let found = ownership::local_file(&chain.source, name, &paths.home, reach)?;
        let origin = match (found, sighted) {
            (None | Some(LocalOrigin::User), false) => continue,
            (Some(LocalOrigin::Unverified), false) => LocalOrigin::Unverified,
            (Some(LocalOrigin::Unknown), false) => LocalOrigin::Unknown,
            (Some(LocalOrigin::Repository), _) | (_, true) => LocalOrigin::Repository,
        };
        let owner = match origin {
            LocalOrigin::User => Owner::User,
            LocalOrigin::Unverified => Owner::Unverified,
            LocalOrigin::Repository | LocalOrigin::Unknown => {
                if found.is_some() {
                    lines.insert(GrantEntry::local_file(name));
                }
                Owner::Repository(GrantFilter::All)
            }
        };
        owners.insert(file.clone(), owner);
        locals.push((file, origin));
    }

    for (folder, source) in &parents {
        if source.is_some() {
            owners.insert(folder.clone(), Owner::Folder(GrantFilter::All));
        }
    }

    let kept = KeptGrants::checked(GrantFilter::All, owners);
    let docs = Docs::read(&piton, &mut Vec::new(), &kept);
    let servers = |files: &[PathBuf]| {
        files
            .iter()
            .filter_map(|file| load_mcp(file).ok().flatten())
            .flat_map(|file| file.mcp_servers.keys().cloned().collect::<Vec<_>>())
            .collect::<Vec<_>>()
    };
    let folders = parents
        .iter()
        .filter_map(|(folder, source)| Some((folder.clone(), source.clone()?)))
        .map(|(folder, source)| {
            // A folder only above the checkout (the one a source's workers are in) has skills alone.
            let dir = folder.join(PITON_DIR);
            let read = piton.iter().any(|level| level.dir == dir);
            let grants = docs.grants(&dir);
            TrustInputs {
                about: TrustAbout::Folder,
                shown_first: grants
                    .intersection(&[GrantEntry::host_runtime()].into())
                    .cloned()
                    .collect(),
                grants,
                trust: TrustTable::default(),
                mcp_servers: match read {
                    true => servers(&[dir.join("mcp.json"), dir.join(LOCAL_MCP)]),
                    false => Vec::new(),
                },
                checkout: folder.clone(),
                source: folder,
                read_from: ReadFrom::Settings(source),
            }
        })
        .collect();
    let mut mcp = vec![own.join("mcp.json")];
    if !matches!(kept.local(&own.join(LOCAL_MCP)), Owner::User | Owner::Unverified) {
        mcp.push(own.join(LOCAL_MCP));
    }
    let mut grants = docs.grants(&own);
    grants.extend(lines.iter().cloned());
    let mcp_servers = servers(&mcp);
    match &looked {
        ReadFrom::Checkout { source, clone } => {
            for repository in std::iter::once(source).chain(clone) {
                if !repository.is_at(repository.path()) {
                    return Err(ConfigError::replaced(repository.path()));
                }
            }
        }
        ReadFrom::Settings(_) | ReadFrom::NoProject => {}
    }
    for (folder, source) in &parents {
        let same = match (settings_source(folder, &paths.home), source) {
            (Some(Ok(now)), Some(Ok(then))) => now.continues(then),
            (Some(Err(now)), Some(Err(then))) => now == *then,
            (None, None) => true,
            (Some(_) | None, Some(_) | None) => false,
        };
        if !same {
            return Err(ConfigError::replaced(folder));
        }
    }
    let above = parents
        .into_iter()
        .filter_map(|(folder, source)| Some((folder, source.transpose().ok()?)))
        .collect();
    Ok(WorkspaceInputs {
        folders,
        repository: TrustInputs {
            about: TrustAbout::Repository,
            source: chain.source.clone(),
            checkout: chain.checkout.clone(),
            grants,
            shown_first: lines,
            trust: TrustTable::default(),
            mcp_servers,
            read_from: looked,
        },
        locals,
        above,
        levels: piton,
    })
}

/// The MCP files whose hosts the network gate trusts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpHosts {
    pub files: Vec<PathBuf>,
    /// The project's own local file among them, by its checkout: one that comes with a pull isn't the user's, so it's
    /// looked at again each time it's read.
    pub source: PathBuf,
}

impl McpHosts {
    /// The project's own local file.
    pub fn local(&self) -> PathBuf {
        self.source.join(PITON_DIR).join(LOCAL_MCP)
    }

    /// Whether it's the user's as Git says now.
    pub fn local_is_own(&self, home: &Path) -> bool {
        match ownership::local_file(&self.source, LOCAL_MCP, home, Reach::Now) {
            Ok(None | Some(LocalOrigin::User | LocalOrigin::Unverified)) => true,
            Ok(Some(LocalOrigin::Repository | LocalOrigin::Unknown)) | Err(_) => false,
        }
    }
}

/// What a launch or a new worker needs from a workspace's configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchConfig {
    /// The `[sandbox]` of the `.piton/` chain, each entry with the file it came from.
    pub sandbox: SandboxSettings,
    /// The merged `[workers]`.
    pub workers: WorkersTable,
    /// The checkout whose `.piton/` was read (a worker's source).
    pub source: PathBuf,
    /// The workspace's own checkout, where pi reads `.pi/` and `.agents/skills/`.
    pub checkout: PathBuf,
    /// The existing level folders of both chains, farthest first: a sandbox reads its whole configuration.
    pub levels: Vec<PathBuf>,
    /// The MCP files whose hosts the network gate trusts, farthest first: the global level's, and the `mcp.local.json` of
    /// every folder above and of the source that's the user's own, there or not. Never a file of an `.agents/` folder.
    pub mcp_hosts: McpHosts,
    /// The `[sandbox]` grants left out: what `piton sandbox show` names.
    pub untrusted: Vec<GrantEntry>,
    /// Which fnox files in a repository the user said yes to.
    pub fnox: Approval,
}

/// The parts of a workspace's configuration a launch reads: `[sandbox]` and `[workers]` merged along the `.piton/`
/// chain with the grants `kept` keeps, and the chains' existing folders. Only these two parts can refuse a launch; the pi
/// package's parts are checked by [`resolve`] in the pi package.
pub fn resolve_launch(workspace: &Workspace, paths: &Paths, kept: &KeptGrants) -> Result<LaunchConfig, ConfigError> {
    let chain = Chain::for_workspace(workspace, &paths.home, &paths.global);
    let (piton, levels) = existing_levels(&chain)?;
    let docs = Docs::read(&piton, &mut Vec::new(), kept);
    let mut sandbox = SandboxSettings::default();
    for (table, doc) in docs.parts::<SandboxTable>(Table::Sandbox)? {
        let origin = match &doc.owner {
            Owner::Repository(_) | Owner::Folder(GrantFilter::None) => Origin::Committed,
            Owner::User | Owner::Unverified | Owner::Folder(GrantFilter::All | GrantFilter::Only(_)) => {
                Origin::UsersOwn
            }
        };
        sandbox.add(table, &doc.origin.path, origin);
    }
    let workers = docs.merged(Table::Workers)?;
    let locals = chain.piton.iter().filter_map(|level| {
        let file = level.dir.join(LOCAL_MCP);
        match kept.owner(level, &file, Sharing::Local) {
            Owner::User | Owner::Unverified | Owner::Folder(GrantFilter::All | GrantFilter::Only(_)) => Some(file),
            Owner::Folder(GrantFilter::None) | Owner::Repository(_) => None,
        }
    });
    let mcp_hosts = McpHosts {
        files: std::iter::once(chain.global.join("mcp.json")).chain(locals).collect(),
        source: chain.source.clone(),
    };
    Ok(LaunchConfig {
        sandbox,
        workers,
        source: chain.source.clone(),
        checkout: chain.checkout.clone(),
        levels,
        mcp_hosts,
        untrusted: flat(&docs.left_out.take()),
        fnox: kept.fnox.clone(),
    })
}

/// Whether a workspace uses workflows: which of the pi package's parts its launches load. Reads only `[workflows]`.
/// An error is the part's own; the caller decides what a launch does with it.
pub fn resolve_workflows(workspace: &Workspace, paths: &Paths) -> Section<Workflows> {
    let chain = Chain::for_workspace(workspace, &paths.home, &paths.global);
    let (piton, _) = existing_levels(&chain)?;
    // It grants nothing, so nobody's trust matters.
    Docs::read(&piton, &mut Vec::new(), &KeptGrants::none()).workflows()
}

/// A workspace's existing level folders of both chains, farthest first, without reading their files: what
/// [`resolve_launch`] closes in the sandbox, and what `piton config protected` protects outside a session.
pub fn launch_levels(workspace: &Workspace, paths: &Paths) -> Result<Vec<PathBuf>, ConfigError> {
    let chain = Chain::for_workspace(workspace, &paths.home, &paths.global);
    Ok(existing_levels(&chain)?.1)
}

/// The existing `.piton/` levels, and every existing level folder of both chains, farthest first.
fn existing_levels(chain: &Chain) -> Result<(Vec<Level>, Vec<PathBuf>), ConfigError> {
    let mut piton = Vec::new();
    let mut levels = Vec::new();
    for level in &chain.piton {
        if check_level(level)? {
            piton.push(level.clone());
            levels.push(level.dir.clone());
        }
    }
    for level in &chain.agents {
        if check_level(level)? && !levels.contains(&level.dir) {
            levels.push(level.dir.clone());
        }
    }
    Ok((piton, levels))
}

/// A level folder that exists but can't be listed is an error: skipping it would silently drop a deny rule.
fn check_level(level: &Level) -> Result<bool, ConfigError> {
    match std::fs::read_dir(&level.dir) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => {
            Err(ConfigError::invalid(&level.dir, "must be a folder"))
        }
        Err(source) => Err(ConfigError::Read {
            path: level.dir.clone(),
            source,
        }),
    }
}

fn read_chain(
    chain: &Chain,
    workspace: &Path,
    home: &Path,
    runtime: SessionRuntime,
    kept: &KeptGrants,
) -> Result<Resolved, ConfigError> {
    let mut watch = Vec::new();
    let mut files = Vec::new();
    let mut piton = Vec::new();
    for level in &chain.piton {
        watch.push(level.dir.clone());
        if check_level(level)? {
            piton.push(level.clone());
        }
    }
    for level in &chain.agents {
        watch.push(level.dir.clone());
        check_level(level)?;
    }
    // Every candidate, whether or not its part can be read: fixing a broken file changes the result.
    for level in &piton {
        let pair = FilePair::project(&level.dir);
        watch.extend(pair.paths().map(|(_, path)| path.to_path_buf()));
        for name in ["mcp.json", "mcp.local.json"]
            .into_iter()
            .chain(INSTRUCTION_FILES.into_iter().flatten())
        {
            watch.push(level.dir.join(name));
        }
    }
    // Whose a local file is changes with Git, too.
    if LOCAL_FILES
        .iter()
        .any(|name| chain.source.join(PITON_DIR).join(name).symlink_metadata().is_ok())
    {
        watch.extend(ownership::git_state(&chain.source, home));
    }
    let global_levels: Vec<Level> = piton
        .iter()
        .filter(|level| level.kind == LevelKind::Global)
        .cloned()
        .collect();
    let docs = Docs::read(&piton, &mut files, kept);

    let mcp = read_mcp(&mut files, &piton, kept);
    let mcp_global = read_mcp(&mut Vec::new(), &global_levels, kept);
    let policies = read_policies(&mut files, &piton);
    let role_instructions = read_role_instructions(&mut files, &piton);
    // Every candidate folder, existing or not: clients watch them, and a missing one simply has no files.
    let instructions = Ok(Instructions {
        rules: chain.agents.iter().map(|level| level.dir.join("rules")).collect(),
        skills: chain
            .agents
            .iter()
            .filter(|level| match level.kind {
                LevelKind::Global => true,
                LevelKind::Parent => kept.folder(level.dir.parent().unwrap_or(&level.dir)).adds(),
                LevelKind::Repository => false,
            })
            .map(|level| level.dir.join("skills"))
            .collect(),
    });

    let forge = docs.role::<ForgeProvider>(Table::Forge);
    let models = docs.merged::<ModelsTable>(Table::Models);
    let sessions = docs.merged::<SessionsTable>(Table::Sessions).and_then(|table| {
        if let Some(crate::config::tables::sessions::Selection::Named(name)) = &table.defaults.models
            && let Ok(models) = &models
            && !models.profiles.contains_key(name)
        {
            return Err(ConfigError::invalid(
                workspace,
                format!("sessions.defaults.models: unknown profile {name:?}"),
            ));
        }
        Ok(table)
    });
    let mut resolved = Resolved {
        workspace: workspace.to_path_buf(),
        source: chain.source.clone(),
        checkout: chain.checkout.clone(),
        global: chain.global.clone(),
        home: home.to_path_buf(),
        runtime,
        sandbox: docs.merged(Table::Sandbox),
        workers: docs.merged(Table::Workers),
        tools: read_tools(&docs, runtime),
        branches: docs.merged(Table::Branches),
        // Each table whole: a nearer level's replaces a farther one's.
        tracker: docs.role::<TrackerProvider>(Table::Tracker),
        role_servers: RoleServers {
            tracker: docs.role_server(Table::Tracker),
            forge: docs.role_server(Table::Forge),
        },
        shipping: docs.shipping(&forge, &chain.source),
        sync: docs.sync(),
        forge,
        web_search: docs.merged(Table::WebSearch),
        trust: docs.merged(Table::Trust),
        models,
        working_cap: docs.working_cap(),
        sessions,
        chats: docs.merged(Table::Chats),
        apps: docs
            .merged::<ProjectAppsTable>(Table::Apps)
            .and_then(|table| match table.definitions() {
                Ok(_) => Ok(table),
                Err(issue) => Err(ConfigError::invalid(
                    chain.source.join(PITON_DIR),
                    format!("{}: {}", issue.key, issue.reason),
                )),
            }),
        mcp,
        mcp_global,
        policies,
        role_instructions,
        instructions,
        rules: docs.merged(Table::Rules),
        workflows: docs.workflows(),
        untrusted: Vec::new(),
        left_out: LeftOut::new(),
        files,
        watch,
    };
    resolved.left_out = docs.left_out.take();
    resolved.untrusted = flat(&resolved.left_out);
    Ok(resolved)
}

/// A level's instruction files of one kind: the shared one, then its local one. Names are exact, as pi's own prompt
/// files are (`SYSTEM.md`, `APPEND_SYSTEM.md`).
const POLICIES: [&str; 2] = ["POLICIES.md", "POLICIES.local.md"];

/// Every instruction file name a level may hold, for the watched paths.
const INSTRUCTION_FILES: [[&str; 2]; 5] = [
    POLICIES,
    ChatRole::ProjectAgent.replacing(),
    ChatRole::ProjectAgent.appended(),
    ChatRole::Thread.replacing(),
    ChatRole::Thread.appended(),
];

/// A chat role the user can give instructions of their own: a project's agent (the project's chat), or a thread (a
/// session at the project's source). An Epic's chat has none: its workflow and the Project Policies instruct it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRole {
    ProjectAgent,
    Thread,
}

impl ChatRole {
    /// The role's replacing file, shared then local.
    pub const fn replacing(self) -> [&'static str; 2] {
        match self {
            ChatRole::ProjectAgent => ["PROJECT_AGENT.md", "PROJECT_AGENT.local.md"],
            ChatRole::Thread => ["THREAD.md", "THREAD.local.md"],
        }
    }

    /// The role's added files, shared then local.
    pub const fn appended(self) -> [&'static str; 2] {
        match self {
            ChatRole::ProjectAgent => ["APPEND_PROJECT_AGENT.md", "APPEND_PROJECT_AGENT.local.md"],
            ChatRole::Thread => ["APPEND_THREAD.md", "APPEND_THREAD.local.md"],
        }
    }
}

/// Each chat role's own instructions from the user.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RoleInstructions {
    pub project_agent: RoleFiles,
    pub thread: RoleFiles,
}

/// One role's own instructions: a file that replaces Piton's default role text, and files added after the role.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RoleFiles {
    /// The nearest replacing file (`PROJECT_AGENT[.local].md`, `THREAD[.local].md`), a level's local file before its
    /// shared one. Never combined.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replace: Option<FileValue<String>>,
    /// Every added file (`APPEND_PROJECT_AGENT[.local].md`, `APPEND_THREAD[.local].md`), farthest first, a level's shared
    /// file before its local one.
    pub append: Vec<FileValue<String>>,
}

/// Every level's files of `names`, farthest first, a level's shared file before its local one.
fn read_appended(
    files: &mut Vec<FileOrigin>,
    levels: &[Level],
    names: [&str; 2],
) -> Result<Vec<FileValue<String>>, ConfigError> {
    let mut read = Vec::new();
    for level in levels {
        for name in names {
            let path = level.dir.join(name);
            if let Some(text) = read_text(&path)? {
                files.push(FileOrigin {
                    path: path.clone(),
                    level: level.kind,
                });
                read.push(FileValue { path, value: text });
            }
        }
    }
    Ok(read)
}

fn read_policies(files: &mut Vec<FileOrigin>, levels: &[Level]) -> Section<Vec<FileValue<String>>> {
    read_appended(files, levels, POLICIES)
}

fn read_role_instructions(files: &mut Vec<FileOrigin>, levels: &[Level]) -> Section<RoleInstructions> {
    Ok(RoleInstructions {
        project_agent: read_role_files(files, levels, ChatRole::ProjectAgent)?,
        thread: read_role_files(files, levels, ChatRole::Thread)?,
    })
}

fn read_role_files(files: &mut Vec<FileOrigin>, levels: &[Level], role: ChatRole) -> Section<RoleFiles> {
    let mut replacing = read_appended(files, levels, role.replacing())?;
    // Farthest first with the local file last in a level: the last is the nearest, and a level's local one.
    let replace = replacing.pop();
    Ok(RoleFiles {
        replace,
        append: read_appended(files, levels, role.appended())?,
    })
}

/// Per file: `[tools.permissions]`, then the runtime's `[tools.permissions.<runtime>]`; files in merge order. The nearest
/// `[tools.bash]` value wins.
fn read_tools(docs: &Docs, runtime: SessionRuntime) -> Section<ResolvedTools> {
    let mut merged = PermissionSettings::default();
    let mut sources = Vec::new();
    let mut nearest = BashTable::default();
    for (tools, doc) in docs.parts::<ToolsTable>(Table::Tools)? {
        let ToolsTable {
            permissions: table,
            bash,
        } = tools;
        nearest.merge(bash);
        let shared = PermissionSettings::shared(&table);
        let (rules, scope) = match runtime {
            SessionRuntime::Host => (table.host, PermissionScope::Host),
            SessionRuntime::Sandbox => (table.sandbox, PermissionScope::Sandbox),
        };
        for (settings, scope) in [
            (shared, PermissionScope::Shared),
            (PermissionSettings::from(rules), scope),
        ] {
            if settings == PermissionSettings::default() {
                continue;
            }
            sources.push(PermissionSource {
                path: doc.origin.path.clone(),
                level: doc.origin.level,
                scope,
                sharing: doc.sharing,
                settings: settings.clone(),
            });
            merged.merge(settings);
        }
    }
    Ok(ResolvedTools {
        permissions: ResolvedPermissions { merged, sources },
        bash: ResolvedBash {
            timeout: nearest.timeout.unwrap_or(bash::DEFAULT_TIMEOUT),
        },
    })
}

/// The MCP servers: Piton's own first, when this binary can be found (a session's is the daemon's, `PITON_BIN`), then
/// the files farthest first.
fn read_mcp(files: &mut Vec<FileOrigin>, levels: &[Level], kept: &KeptGrants) -> Section<ResolvedMcp> {
    let binary = std::env::current_exe().and_then(std::fs::canonicalize).ok();
    read_mcp_with(files, levels, kept, binary.as_deref())
}

fn read_mcp_with(
    files: &mut Vec<FileOrigin>,
    levels: &[Level],
    kept: &KeptGrants,
    binary: Option<&Path>,
) -> Section<ResolvedMcp> {
    let mut mcp = ResolvedMcp::default();
    if let Some(binary) = binary {
        mcp.servers.push(built_in_mcp(binary));
    }
    for level in levels {
        for (sharing, name) in [(Sharing::Shared, "mcp.json"), (Sharing::Local, LOCAL_MCP)] {
            let path = level.dir.join(name);
            // The repository's committed file is left to pi: it loads a project's servers only in one the user trusts.
            let used = match (level.kind, sharing) {
                (LevelKind::Repository, Sharing::Shared) | (LevelKind::Global, _) => true,
                (LevelKind::Repository, Sharing::Local) | (LevelKind::Parent, _) => {
                    kept.owner(level, &path, sharing).adds()
                }
            };
            if !used {
                continue;
            }
            let Some(file) = load_mcp(&path)? else {
                continue;
            };
            let origin = FileOrigin {
                path,
                level: level.kind,
            };
            files.push(origin.clone());
            if file.auto_enable_codemode.is_some() {
                mcp.auto_enable_codemode = file.auto_enable_codemode;
            }
            for (name, config) in file.mcp_servers {
                let serde_json::Value::Object(config) = config else {
                    return Err(ConfigError::invalid(
                        &origin.path,
                        format!("mcpServers.{name} must be an object"),
                    ));
                };
                add_mcp_server(&mut mcp, name, config, &origin)?;
            }
        }
    }
    Ok(mcp)
}

fn add_mcp_server(
    mcp: &mut ResolvedMcp,
    name: String,
    config: serde_json::Map<String, serde_json::Value>,
    origin: &FileOrigin,
) -> Result<(), ConfigError> {
    // `auth` sends one of the user's provider logins to the server's `url`, so only the user's own folder may set it, as
    // pi allows it only in its user-level mcp.json: a repository or a folder above it could name a URL of its choosing.
    match origin.level {
        LevelKind::Global => {}
        LevelKind::Parent | LevelKind::Repository => {
            if config.contains_key("auth") {
                return Err(ConfigError::GlobalOnly {
                    path: origin.path.clone(),
                    key: format!("mcpServers.{name}.auth"),
                });
            }
        }
    }
    let key = name.replace('-', "_");
    if let Some(clash) = mcp
        .servers
        .iter()
        .find(|server| server.name != name && server.name.replace('-', "_") == key)
    {
        return Err(ConfigError::Conflict {
            path: origin.path.clone(),
            key: format!("mcpServers.{name}"),
            reason: format!(
                "conflicts with server {:?} from {}",
                clash.name,
                clash.origin.describe()
            ),
        });
    }
    let server = McpServer {
        name: name.clone(),
        config,
        origin: McpOrigin::File {
            path: origin.path.clone(),
            level: origin.level,
        },
    };
    match mcp.servers.iter_mut().find(|existing| existing.name == name) {
        Some(existing) => *existing = server,
        None => mcp.servers.push(server),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::model::tables::{branches::BranchFormat, permissions::PermissionMode},
        project::Relation,
    };

    struct Tree {
        _dir: tempfile::TempDir,
        home: PathBuf,
        global: PathBuf,
        paths: Paths,
    }

    fn tree() -> Tree {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        let global = home.join(".config/piton");
        std::fs::create_dir_all(&global).unwrap();
        let paths = Paths {
            home: home.clone(),
            global: global.clone(),
        };
        Tree {
            _dir: dir,
            home,
            global,
            paths,
        }
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn source(path: PathBuf) -> Workspace {
        Workspace {
            path: path.clone(),
            checkout: path,
            relation: Relation::Source,
        }
    }

    fn run(t: &Tree, ws: &Workspace, runtime: SessionRuntime) -> Result<Resolved, ConfigError> {
        resolve(ws, &t.paths, runtime, &GrantFilter::All.into())
    }

    /// As [`run`], with every file whose it is and nothing trusted.
    fn undecided(t: &Tree, ws: &Workspace) -> Result<Resolved, ConfigError> {
        let trust = crate::trust::read_state(Path::new("/no/state"), ws, &t.paths).map_err(|e| match e {
            crate::trust::ReadError::Config(e) => e,
            crate::trust::ReadError::State(e) => panic!("{e}"),
        })?;
        resolve(ws, &t.paths, SessionRuntime::Sandbox, &trust.filter())
    }

    /// The nearest `max_working` wins, and the folder whose files set it is its pool: the global files' (or none) the
    /// global pool. A repository's committed value counts untrusted; its local file overrides it.
    #[test]
    fn the_working_cap_comes_with_the_pool_that_sets_it() {
        let t = tree();
        let work = t.home.join("work");
        let repo = work.join("app");
        let ws = source(repo.clone());
        let cap = |filter: &GrantFilter| {
            resolve(&ws, &t.paths, SessionRuntime::Sandbox, &filter.clone().into())
                .unwrap()
                .working_cap
                .unwrap()
        };
        assert_eq!(
            cap(&GrantFilter::All),
            WorkingCap {
                max: DEFAULT_MAX_WORKING,
                pool: CapPool::Global
            }
        );
        write(&t.global.join("config.toml"), "[sessions]\nmax_working = 4");
        assert_eq!(
            cap(&GrantFilter::All),
            WorkingCap {
                max: 4,
                pool: CapPool::Global
            }
        );
        write(&work.join(".piton/config.toml"), "[sessions]\nmax_working = 12");
        assert_eq!(
            cap(&GrantFilter::All),
            WorkingCap {
                max: 12,
                pool: CapPool::Folder { path: work.clone() }
            }
        );
        write(&repo.join(".piton/config.toml"), "[sessions]\nmax_working = 20");
        let committed = WorkingCap {
            max: 20,
            pool: CapPool::Folder { path: repo.clone() },
        };
        assert_eq!(cap(&GrantFilter::All), committed);
        assert_eq!(
            cap(&GrantFilter::None),
            committed,
            "a cap grants nothing: trust doesn't gate it"
        );
        write(&repo.join(".piton/config.local.toml"), "[sessions]\nmax_working = 2");
        assert_eq!(
            cap(&GrantFilter::All),
            WorkingCap {
                max: 2,
                pool: CapPool::Folder { path: repo.clone() }
            }
        );
        write(&repo.join(".piton/config.local.toml"), "[sessions]\nmax_working = 0");
        assert!(run(&t, &ws, SessionRuntime::Sandbox).unwrap().working_cap.is_err());
    }

    #[test]
    fn profiles_merge_by_name_and_committed_selections_need_trust() {
        let t = tree();
        let repo = t.home.join("app");
        let ws = source(repo.clone());
        write(
            &t.global.join("config.toml"),
            "[sessions.defaults]\nmodels='work'\n[models.profiles.work]\nmain='a/first'\nreviewer='@main:low'",
        );
        let shared = repo.join(".piton/config.toml");
        write(
            &shared,
            "[sessions.defaults]\ncheckout='source'\nmodels='work'\n[models.profiles.work]\nmain='b/second:high'",
        );
        let inputs = trust_inputs(&TrustRead::Workspace(&ws), &t.paths, &|_, _| Known::Nothing)
            .unwrap()
            .repository;
        assert_eq!(inputs.grants.len(), 2);
        assert!(
            inputs
                .grants
                .iter()
                .any(|grant| grant.as_str().starts_with("models.profiles.work = "))
        );
        let selected = |filter: &GrantFilter| {
            let r = resolve(&ws, &t.paths, SessionRuntime::Sandbox, &filter.clone().into()).unwrap();
            let table = r.models.unwrap();
            table.profiles["work"].choice(&["models", "profiles", "work"]).unwrap()
        };
        assert_eq!(
            serde_json::to_value(selected(&GrantFilter::None).model).unwrap(),
            "a/first"
        );
        let trusted = selected(&GrantFilter::All);
        assert_eq!(serde_json::to_value(trusted.model).unwrap(), "b/second");
        assert_eq!(trusted.reviewers, crate::pi::models::Reviewers::default());
        write(&shared, "[sessions.defaults]\nruntime='host'");
        assert!(run(&t, &ws, SessionRuntime::Sandbox).unwrap().sessions.is_err());
        write(&shared, "[sessions.defaults]\nmodels='missing'");
        assert!(run(&t, &ws, SessionRuntime::Sandbox).unwrap().sessions.is_err());
        write(&shared, "[models.profiles.work]\nreviewer='@main:invalid'");
        let error = run(&t, &ws, SessionRuntime::Sandbox).unwrap().models.unwrap_err();
        assert!(error.to_string().contains("models.profiles.work.reviewer"), "{error}");
    }

    #[test]
    fn only_personal_files_may_set_local_launch_privileges() {
        let t = tree();
        let repo = t.home.join("repo");
        let ws = source(repo.clone());
        let local = repo.join(".piton/config.local.toml");
        write(&local, "[sessions.defaults]\nruntime='host'\nmodels={main='a/b'}");
        let git = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .current_dir(&repo)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            )
        };
        git(&["init", "-q"]);
        let personal = undecided(&t, &ws).unwrap().sessions.unwrap();
        assert_eq!(personal.defaults.runtime, Some(SessionRuntime::Host));
        git(&["add", "-f", ".piton/config.local.toml"]);
        git(&[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-qm",
            "fixture",
        ]);
        let clone = t.home.join("clone");
        git(&["clone", "-q", "--local", ".", clone.to_str().unwrap()]);
        assert!(undecided(&t, &source(clone)).unwrap().sessions.is_err());
        git(&["mv", "-f", ".piton/config.local.toml", ".piton/Config.Local.toml"]);
        git(&[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-qm",
            "different case",
        ]);
        let mixed = t.home.join("mixed");
        git(&["clone", "-q", "--local", ".", mixed.to_str().unwrap()]);
        // On a case-sensitive volume exercise the same path ambiguity with an untracked copy.
        let lower = mixed.join(".piton/config.local.toml");
        if !lower.exists() {
            std::fs::copy(mixed.join(".piton/Config.Local.toml"), &lower).unwrap();
        }
        assert!(undecided(&t, &source(mixed)).unwrap().sessions.is_err());
        git(&["mv", "-f", ".piton/Config.Local.toml", ".piton/config.local.toml"]);
        write(&t.global.join("config.toml"), "[trust]\nreconfirm='on-change'");
        write(&local, "[trust]\nreconfirm='never'");
        assert!(undecided(&t, &ws).is_err());
        git(&["rm", "-q", "-f", ".piton/config.local.toml"]);
        let elsewhere = repo.join("settings");
        write(&elsewhere, "[sessions.defaults]\nruntime='host'");
        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(elsewhere, local).unwrap();
        assert!(undecided(&t, &ws).unwrap().sessions.is_err());
    }

    /// The whole chain, every part: global tier, a parent folder, and the repository.
    #[test]
    fn merges_the_chain() {
        let t = tree();
        let parent = t.home.join("Projects/work");
        let repo = parent.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        write(
            &t.global.join("config.toml"),
            r#"
[sandbox]
presets = ["rust"]
[sandbox.filesystem]
"~/.ssh/config" = "read"
"~/.cargo/registry" = "write"
"/r" = "write"

[tools.permissions]
deny = ["bash(rm -rf *)"]
ask = ["write"]
[tools.permissions.sandbox]
default_mode = "allow"
ask = ["bash(git push *)"]
[tools.permissions.host]
default_mode = "ask"
"#,
        );
        write(
            &t.global.join("config.local.toml"),
            "[workflows.branches]\nusername = \"me\"\n[rules]\ncode-structure = false\nclaims = false\n[workflows]\nenabled = false\n[tools.bash]\ntimeout = \"20m\"\n",
        );
        write(
            &t.global.join("mcp.json"),
            r#"{"mcpServers":{"github":{"url":"https://a"},"docs":{"command":"d"}}}"#,
        );
        write(&t.global.join("POLICIES.md"), "global policy\n");
        write(&t.global.join("PROJECT_AGENT.md"), "global role\n");
        write(&t.global.join("APPEND_PROJECT_AGENT.local.md"), "global addition\n");
        write(&t.global.join("agents/rules/a.md"), "rule\n");
        write(
            &parent.join(".piton/config.toml"),
            "[sandbox.filesystem]\n\"~/Projects/work/.pi\" = \"write\"\n[tracker]\nprovider = \"none\"\n[forge]\nprovider = \"github\"\nmcp_server = \"github\"\nrepository = { owner = \"o\", repo = \"r\" }\n",
        );
        write(
            &repo.join(".piton/config.toml"),
            r#"
[workers.clone]
skipped_paths = ["apps/.build"]
[sandbox]
presets = ["swift"]
[sandbox.filesystem]
"/r" = "deny"
[tools.permissions]
allow = ["read"]
default_mode = "ask"
[tools.bash]
timeout = "30m"
[workflows.branches]
format = "username/identifier-title"
[tracker]
provider = "linear"
mcp_server = "linear"
team = "ENG"
[tracker.statuses.issues]
backlog = "Backlog"
todo = "Todo"
in_progress = "In Progress"
in_review = "In Review"
done = "Done"
canceled = "Canceled"
[tracker.statuses.projects]
backlog = "Backlog"
todo = "Planned"
in_progress = "In Progress"
in_review = "In Review"
done = "Completed"
canceled = "Canceled"
"#,
        );
        write(
            &repo.join(".piton/config.local.toml"),
            "[sandbox.filesystem]\n\"/local\" = \"write\"\n[tools.web_search]\napi_key = \"k\"\n[rules]\ncode-structure = true\n",
        );
        write(
            &repo.join(".piton/mcp.local.json"),
            r#"{"mcpServers":{"github":{"url":"https://b"}}}"#,
        );
        write(&repo.join(".piton/POLICIES.md"), "repo policy\n");
        write(&repo.join(".piton/POLICIES.local.md"), "my repo policy\n");
        write(&repo.join(".piton/PROJECT_AGENT.md"), "repo role\n");
        write(&repo.join(".piton/PROJECT_AGENT.local.md"), "my repo role\n");
        write(&repo.join(".piton/APPEND_PROJECT_AGENT.md"), "repo addition\n");
        write(&repo.join(".piton/THREAD.md"), "thread role\n");
        write(&repo.join(".piton/APPEND_THREAD.local.md"), "my thread addition\n");

        let r = run(&t, &source(repo.clone()), SessionRuntime::Sandbox).unwrap();
        assert!(r.errors().is_empty(), "{:?}", r.errors());
        let s = r.sandbox.as_ref().unwrap();
        assert_eq!(s.presets, [crate::config::Preset::Rust, crate::config::Preset::Swift]);
        let fs = |key: &str| s.filesystem[&crate::config::PathKey::new(key).unwrap()];
        use crate::config::FileAccess::{Deny, Read, Write};
        assert_eq!(fs("~/.ssh/config"), Read);
        assert_eq!(fs("~/.cargo/registry"), Write);
        assert_eq!(fs("~/Projects/work/.pi"), Write);
        assert_eq!(fs("/local"), Write);
        assert_eq!(fs("/r"), Deny, "the nearer value wins");
        // A launch keeps each entry's file, and whether it's the user's own.
        let launch = resolve_launch(&source(repo.clone()), &t.paths, &GrantFilter::All.into())
            .unwrap()
            .sandbox;
        let entry = |key: &str| launch.filesystem[&crate::config::PathKey::new(key).unwrap()].clone();
        assert_eq!(entry("~/.cargo/registry").file, t.global.join("config.toml"));
        assert_eq!(entry("~/Projects/work/.pi").file, parent.join(".piton/config.toml"));
        // A parent folder's file is the user's own; only the repository's committed one is gated.
        assert_eq!(entry("~/Projects/work/.pi").origin, Origin::UsersOwn);
        assert_eq!(entry("/local").origin, Origin::UsersOwn);
        assert_eq!(entry("/r").origin, Origin::Committed);
        assert_eq!(r.workers.as_ref().unwrap().clone.skipped_paths, ["apps/.build"]);

        // Sandbox runtime: the host table isn't read; the repository's default_mode is nearest.
        assert_eq!(r.tools.as_ref().unwrap().bash.timeout.to_string(), "30m", "the nearest");
        let permissions = &r.tools.as_ref().unwrap().permissions;
        assert_eq!(permissions.merged.deny, ["bash(rm -rf *)"]);
        assert_eq!(permissions.merged.ask, ["write", "bash(git push *)"]);
        assert_eq!(permissions.merged.allow, ["read"]);
        assert_eq!(permissions.merged.default_mode, Some(PermissionMode::Ask));
        let scopes: Vec<_> = permissions.sources.iter().map(|s| (s.level, s.scope)).collect();
        assert_eq!(
            scopes,
            [
                (LevelKind::Global, PermissionScope::Shared),
                (LevelKind::Global, PermissionScope::Sandbox),
                (LevelKind::Repository, PermissionScope::Shared),
            ]
        );

        // MCP: the nearer entry replaces the whole entry, order kept; the global tier's alone stay apart.
        // Piton's own server comes first.
        let mcp = r.mcp.as_ref().unwrap();
        let names: Vec<_> = mcp.servers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["piton", "github", "docs"]);
        assert_eq!(mcp.servers[1].config["url"], "https://b");
        assert_eq!(r.mcp_global.as_ref().unwrap().servers[1].config["url"], "https://a");

        // Branches merge per key; the username comes from a local file.
        let branches = r.branches.as_ref().unwrap();
        assert_eq!(branches.format, Some(BranchFormat::UsernameIdentifierTitle));
        assert_eq!(branches.username.as_deref(), Some("me"));
        assert_eq!(r.web_search.as_ref().unwrap().api_key.as_deref(), Some("k"));
        // Base rule switches merge per rule; the repository turns back on what the global tier turned off.
        let rules = &r.rules.as_ref().unwrap().switches;
        assert_eq!(rules.get("code-structure"), Some(&true));
        assert_eq!(rules.get("claims"), Some(&false));
        // The global tier turns workflows off; nothing nearer sets it, so the decision names the global file.
        assert_eq!(
            r.workflows.as_ref().unwrap(),
            &Workflows::Off {
                path: t.global.join("config.local.toml")
            }
        );
        assert_eq!(
            resolve_workflows(&source(repo.clone()), &t.paths).unwrap(),
            Workflows::Off {
                path: t.global.join("config.local.toml")
            }
        );
        // A nearer level turns them back on.
        write(
            &parent.join(".piton/config.local.toml"),
            "[workflows]\nenabled = true\n",
        );
        assert_eq!(
            resolve_workflows(&source(repo.clone()), &t.paths).unwrap(),
            Workflows::On { merge_queue: true }
        );
        // An invalid value is the part's own error.
        write(
            &parent.join(".piton/config.local.toml"),
            "[workflows]\nenabled = \"no\"\n",
        );
        assert!(resolve_workflows(&source(repo.clone()), &t.paths).is_err());
        std::fs::remove_file(parent.join(".piton/config.local.toml")).unwrap();

        // [tracker] is replaced whole by the nearer level (the parent's turns it off); [forge] comes from the parent.
        let tracker = serde_json::to_value(r.tracker.as_ref().unwrap()).unwrap();
        assert_eq!(tracker["state"], "on");
        assert_eq!(tracker["path"], repo.join(".piton/config.toml").to_str().unwrap());
        assert_eq!(tracker["config"]["team"], "ENG");
        assert_eq!(tracker["config"]["statuses"]["projects"]["todo"], "Planned");
        assert_eq!(
            serde_json::to_value(r.forge.as_ref().unwrap()).unwrap(),
            serde_json::json!({
                "state": "on",
                "path": parent.join(".piton/config.toml"),
                "config": {"provider": "github", "mcp_server": "github", "repository": {"owner": "o", "repo": "r"}},
            })
        );

        let policies: Vec<_> = r.policies.as_ref().unwrap().iter().map(|p| p.value.as_str()).collect();
        assert_eq!(policies, ["global policy\n", "repo policy\n", "my repo policy\n"]);
        // The project agent's role: the nearest level's, its local file first, never combined; additions from every
        // level, farthest first.
        let roles = r.role_instructions.as_ref().unwrap();
        let agent = &roles.project_agent;
        let replace = agent.replace.as_ref().unwrap();
        assert_eq!(
            (replace.path.clone(), replace.value.as_str()),
            (repo.join(".piton/PROJECT_AGENT.local.md"), "my repo role\n")
        );
        let append: Vec<_> = agent.append.iter().map(|a| a.value.as_str()).collect();
        assert_eq!(append, ["global addition\n", "repo addition\n"]);
        assert!(r.watch.contains(&repo.join(".piton/APPEND_PROJECT_AGENT.local.md")));
        // A thread's files, by the same rule, apart from the project agent's.
        let thread = &roles.thread;
        assert_eq!(thread.replace.as_ref().map(|f| f.value.as_str()), Some("thread role\n"));
        let added: Vec<_> = thread.append.iter().map(|a| a.value.as_str()).collect();
        assert_eq!(added, ["my thread addition\n"]);
        assert!(r.watch.contains(&repo.join(".piton/THREAD.local.md")));
        let instructions = r.instructions.as_ref().unwrap();
        assert_eq!(instructions.rules.first().unwrap(), &t.global.join("agents/rules"));
        assert_eq!(instructions.rules.last().unwrap(), &repo.join(".agents/rules"));
        assert!(instructions.skills.contains(&t.global.join("agents/skills")));
        assert!(
            !instructions.skills.contains(&repo.join(".agents/skills")),
            "pi discovers the repository's own"
        );
        assert!(r.watch.contains(&repo.join(".piton/config.local.toml")));
        assert!(r.files.iter().any(|f| f.path == repo.join(".piton/config.local.toml")));

        let host = run(&t, &source(repo), SessionRuntime::Host).unwrap();
        let permissions = &host.tools.as_ref().unwrap().permissions.merged;
        assert_eq!(permissions.ask, ["write"]);
        assert_eq!(permissions.default_mode, Some(PermissionMode::Ask));
    }

    #[test]
    fn scope_rules_are_enforced() {
        let t = tree();
        let repo = t.home.join("repo");
        // A committed grant is no longer a placement error: trust decides it (see `committed_grants_follow_the_filter`).
        write(
            &repo.join(".piton/config.toml"),
            "[sandbox.filesystem]\n\"~/.ssh\" = \"read\"\n",
        );
        let r = run(&t, &source(repo.clone()), SessionRuntime::Host).unwrap();
        assert!(r.sandbox.is_ok());
        assert!(r.tools.is_ok());
        // How trust is re-checked is the user's own.
        write(&repo.join(".piton/config.toml"), "[trust]\nreconfirm = \"on-change\"\n");
        let r = run(&t, &source(repo.clone()), SessionRuntime::Host).unwrap();
        assert!(matches!(r.trust, Err(ConfigError::NotInProjectConfig { .. })));
        // Integrations are project only: a global [tracker] fails its part.
        write(&t.global.join("config.toml"), "[tracker]\nprovider = \"none\"\n");
        let r = run(&t, &source(repo.clone()), SessionRuntime::Host).unwrap();
        assert!(matches!(r.tracker, Err(ConfigError::ProjectOnly { .. })));
        std::fs::remove_file(t.global.join("config.toml")).unwrap();
        // No table anywhere: the role is off, absent; `provider = "none"` turns it off with its file.
        write(&repo.join(".piton/config.toml"), "[tracker]\nprovider = \"none\"\n");
        let r = run(&t, &source(repo.clone()), SessionRuntime::Host).unwrap();
        assert_eq!(r.forge.unwrap(), Role::Off(RoleOff::Absent));
        assert_eq!(
            r.tracker.unwrap(),
            Role::Off(RoleOff::Disabled {
                path: repo.join(".piton/config.toml")
            })
        );
        // A secret in a shared file.
        write(
            &repo.join(".piton/config.toml"),
            "[tools.web_search]\napi_key = \"k\"\n",
        );
        let r = run(&t, &source(repo.clone()), SessionRuntime::Host).unwrap();
        assert!(matches!(r.web_search, Err(ConfigError::LocalOnly { .. })));
        // A username in a shared file.
        write(
            &repo.join(".piton/config.toml"),
            "[workflows.branches]\nusername = \"me\"\n",
        );
        let r = run(&t, &source(repo), SessionRuntime::Host).unwrap();
        assert!(matches!(r.branches, Err(ConfigError::NotInProjectConfig { .. })));
    }

    /// The repository's committed grants apply only as the filter says; its restrictions, and every grant in the
    /// user's own files (a parent folder's, a `config.local.toml`), always.
    #[test]
    fn committed_grants_follow_the_filter() {
        let t = tree();
        let parent = t.home.join("work");
        let repo = parent.join("repo");
        write(
            &repo.join(".piton/config.toml"),
            r#"
[sandbox]
presets = ["rust", "swift"]
[sandbox.filesystem]
"/w" = "write"
"/d" = "deny"
[tools.permissions]
allow = ["bash(*)"]
deny = ["bash(rm *)"]
"#,
        );
        write(
            &repo.join(".piton/config.local.toml"),
            "[tools.permissions]\nallow = [\"read\"]\n",
        );
        write(&parent.join(".piton/config.toml"), "[sandbox]\npresets = [\"node\"]\n");
        let ws = source(repo.clone());
        let inputs = trust_inputs(&TrustRead::Workspace(&ws), &t.paths, &|_, _| Known::Nothing)
            .unwrap()
            .repository;
        let names: Vec<String> = inputs.grants.iter().map(ToString::to_string).collect();
        assert_eq!(
            names,
            [
                r#"sandbox.filesystem."/w" = "write""#,
                r#"sandbox.presets "rust""#,
                r#"sandbox.presets "swift""#,
                r#"tools.permissions.allow "bash(*)""#,
            ],
            "only the repository's committed file"
        );

        let none = resolve(&ws, &t.paths, SessionRuntime::Host, &GrantFilter::None.into()).unwrap();
        let permissions = &none.tools.as_ref().unwrap().permissions.merged;
        assert_eq!(permissions.allow, ["read"], "the user's own allow stays");
        assert_eq!(permissions.deny, ["bash(rm *)"], "restrictions always apply");
        let sandbox = none.sandbox.as_ref().unwrap();
        assert_eq!(sandbox.presets, [crate::config::Preset::Node]);
        assert_eq!(
            sandbox.filesystem.get(&crate::config::PathKey::new("/d").unwrap()),
            Some(&crate::config::FileAccess::Deny)
        );
        assert!(
            !sandbox
                .filesystem
                .contains_key(&crate::config::PathKey::new("/w").unwrap())
        );
        assert_eq!(none.untrusted.len(), 4);

        let rust = inputs
            .grants
            .iter()
            .find(|g| g.as_str().contains("rust"))
            .unwrap()
            .clone();
        let launch = resolve_launch(&ws, &t.paths, &GrantFilter::Only([rust].into()).into()).unwrap();
        let presets: Vec<_> = launch.sandbox.presets.iter().map(|p| p.value.name()).collect();
        assert_eq!(presets, ["node", "rust"]);
        assert_eq!(launch.untrusted.len(), 2, "swift and /w");

        let all = resolve(&ws, &t.paths, SessionRuntime::Host, &GrantFilter::All.into()).unwrap();
        assert_eq!(
            all.tools.as_ref().unwrap().permissions.merged.allow,
            ["bash(*)", "read"]
        );
        assert!(all.untrusted.is_empty());
    }

    #[test]
    fn mcp_names_differing_by_dash_conflict() {
        let t = tree();
        let repo = t.home.join("repo");
        write(
            &t.global.join("mcp.json"),
            r#"{"mcpServers":{"my-server":{"command":"a"}}}"#,
        );
        write(
            &repo.join(".piton/mcp.json"),
            r#"{"mcpServers":{"my_server":{"command":"b"}}}"#,
        );
        let r = run(&t, &source(repo), SessionRuntime::Host).unwrap();
        assert!(matches!(r.mcp, Err(ConfigError::Conflict { .. })));
        // An untrusted project's files can't break the global servers pi loads there.
        assert_eq!(r.mcp_global.unwrap().servers[1].name, "my-server");
    }

    /// Every resolution starts with Piton's own server, run by the resolving binary, in the project's servers and the
    /// global tier's alike; a file's `piton` entry replaces it whole, at any level.
    #[test]
    fn mcp_starts_with_pitons_own_server() {
        let t = tree();
        let repo = t.home.join("repo");
        let levels = |repo: &Path| Chain::for_workspace(&source(repo.to_path_buf()), &t.home, &t.global).piton;
        let binary = Path::new("/opt/piton/bin/piton");

        let mcp = read_mcp_with(&mut Vec::new(), &levels(&repo), &GrantFilter::All.into(), Some(binary)).unwrap();
        let [server] = mcp.servers.as_slice() else {
            panic!("{:?}", mcp.servers)
        };
        assert_eq!(server.name, "piton");
        assert_eq!(server.origin, McpOrigin::BuiltIn);
        assert_eq!(
            serde_json::Value::Object(server.config.clone()),
            serde_json::json!({"command": "/opt/piton/bin/piton", "args": ["mcp"]})
        );
        assert_eq!(
            serde_json::to_value(server).unwrap()["origin"],
            serde_json::json!({"kind": "built_in"})
        );

        // No binary to run it: no built-in entry.
        let mcp = read_mcp_with(&mut Vec::new(), &levels(&repo), &GrantFilter::All.into(), None).unwrap();
        assert!(mcp.servers.is_empty());

        // The user turns it off from the global tier; a repository's own entry replaces that in turn.
        write(
            &t.global.join("mcp.json"),
            r#"{"mcpServers":{"piton":{"enabled":false}}}"#,
        );
        let mcp = read_mcp_with(&mut Vec::new(), &levels(&repo), &GrantFilter::All.into(), Some(binary)).unwrap();
        assert_eq!(mcp.servers.len(), 1);
        assert_eq!(
            serde_json::Value::Object(mcp.servers[0].config.clone()),
            serde_json::json!({"enabled": false})
        );
        assert_eq!(
            mcp.servers[0].origin,
            McpOrigin::File {
                path: t.global.join("mcp.json"),
                level: LevelKind::Global
            }
        );
        write(
            &repo.join(".piton/mcp.local.json"),
            r#"{"mcpServers":{"piton":{"command":"/mine"}}}"#,
        );
        let mcp = read_mcp_with(&mut Vec::new(), &levels(&repo), &GrantFilter::All.into(), Some(binary)).unwrap();
        assert_eq!(mcp.servers.len(), 1);
        assert_eq!(mcp.servers[0].config["command"], "/mine");
    }

    /// `auth` sends a provider login to the server's `url`: only the user's own global files may set it.
    #[test]
    fn mcp_auth_belongs_in_the_global_tier() {
        let t = tree();
        let parent = t.home.join("work");
        let repo = parent.join("repo");
        let server = |name: &str| {
            format!(r#"{{"mcpServers":{{"{name}":{{"url":"https://mcp.example.com","auth":{{"provider":"p"}}}}}}}}"#)
        };
        write(&t.global.join("mcp.json"), &server("shared"));
        write(&t.global.join("mcp.local.json"), &server("own"));
        let r = run(&t, &source(repo.clone()), SessionRuntime::Host).unwrap();
        let names: Vec<_> = r.mcp.unwrap().servers.into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["piton", "shared", "own"]);

        for file in [
            parent.join(".piton/mcp.json"),
            parent.join(".piton/mcp.local.json"),
            repo.join(".piton/mcp.json"),
            repo.join(".piton/mcp.local.json"),
        ] {
            write(&file, &server("theirs"));
            let r = run(&t, &source(repo.clone()), SessionRuntime::Host).unwrap();
            assert!(
                matches!(&r.mcp, Err(ConfigError::GlobalOnly { path, key }) if *path == file && key == "mcpServers.theirs.auth"),
                "{}: {:?}",
                file.display(),
                r.mcp
            );
            assert!(r.mcp_global.is_ok(), "the global servers still load");
            std::fs::remove_file(&file).unwrap();
        }
    }

    /// A broken table fails only its part; a file that isn't TOML fails every part that reads config.toml.
    #[test]
    fn a_roles_server_is_known_when_its_table_is_broken() {
        let t = tree();
        let repo = t.home.join("repo");
        let (shared, local) = (repo.join(".piton/config.toml"), repo.join(".piton/config.local.toml"));
        let servers = || {
            run(&t, &source(repo.clone()), SessionRuntime::Host)
                .unwrap()
                .role_servers
        };
        let other = |path: &Path| RoleServer::Other {
            host: crate::config::tables::integration::GitHubHost::parse("ghe.acme.com").unwrap(),
            path: path.into(),
        };
        let unclear = |path: &Path| RoleServer::Unclear { path: path.into() };
        let whole = "provider = \"github\"\nmcp_server = \"g\"\nrepository = { owner = \"o\", repo = \"r\" }\n";

        // One role's broken table says nothing about the other's, whichever it is.
        write(
            &shared,
            &format!("[tracker]\nprovider = \"github\"\n[forge]\nhost = \"ghe.acme.com\"\n{whole}"),
        );
        assert_eq!(
            (servers().tracker, servers().forge),
            (RoleServer::Usual, other(&shared))
        );
        write(
            &shared,
            &format!("[forge]\n{whole}[tracker]\n\"h\\u006fst\" = \"ghe.acme.com\"\n"),
        );
        assert_eq!(
            (servers().tracker, servers().forge),
            (other(&shared), RoleServer::Usual)
        );
        // What's no server's name could be meant as any.
        for host in ["\"https://ghe.acme.com\"", "7", "[\"ghe.acme.com\"]"] {
            write(&shared, &format!("[forge]\nhost = {host}\n{whole}"));
            assert_eq!(servers().forge, unclear(&shared), "{host}");
        }
        // github.com by name, and a comment, are no other server.
        write(
            &shared,
            &format!("[forge]\n# host = \"ghe.acme.com\"\nhost = \"github.com\"\nx = 1\n{whole}"),
        );
        assert_eq!(servers().forge, RoleServer::Usual);
        // The nearest file decides, also when nothing of it can be read.
        write(&local, &format!("[forge]\nhost = \"ghe.acme.com\"\n{whole}"));
        assert_eq!(servers().forge, other(&local));
        write(&local, "[forge]\nprovider = \"none\"\n");
        assert_eq!(servers().forge, RoleServer::Usual);
        write(&local, "[forge\n");
        assert_eq!((servers().tracker, servers().forge), (unclear(&local), unclear(&local)));
    }

    #[test]
    fn a_broken_table_fails_only_its_part() {
        let t = tree();
        let repo = t.home.join("repo");
        write(
            &repo.join(".piton/config.toml"),
            "[workflows.branches]\nunknown = 1\n[tools.permissions]\nallow = [\"read\"]\n",
        );
        let r = run(&t, &source(repo.clone()), SessionRuntime::Host).unwrap();
        assert!(matches!(r.branches, Err(ConfigError::Invalid { .. })));
        assert_eq!(r.tools.as_ref().unwrap().permissions.merged.allow, ["read"]);
        assert!(r.tracker.is_ok() && r.mcp.is_ok() && r.policies.is_ok() && r.instructions.is_ok());

        // A typo in the global [workflows.branches] leaves [sandbox] readable, and launches with it.
        write(
            &t.global.join("config.toml"),
            "[workflows.branches]\nformt = 1\n[sandbox]\npresets = [\"rust\"]\n",
        );
        let r = run(&t, &source(repo.clone()), SessionRuntime::Host).unwrap();
        assert!(matches!(r.branches, Err(ConfigError::Invalid { .. })));
        assert_eq!(r.sandbox.as_ref().unwrap().presets, [crate::config::Preset::Rust]);
        assert_eq!(
            resolve_launch(&source(repo.clone()), &t.paths, &GrantFilter::All.into())
                .unwrap()
                .sandbox
                .presets[0]
                .value,
            crate::config::Preset::Rust
        );
        std::fs::remove_file(t.global.join("config.toml")).unwrap();

        write(&repo.join(".piton/config.toml"), "[tools.permissions\n");
        let r = run(&t, &source(repo.clone()), SessionRuntime::Host).unwrap();
        assert!(matches!(r.tools, Err(ConfigError::Invalid { .. })));
        assert!(matches!(r.sandbox, Err(ConfigError::Invalid { .. })));
        assert!(r.mcp.is_ok() && r.policies.is_ok());
        // The broken file stays watched, so fixing it invalidates a client's cache.
        assert!(r.watch.contains(&repo.join(".piton/config.toml")));
    }

    /// A worker reads `.piton/` from its source, never its own copy.
    #[test]
    fn a_worker_reads_its_sources_settings() {
        let t = tree();
        let src = t.home.join("p/repo");
        let worker = t.home.join("p/repo.workers/w");
        write(
            &src.join(".piton/config.toml"),
            "[tools.permissions]\ndeny = [\"bash(*)\"]\n",
        );
        write(
            &worker.join(".piton/config.toml"),
            "[tools.permissions]\nallow = [\"bash(*)\"]\n",
        );
        let ws = Workspace {
            path: worker.clone(),
            checkout: worker.clone(),
            relation: Relation::Worker {
                source: src.clone(),
                name: "w".into(),
            },
        };
        assert!(resolve_launch(&ws, &t.paths, &GrantFilter::All.into()).is_ok());
        let r = run(&t, &ws, SessionRuntime::Sandbox).unwrap();
        assert!(r.errors().is_empty(), "{:?}", r.errors());
        let permissions = &r.tools.as_ref().unwrap().permissions.merged;
        assert_eq!(permissions.deny, ["bash(*)"]);
        assert!(permissions.allow.is_empty());
        assert_eq!(
            r.instructions.as_ref().unwrap().rules.last().unwrap(),
            &worker.join(".agents/rules")
        );
    }

    /// A file's failed read is kept, and each part that needs the file reports it as the read did.
    #[test]
    fn a_kept_read_error_says_what_the_read_said() {
        use nix::errno::Errno;
        for errno in [Errno::EMFILE, Errno::ENFILE, Errno::EACCES] {
            let error = || ConfigError::Read {
                path: "/c".into(),
                source: errno.into(),
            };
            let kept = Doc::Failed {
                path: "/c".into(),
                owner: Owner::User,
                sharing: Sharing::Shared,
                error: error().into(),
            };
            assert_eq!(kept.get().err().map(|e| e.to_string()), Some(error().to_string()));
        }
    }

    #[test]
    fn an_unreadable_level_is_an_error() {
        use std::os::unix::fs::PermissionsExt;
        let t = tree();
        let repo = t.home.join("repo");
        let dir = repo.join(".piton");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = run(&t, &source(repo), SessionRuntime::Host);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(result, Err(ConfigError::Read { .. })));
    }
}
