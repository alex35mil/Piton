//! One file into its parts: a project's `config[.local].toml` table by table, the global tier's host and client files
//! whole, `mcp[.local].json`, and the instruction files (`POLICIES.md`, the project agent's) as text.
//!
//! A syntax error or an unknown top-level key fails the whole file; a table that doesn't match its schema, or that
//! a file at this level (or of this sharing) may not set, fails only that table.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use toml::{
    Spanned,
    de::{DeTable, DeValue},
};

use crate::config::{
    ConfigError,
    model::{
        client::ClientFile,
        grants::Owner,
        host::HostFile,
        key::{Issue, Key, KeyPart, Location},
        level::LevelKind,
        paths::{Scope, Sharing},
        tables::{
            BranchesTable, ChatsTable, Files, ForgeTable, Levels, ModelsTable, ProjectAppsTable, ReadError, Rule,
            RulesTable, SandboxTable, SessionsTable, ShippingTable, SyncTable, Table, TableValue, ToolsTable,
            TrackerTable, TrustTable, WebSearchTable, WorkersTable, WorkflowsTable, integration::GitHubHost,
        },
    },
};

/// Where a file came from, for messages and for `piton config check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileOrigin {
    pub path: PathBuf,
    pub level: LevelKind,
}

/// `mcp[.local].json`: MCP servers stay JSON, the format other harnesses read. Server entries are passed to pi
/// unchanged; pi validates them. File order is kept (serde_json's `preserve_order`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpFile {
    #[serde(rename = "mcpServers", default)]
    pub mcp_servers: serde_json::Map<String, serde_json::Value>,
    #[serde(rename = "autoEnableCodemode", default, skip_serializing_if = "Option::is_none")]
    pub auto_enable_codemode: Option<bool>,
}

/// A part's value in a parsed file, without the parts inside it.
type PartValue<'a> = Spanned<DeValue<'a>>;

/// Where a role is, as its nearest table says, also when that table can't be used: what tells a client that works only with the
/// usual servers whether it may touch the role. Serialized with `state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RoleServer {
    /// github.com or Linear, or no table names one.
    Usual,
    Other {
        host: GitHubHost,
        path: PathBuf,
    },
    /// The file can't be read far enough to tell.
    Unclear {
        path: PathBuf,
    },
}

/// One `config[.local].toml`, syntax-checked, its top-level keys known, ready to read table by table. Keeps the text:
/// each table is read from the parsed document, so an error names its key and line.
#[derive(Debug, Clone)]
pub struct ConfigDoc {
    pub origin: FileOrigin,
    pub sharing: Sharing,
    /// Whose it is: decides which keys it may set, and which of its grants apply.
    pub owner: Owner,
    text: String,
    /// Whether errors give the line: a file's do; a value checked on its own was written by Piton (`validate`).
    lines: bool,
}

impl ConfigDoc {
    /// Parses `text` as the file at `path`: TOML, and only top-level keys a part owns.
    pub fn parse(text: &str, path: &Path, level: LevelKind, sharing: Sharing) -> Result<Self, ConfigError> {
        let doc = Self {
            origin: FileOrigin {
                path: path.to_path_buf(),
                level,
            },
            sharing,
            owner: Owner::by_place(level, sharing),
            text: text.to_string(),
            lines: true,
        };
        let table = doc.document()?;
        // A key inside a table is that table's to know (`part`).
        let known = |key: &str| Table::ALL.iter().any(|table| table.path().first() == Some(&key));
        if let Some(key) = table.get_ref().keys().find(|key| !known(key.get_ref())) {
            return Err(doc.error(key.span(), format!("unknown key `{}`", key.get_ref())));
        }
        Ok(doc)
    }

    /// The file as `owner`'s. An unverified one that sets what only the user's own files may (host, models, trust) is
    /// refused whole.
    pub fn owned_by(mut self, owner: Owner) -> Result<Self, ConfigError> {
        self.owner = owner;
        match self.owner {
            Owner::Unverified if self.sets_the_users_own() => Err(ConfigError::invalid(
                &self.origin.path,
                "host, models and trust require a verified untracked, non-linked local configuration",
            )),
            Owner::User | Owner::Unverified | Owner::Folder(_) | Owner::Repository(_) => Ok(self),
        }
    }

    fn sets_the_users_own(&self) -> bool {
        self.part::<SessionsTable>(Table::Sessions)
            .ok()
            .flatten()
            .is_some_and(|table| {
                table.defaults.runtime == Some(crate::launch::SessionRuntime::Host) || table.defaults.models.is_some()
            })
            || self.part::<ModelsTable>(Table::Models).ok().flatten().is_some()
            || self.part::<TrustTable>(Table::Trust).ok().flatten().is_some()
    }

    /// One table's value on its own (`piton config validate`): read and checked as in a file, without the file's
    /// placement rules, its errors naming keys but no lines. `value` is the table's JSON, keys as the file has them.
    pub fn table_value(table: Table, value: &serde_json::Value) -> Result<Self, ConfigError> {
        let path = PathBuf::from(format!("[{}]", table.name()));
        let value: toml::Value = toml::Value::try_from(value)
            .map_err(|e| ConfigError::invalid(&path, format!("can't be a TOML table: {e}")))?;
        let document = table.path().into_iter().rev().fold(value, |inner, name| {
            toml::Value::Table(toml::Table::from_iter([(name.to_string(), inner)]))
        });
        let text = toml::to_string(&document).map_err(|e| ConfigError::invalid(&path, e.to_string()))?;
        // A repository's `config.local.toml` may hold every key (project only, local only, the user's own), so read as
        // one, no placement rule refuses the value.
        let mut doc = Self::parse(&text, &path, LevelKind::Repository, Sharing::Local)?;
        doc.lines = false;
        Ok(doc)
    }

    fn document(&self) -> Result<Spanned<DeTable<'_>>, ConfigError> {
        DeTable::parse(&self.text).map_err(|e| {
            let mut e = e;
            e.set_input(Some(&self.text));
            ConfigError::invalid(&self.origin.path, e.to_string().trim_end())
        })
    }

    /// An error at byte `span` of the file: its key, and its line.
    fn error(&self, span: std::ops::Range<usize>, reason: impl Into<String>) -> ConfigError {
        let at = self.document().ok().map(|document| {
            let mut key = Vec::new();
            locate(document.get_ref(), span.start, &mut key);
            Location {
                key: Key::new(key),
                line: self.lines.then(|| line_of(&self.text, span.start)),
            }
        });
        ConfigError::Invalid {
            path: self.origin.path.clone(),
            at,
            reason: reason.into(),
        }
    }

    /// A check's issue: its key, and the line that sets it.
    fn issue(&self, issue: Issue) -> ConfigError {
        let line = match self.lines {
            true => self
                .document()
                .ok()
                .and_then(|document| span_of(document.get_ref(), issue.key.parts()))
                .map(|span| line_of(&self.text, span.start)),
            false => None,
        };
        ConfigError::Invalid {
            path: self.origin.path.clone(),
            at: Some(Location { key: issue.key, line }),
            reason: issue.reason,
        }
    }

    /// `table`'s value in `document`, without the parts inside it; `None` when the file sets nothing of its own there.
    fn find<'a>(&self, document: &DeTable<'a>, table: Table) -> Result<Option<PartValue<'a>>, ConfigError> {
        let path = table.path();
        let Some((first, below)) = path.split_first() else {
            return Ok(None);
        };
        let Some(mut value) = document.get(*first) else {
            return Ok(None);
        };
        for name in below {
            let DeValue::Table(inner) = value.get_ref() else {
                return Err(self.error(value.span(), "must be a table"));
            };
            match inner.get(*name) {
                Some(found) => value = found,
                None => return Ok(None),
            }
        }
        let mut value = value.clone();
        if let DeValue::Table(own) = value.get_mut() {
            let mut others = false;
            for name in table.inside().filter_map(|part| part.path().get(path.len()).copied()) {
                others |= own.remove(name).is_some();
            }
            if others && own.is_empty() {
                return Ok(None);
            }
        }
        Ok(Some(value))
    }

    /// One table of the file, strictly, with each key's rule checked against the file's level and sharing; `None` when
    /// the file doesn't set it.
    pub fn part<T: TableValue>(&self, table: Table) -> Result<Option<T>, ConfigError> {
        let document = self.document()?;
        let Some(value) = self.find(document.get_ref(), table)? else {
            return Ok(None);
        };
        if let Some(rule) = table.rule() {
            self.check_rule(table.name(), rule)?;
        }
        let value: T = T::read(value).map_err(|ReadError { message, span }| match span {
            Some(span) => self.error(span, message),
            None => ConfigError::Invalid {
                path: self.origin.path.clone(),
                at: Some(Location {
                    key: Key::of(&table.path()),
                    line: None,
                }),
                reason: message,
            },
        })?;
        value.check().map_err(|issue| self.issue(issue))?;
        for (key, rule) in value.ruled_keys() {
            self.check_rule(key, rule)?;
        }
        Ok(Some(value))
    }

    /// Whether the file has `table`, whatever is in it: for a table that isn't read when the file isn't the user's own.
    pub fn has(&self, table: Table) -> bool {
        self.document()
            .is_ok_and(|document| !matches!(self.find(document.get_ref(), table), Ok(None)))
    }

    /// The server `table`, an integration role's, names as its `host`: read on its own, so it's known also when the rest of the
    /// table is broken. `None` when the file doesn't have the table.
    pub fn role_server(&self, table: Table) -> Option<RoleServer> {
        let path = self.origin.path.clone();
        let host = |value: &DeValue<'_>| {
            let unclear = RoleServer::Unclear { path: path.clone() };
            let DeValue::Table(role) = value else { return unclear };
            let Some(host) = role.get("host") else {
                return RoleServer::Usual;
            };
            match host.get_ref().as_str().map(GitHubHost::parse) {
                Some(Ok(host)) if host.is_github_com() => RoleServer::Usual,
                Some(Ok(host)) => RoleServer::Other {
                    host,
                    path: path.clone(),
                },
                Some(Err(_)) | None => unclear,
            }
        };
        let document = match self.document() {
            Ok(document) => document,
            Err(_) => return Some(RoleServer::Unclear { path }),
        };
        match self.find(document.get_ref(), table) {
            Ok(value) => value.map(|value| host(value.get_ref())),
            Err(_) => Some(RoleServer::Unclear { path }),
        }
    }

    /// Refuses `key` when this file may not hold it.
    fn check_rule(&self, key: &str, rule: Rule) -> Result<(), ConfigError> {
        use LevelKind::{Global, Parent, Repository};
        let path = self.origin.path.clone();
        match (rule.levels, self.origin.level) {
            (Levels::Project, Global) => {
                return Err(ConfigError::ProjectOnly {
                    path,
                    key: key.to_string(),
                });
            }
            (Levels::Any, Global | Parent | Repository) | (Levels::Project, Parent | Repository) => {}
        }
        match (rule.files, self.sharing, &self.owner) {
            (Files::Local, Sharing::Shared, _) => Err(ConfigError::LocalOnly {
                path,
                key: key.to_string(),
            }),
            (Files::UsersOwn | Files::KnownUsersOwn, Sharing::Shared, Owner::Repository(_)) => {
                Err(ConfigError::NotInProjectConfig {
                    path,
                    key: key.to_string(),
                })
            }
            (Files::UsersOwn | Files::KnownUsersOwn, Sharing::Local, Owner::Repository(_)) => {
                Err(ConfigError::NotTheUsersOwn {
                    path,
                    key: key.to_string(),
                })
            }
            (Files::KnownUsersOwn, _, Owner::Unverified | Owner::Folder(_)) => Err(ConfigError::invalid(
                path,
                format!(
                    "`{key}` can't be set there, since Piton can't tell that the file is yours: it's a link, in no Git project, or \
                     in a folder that's in a repository. Set it in your global config.toml"
                ),
            )),
            (Files::KnownUsersOwn, _, Owner::User) => Ok(()),
            (Files::Either, Sharing::Shared | Sharing::Local, _)
            | (Files::Local, Sharing::Local, _)
            | (Files::UsersOwn, Sharing::Shared | Sharing::Local, Owner::User | Owner::Unverified | Owner::Folder(_)) => {
                Ok(())
            }
        }
    }

    /// Every table of the file, checked: a file every reader accepts.
    pub fn validate(&self) -> Result<(), ConfigError> {
        fn drop_value<T>(_: Option<T>) {}
        for table in Table::ALL {
            match table {
                Table::Sandbox => self.part::<SandboxTable>(table).map(drop_value)?,
                Table::Workers => self.part::<WorkersTable>(table).map(drop_value)?,
                Table::Tools => self.part::<ToolsTable>(table).map(drop_value)?,
                Table::Branches => self.part::<BranchesTable>(table).map(drop_value)?,
                Table::Tracker => self.part::<TrackerTable>(table).map(drop_value)?,
                Table::Forge => self.part::<ForgeTable>(table).map(drop_value)?,
                Table::WebSearch => self.part::<WebSearchTable>(table).map(drop_value)?,
                Table::Trust => self.part::<TrustTable>(table).map(drop_value)?,
                Table::Rules => self.part::<RulesTable>(table).map(drop_value)?,
                Table::Workflows => self.part::<WorkflowsTable>(table).map(drop_value)?,
                Table::Models => self.part::<ModelsTable>(table).map(drop_value)?,
                Table::Sessions => self.part::<SessionsTable>(table).map(drop_value)?,
                Table::Chats => self.part::<ChatsTable>(table).map(drop_value)?,
                Table::Apps => self.part::<ProjectAppsTable>(table).map(drop_value)?,
                Table::Shipping => self.part::<ShippingTable>(table).map(drop_value)?,
                Table::Sync => self.part::<SyncTable>(table).map(drop_value)?,
            }
        }
        Ok(())
    }
}

/// `value` (JSON, keys as the file has them) read and checked as `table` of a `config.toml`, without the file's
/// placement rules; returned as the file would hold it. What setup checks before changing anything at a provider.
pub fn validate_table(table: &str, value: &serde_json::Value) -> Result<serde_json::Value, ConfigError> {
    let Some(table) = Table::of(table) else {
        return Err(ConfigError::invalid(
            format!("[{table}]"),
            format!(
                "not a table of config.toml; expected one of {}",
                Table::ALL.map(Table::name).join(", ")
            ),
        ));
    };
    let doc = ConfigDoc::table_value(table, value)?;
    fn back<T: TableValue + Serialize>(doc: &ConfigDoc, table: Table) -> Result<serde_json::Value, ConfigError> {
        let value = doc.part::<T>(table)?;
        serde_json::to_value(value).map_err(|e| ConfigError::invalid(&doc.origin.path, e.to_string()))
    }
    match table {
        Table::Sandbox => back::<SandboxTable>(&doc, table),
        Table::Workers => back::<WorkersTable>(&doc, table),
        Table::Tools => back::<ToolsTable>(&doc, table),
        Table::Branches => back::<BranchesTable>(&doc, table),
        Table::Tracker => back::<TrackerTable>(&doc, table),
        Table::Forge => back::<ForgeTable>(&doc, table),
        Table::WebSearch => back::<WebSearchTable>(&doc, table),
        Table::Trust => back::<TrustTable>(&doc, table),
        Table::Rules => back::<RulesTable>(&doc, table),
        Table::Workflows => back::<WorkflowsTable>(&doc, table),
        Table::Models => back::<ModelsTable>(&doc, table),
        Table::Sessions => back::<SessionsTable>(&doc, table),
        Table::Chats => back::<ChatsTable>(&doc, table),
        Table::Apps => back::<ProjectAppsTable>(&doc, table),
        Table::Shipping => back::<ShippingTable>(&doc, table),
        Table::Sync => back::<SyncTable>(&doc, table),
    }
}

/// The key at byte `offset`: the deepest key whose key or value holds it.
fn locate(table: &DeTable<'_>, offset: usize, key: &mut Vec<KeyPart>) {
    for (name, value) in table.iter() {
        let holds = |span: std::ops::Range<usize>| span.contains(&offset);
        if holds(name.span()) {
            key.push(KeyPart::Name(name.get_ref().to_string()));
            return;
        }
        if holds(value.span()) || contains_offset(value, offset) {
            key.push(KeyPart::Name(name.get_ref().to_string()));
            locate_value(value, offset, key);
            return;
        }
    }
}

fn locate_value(value: &Spanned<DeValue<'_>>, offset: usize, key: &mut Vec<KeyPart>) {
    match value.get_ref() {
        DeValue::Table(table) => locate(table, offset, key),
        DeValue::Array(items) => {
            if let Some((i, item)) = items
                .iter()
                .enumerate()
                .find(|(_, item)| item.span().contains(&offset) || contains_offset(item, offset))
            {
                key.push(KeyPart::Index(i));
                locate_value(item, offset, key);
            }
        }
        DeValue::String(_) | DeValue::Integer(_) | DeValue::Float(_) | DeValue::Boolean(_) | DeValue::Datetime(_) => {}
    }
}

/// Whether any key or value inside `value` holds `offset`: a `[table]` header's span covers only the header, not the
/// keys under it.
fn contains_offset(value: &Spanned<DeValue<'_>>, offset: usize) -> bool {
    match value.get_ref() {
        DeValue::Table(table) => table.iter().any(|(name, inner)| {
            name.span().contains(&offset) || inner.span().contains(&offset) || contains_offset(inner, offset)
        }),
        DeValue::Array(items) => items
            .iter()
            .any(|item| item.span().contains(&offset) || contains_offset(item, offset)),
        DeValue::String(_) | DeValue::Integer(_) | DeValue::Float(_) | DeValue::Boolean(_) | DeValue::Datetime(_) => {
            false
        }
    }
}

/// Where `key` is set: its key's span, or the nearest enclosing one when part of it isn't in the file.
fn span_of(table: &DeTable<'_>, key: &[KeyPart]) -> Option<std::ops::Range<usize>> {
    let (KeyPart::Name(first), rest) = key.split_first()? else {
        return None;
    };
    let (name, value) = table.get_key_value(first.as_str())?;
    Some(value_span(value, rest).unwrap_or(name.span()))
}

fn value_span(value: &Spanned<DeValue<'_>>, key: &[KeyPart]) -> Option<std::ops::Range<usize>> {
    let (part, rest) = key.split_first()?;
    match (part, value.get_ref()) {
        (KeyPart::Name(_), DeValue::Table(table)) => span_of(table, key),
        (KeyPart::Index(i), DeValue::Array(items)) => {
            let item = items.get(*i)?;
            Some(value_span(item, rest).unwrap_or(item.span()))
        }
        (KeyPart::Name(_) | KeyPart::Index(_), _) => None,
    }
}

/// The 1-based line of byte `offset`.
fn line_of(text: &str, offset: usize) -> usize {
    text.as_bytes()[..offset.min(text.len())]
        .iter()
        .filter(|b| **b == b'\n')
        .count()
        + 1
}

/// A global tier file of its own scope (host or client), parsed whole: one schema, so a mistake fails the file.
pub trait GlobalFile: serde::de::DeserializeOwned + Default {
    const SCOPE: Scope;
    /// Values the schema accepts but piton can't use.
    fn check(&self) -> Result<(), String> {
        Ok(())
    }
    /// Folds the local file in.
    fn merge(&mut self, local: Self);
    /// Values only wrong together, once the files are merged.
    fn check_merged(&self) -> Result<(), String> {
        Ok(())
    }
}

impl GlobalFile for HostFile {
    const SCOPE: Scope = Scope::Host;
    fn check(&self) -> Result<(), String> {
        HostFile::check(self)
    }
    fn merge(&mut self, local: Self) {
        HostFile::merge(self, local);
    }
    fn check_merged(&self) -> Result<(), String> {
        HostFile::check_merged(self)
    }
}

impl GlobalFile for ClientFile {
    const SCOPE: Scope = Scope::Client;
    fn check(&self) -> Result<(), String> {
        self.appearance.check()
    }
    /// There's no local client file.
    fn merge(&mut self, local: Self) {
        *self = local;
    }
}

/// Parses `text` as the global file at `path`, checked.
pub fn parse_global<T: GlobalFile>(text: &str, path: &Path) -> Result<T, ConfigError> {
    let invalid = |reason: String| ConfigError::invalid(path, reason);
    let value: T = toml::from_str(text).map_err(|e| invalid(e.to_string()))?;
    value.check().map_err(invalid)?;
    Ok(value)
}

/// Reads a global file; `None` when it doesn't exist.
pub fn read_global<T: GlobalFile>(path: &Path) -> Result<Option<T>, ConfigError> {
    read_text(path)?.map(|text| parse_global(&text, path)).transpose()
}

/// Reads one level's file as `owner`'s; `None` when it doesn't exist.
pub fn read_config(
    path: &Path,
    level: LevelKind,
    sharing: Sharing,
    owner: Owner,
) -> Result<Option<ConfigDoc>, ConfigError> {
    let Some(text) = read_text(path)? else {
        return Ok(None);
    };
    ConfigDoc::parse(&text, path, level, sharing)?.owned_by(owner).map(Some)
}

/// A file's text, or `None` when it doesn't exist. A folder or an unreadable file is an error.
pub fn read_text(path: &Path) -> Result<Option<String>, ConfigError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::IsADirectory => Err(ConfigError::invalid(path, "must be a file")),
        Err(source) => Err(ConfigError::Read {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Reads `mcp[.local].json`; `None` when it doesn't exist.
pub fn load_mcp(path: &Path) -> Result<Option<McpFile>, ConfigError> {
    let Some(text) = read_text(path)? else {
        return Ok(None);
    };
    let invalid = |reason: String| ConfigError::invalid(path, reason);
    // serde reads a JSON array into a struct too; the file must be an object.
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| invalid(e.to_string()))?;
    if !value.is_object() {
        return Err(invalid("must be a JSON object".into()));
    }
    serde_json::from_value(value)
        .map(Some)
        .map_err(|e| invalid(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str, level: LevelKind, sharing: Sharing) -> Result<ConfigDoc, ConfigError> {
        ConfigDoc::parse(text, Path::new("config.toml"), level, sharing)
    }

    #[test]
    fn unknown_keys_are_refused() {
        let err = doc("[tols]\nallow = []\n", LevelKind::Repository, Sharing::Shared).unwrap_err();
        assert!(err.to_string().contains("tols"), "{err}");
        let d = doc("[sandbox]\nallw = []\n", LevelKind::Repository, Sharing::Shared).unwrap();
        let err = d.part::<SandboxTable>(Table::Sandbox).unwrap_err();
        assert!(err.to_string().contains("allw"), "{err}");
        // The host's and the apps' keys have their own files; pi's TUI keybindings are gone.
        for text in [
            "[host]\nfolders = []\n",
            "[client]\ntheme = \"x\"\n",
            "[integrations.tailscale]\nport = 1\n",
            "[development]\nsocket = \"/s\"\n",
            "[development]\nsession_analysis = true\n",
            // Tool rules moved to `[tools.permissions]`; the old table is just an unknown key.
            "[permissions]\nallow = [\"read\"]\n",
        ] {
            assert!(doc(text, LevelKind::Global, Sharing::Shared).is_err(), "{text}");
        }
        let err = doc("[permissions]\n", LevelKind::Repository, Sharing::Shared).unwrap_err();
        assert!(err.to_string().contains("unknown key `permissions`"), "{err}");
        let d = doc(
            "[tools.permissions.keybindings]\nauto_accept_edits = \"ctrl+a\"\n",
            LevelKind::Global,
            Sharing::Shared,
        )
        .unwrap();
        assert!(d.part::<ToolsTable>(Table::Tools).is_err());
        // A table key holding anything else, even an empty list (which serde reads as an empty table), is refused, at
        // the top and inside `[tools]`.
        for text in ["tools = []\n", "[tools]\npermissions = []\n"] {
            let d = doc(text, LevelKind::Repository, Sharing::Shared).unwrap();
            assert!(d.part::<ToolsTable>(Table::Tools).is_err(), "{text}");
        }
        let d = doc("tracker = 1\n", LevelKind::Repository, Sharing::Shared).unwrap();
        assert!(d.part::<TrackerTable>(Table::Tracker).is_err());
    }

    /// The tables that moved inside `[workflows]` and `[tools]` are unknown at the top, on every level, with no alias.
    #[test]
    fn earlier_keys_are_unknown() {
        for (text, key) in [
            ("[branches]\nformat = \"tracker\"\n", "branches"),
            ("[web_search]\napi_key = \"k\"\n", "web_search"),
        ] {
            for (level, sharing) in [
                (LevelKind::Global, Sharing::Shared),
                (LevelKind::Global, Sharing::Local),
                (LevelKind::Repository, Sharing::Shared),
                (LevelKind::Repository, Sharing::Local),
            ] {
                let err = doc(text, level, sharing).unwrap_err().to_string();
                assert!(err.contains(&format!("unknown key `{key}`")), "{text:?}: {err}");
            }
        }
        // The forge and the tracker moved out of `[workflows]`, which refuses them there.
        for name in ["workflows.forge", "workflows.tracker"] {
            let text = format!("[{name}]\nprovider = \"none\"\n");
            let d = doc(&text, LevelKind::Repository, Sharing::Shared).unwrap();
            let err = d.part::<WorkflowsTable>(Table::Workflows).unwrap_err().to_string();
            assert!(err.contains(name), "{err}");
        }
    }

    /// A table's error names its key and the line that sets it; a syntax error keeps toml's own message.
    #[test]
    fn errors_name_the_key_and_line() {
        let located = |text: &str, read: &dyn Fn(&ConfigDoc) -> Result<(), ConfigError>| {
            let d = doc(text, LevelKind::Repository, Sharing::Shared).unwrap();
            match read(&d) {
                Err(ConfigError::Invalid { at: Some(at), .. }) => (at.key.to_string(), at.line),
                other => panic!("{text}: {other:?}"),
            }
        };
        let tracker = |d: &ConfigDoc| d.part::<TrackerTable>(Table::Tracker).map(drop);
        let workers = |d: &ConfigDoc| d.part::<WorkersTable>(Table::Workers).map(drop);
        let branches = |d: &ConfigDoc| d.part::<BranchesTable>(Table::Branches).map(drop);
        // A schema error: an unknown key, a wrong value.
        assert_eq!(
            located(
                "[workflows.branches]\nformat = \"x\"\n\n[tracker]\nprovider = \"github\"\nmcp_servr = \"g\"\n",
                &tracker
            ),
            ("tracker.mcp_servr".into(), Some(6))
        );
        assert_eq!(
            located("[workflows.branches]\n\nformat = \"x\"\n", &branches),
            ("workflows.branches.format".into(), Some(3))
        );
        assert_eq!(
            located("[tracker]\nprovider = \"jira\"\n", &tracker),
            ("tracker.provider".into(), Some(2))
        );
        // A check's issue, inside an array.
        assert_eq!(
            located(
                "[workers.clone]\nskipped_paths = [\n  \"ok\",\n  \"../out\",\n]\n",
                &workers
            ),
            ("workers.clone.skipped_paths[1]".into(), Some(4))
        );
        // A whole-file error has no location.
        let err = doc("[tracker\n", LevelKind::Repository, Sharing::Shared).unwrap_err();
        assert!(matches!(err, ConfigError::Invalid { at: None, .. }), "{err}");
        assert!(err.to_string().contains("line 1"), "{err}");
        let err = doc("\n[tols]\n", LevelKind::Repository, Sharing::Shared).unwrap_err();
        assert!(err.to_string().contains("line 2, tols: unknown key `tols`"), "{err}");
    }

    /// A broken table fails only its part.
    #[test]
    fn tables_are_parsed_on_their_own() {
        let d = doc(
            "[tracker]\nprovider = 1\n[workflows.branches]\nformt = \"x\"\n[tools.permissions]\nallow = [\"read\"]\n[sandbox]\npresets = [\"rust\"]\n",
            LevelKind::Repository,
            Sharing::Shared,
        )
        .unwrap();
        assert!(d.part::<BranchesTable>(Table::Branches).is_err());
        assert_eq!(
            d.part::<ToolsTable>(Table::Tools).unwrap().unwrap().permissions.allow,
            ["read"]
        );
        assert_eq!(
            d.part::<SandboxTable>(Table::Sandbox).unwrap().unwrap().presets,
            [crate::config::Preset::Rust]
        );
        assert!(d.part::<TrackerTable>(Table::Tracker).is_err());
        assert!(d.part::<ForgeTable>(Table::Forge).unwrap().is_none());
    }

    /// A table inside another is a part of its own: a mistake in either leaves the other working, and each refuses its
    /// own unknown keys, with their line.
    #[test]
    fn a_table_inside_another_is_read_on_its_own() {
        let read = |text: &str| doc(text, LevelKind::Repository, Sharing::Local).unwrap();
        let d =
            read("[workflows]\nenabled = false\n[tracker]\nprovider = 1\n[workflows.branches]\nformat = \"tracker\"\n");
        let workflows = d.part::<WorkflowsTable>(Table::Workflows).unwrap().unwrap();
        assert_eq!(workflows.enabled, Some(false));
        assert!(d.part::<BranchesTable>(Table::Branches).unwrap().is_some());
        assert!(d.part::<TrackerTable>(Table::Tracker).is_err());

        let d = read("[tools.web_search]\nkey = \"k\"\n[tools.permissions]\ndeny = [\"bash(rm *)\"]\n");
        let tools = d.part::<ToolsTable>(Table::Tools).unwrap().unwrap();
        assert_eq!(tools.permissions.deny, ["bash(rm *)"]);
        assert!(d.part::<WebSearchTable>(Table::WebSearch).is_err());

        // Only the tables inside are set: the file sets nothing of the outer one's own.
        let d = read("[tracker]\nprovider = \"none\"\n[tools.web_search]\napi_key = \"k\"\n");
        assert!(d.part::<WorkflowsTable>(Table::Workflows).unwrap().is_none());
        assert!(d.part::<ToolsTable>(Table::Tools).unwrap().is_none());

        for (text, at) in [
            (
                "[tracker]\nprovider = \"none\"\n[workflows]\nenabld = true\n",
                "line 4, workflows.enabld",
            ),
            (
                "[workflows]\nenabled = true\n[workflows.trackr]\nx = 1\n",
                "line 3, workflows.trackr",
            ),
        ] {
            let d = read(text);
            let error = d.part::<WorkflowsTable>(Table::Workflows).unwrap_err().to_string();
            assert!(error.contains(at), "{error}");
            assert!(d.part::<ForgeTable>(Table::Forge).is_ok(), "{text}");
        }
        let error = read("[tools]\nweb_serch = 1\n")
            .part::<ToolsTable>(Table::Tools)
            .unwrap_err()
            .to_string();
        assert!(error.contains("line 2, tools.web_serch"), "{error}");

        // The outer table isn't one: every part in it says so.
        let d = read("workflows = 1\n");
        assert!(d.part::<WorkflowsTable>(Table::Workflows).is_err());
        assert!(d.part::<BranchesTable>(Table::Branches).is_err());
        assert!(d.part::<TrackerTable>(Table::Tracker).unwrap().is_none());
    }

    /// Each key's rule, per level and file.
    #[test]
    fn keys_are_where_their_rule_allows() {
        let part = |text: &str, level, sharing, table| -> Result<(), ConfigError> {
            let d = doc(text, level, sharing).unwrap();
            match table {
                Table::Sandbox => d.part::<SandboxTable>(table).map(drop),
                Table::Branches => d.part::<BranchesTable>(table).map(drop),
                Table::WebSearch => d.part::<WebSearchTable>(table).map(drop),
                Table::Tracker => d.part::<TrackerTable>(table).map(drop),
                Table::Forge => d.part::<ForgeTable>(table).map(drop),
                Table::Trust => d.part::<TrustTable>(table).map(drop),
                Table::Rules => d.part::<RulesTable>(table).map(drop),
                Table::Workflows => d.part::<WorkflowsTable>(table).map(drop),
                Table::Models => d.part::<ModelsTable>(table).map(drop),
                Table::Sessions => d.part::<SessionsTable>(table).map(drop),
                Table::Chats => d.part::<ChatsTable>(table).map(drop),
                Table::Apps => d.part::<ProjectAppsTable>(table).map(drop),
                Table::Shipping => d.part::<ShippingTable>(table).map(drop),
                Table::Sync => d.part::<SyncTable>(table).map(drop),
                Table::Workers | Table::Tools => Ok(()),
            }
        };
        use LevelKind::{Global, Parent, Repository};
        use Sharing::{Local, Shared};
        // Every sandbox key, in any file: what a repository's committed file grants is gated by trust instead.
        for entry in [
            "[sandbox.filesystem]\n\"~/.ssh/config\" = \"read\"\n\"/s\" = \"deny\"\n",
            "[sandbox.network.connections]\n\"*\" = \"allow\"\n",
            "[sandbox]\nprofile = \"yolo\"\nallow_git_control_files = true\npresets = [\"pi-claude-code\"]\n",
            "[[sandbox.commands]]\nmatch = \"bash(husky install *)\"\nruntime = \"sandbox\"\ngrant = \"all\"\n",
        ] {
            for level in [Global, Parent, Repository] {
                for sharing in [Shared, Local] {
                    assert!(part(entry, level, sharing, Table::Sandbox).is_ok(), "{entry}");
                }
            }
        }
        // How trust is re-checked: never in a repository's committed file; a parent folder's is the user's own.
        let reconfirm = "[trust]\nreconfirm = \"on-change\"\n";
        assert!(matches!(
            part(reconfirm, Repository, Shared, Table::Trust),
            Err(ConfigError::NotInProjectConfig { .. })
        ));
        for (level, sharing) in [(Repository, Local), (Parent, Shared), (Global, Shared)] {
            assert!(part(reconfirm, level, sharing, Table::Trust).is_ok());
        }
        // Integrations: project only.
        for table in [Table::Tracker, Table::Forge] {
            let text = format!("[{}]\nprovider = \"none\"\n", table.name());
            assert!(matches!(
                part(&text, Global, Shared, table),
                Err(ConfigError::ProjectOnly { .. })
            ));
            assert!(part(&text, Parent, Local, table).is_ok());
            // A half-written table in the wrong file is refused for being there, before what it's missing.
            let partial = format!("[{}]\nprovider = \"github\"\n", table.name());
            assert!(matches!(
                part(&partial, Global, Shared, table),
                Err(ConfigError::ProjectOnly { .. })
            ));
        }
        // A secret: local only everywhere.
        let key = "[tools.web_search]\napi_key = \"k\"\n";
        assert!(matches!(
            part(key, Global, Shared, Table::WebSearch),
            Err(ConfigError::LocalOnly { .. })
        ));
        assert!(part(key, Repository, Local, Table::WebSearch).is_ok());
        // A name: local only in projects, either file in the global tier.
        let name = "[workflows.branches]\nusername = \"me\"\n";
        assert!(matches!(
            part(name, Repository, Shared, Table::Branches),
            Err(ConfigError::NotInProjectConfig { .. })
        ));
        assert!(part(name, Repository, Local, Table::Branches).is_ok());
        assert!(part(name, Parent, Shared, Table::Branches).is_ok());
        assert!(part(name, Global, Shared, Table::Branches).is_ok());
        // How work lands: never in a repository's committed file.
        let lands = "[shipping]\nlands_by = \"push-only\"\n";
        assert!(matches!(
            part(lands, Repository, Shared, Table::Shipping),
            Err(ConfigError::NotInProjectConfig { .. })
        ));
        for (level, sharing) in [(Repository, Local), (Parent, Shared), (Global, Shared)] {
            assert!(part(lands, level, sharing, Table::Shipping).is_ok());
        }
        // What's shared: refused where a write would put it into a repository's file. Reading ignores it there.
        let sync = "[sync]\nshare_new_items = true\n";
        assert!(matches!(
            part(sync, Repository, Shared, Table::Sync),
            Err(ConfigError::NotInProjectConfig { .. })
        ));
        assert!(part(sync, Repository, Local, Table::Sync).is_ok());
        // Nor into one Piton can't tell about: it would be ignored there. Another setting of the user's own is taken.
        for owner in [Owner::Unverified, Owner::Folder(crate::config::GrantFilter::All)] {
            let owned = |text: &str| doc(text, Repository, Local).unwrap().owned_by(owner.clone()).unwrap();
            let refused = owned(sync).validate().unwrap_err().to_string();
            assert!(refused.contains("can't tell that the file is yours"), "{refused}");
            assert!(owned(name).validate().is_ok());
        }
        // Base rule switches: any file at any level.
        let switch = "[rules]\ncode-structure = false\n";
        for level in [Global, Parent, Repository] {
            for sharing in [Shared, Local] {
                assert!(part(switch, level, sharing, Table::Rules).is_ok());
            }
        }
        // The workflows switch: any file at any level, so the global tier can hold the user's default.
        let workflows = "[workflows]\nenabled = false\n";
        for level in [Global, Parent, Repository] {
            for sharing in [Shared, Local] {
                assert!(part(workflows, level, sharing, Table::Workflows).is_ok());
            }
        }
    }

    #[test]
    fn global_files_are_parsed_whole() {
        let path = Path::new("config.host.toml");
        let host: HostFile =
            parse_global("[projects]\nfolders = [\"~/p\"]\n[daemon]\nkeep_awake = false\n", path).unwrap();
        assert_eq!(host.daemon.keep_awake, Some(false));
        assert!(parse_global::<HostFile>("[sandbox]\ncommand = [\"nono\"]\n", path).is_err());
        assert!(parse_global::<HostFile>("[pi]\ncommand = []\n", path).is_err());
        assert!(parse_global::<HostFile>("[host]\nfolders = []\n", path).is_err());
        let client_path = Path::new("config.client.toml");
        let client: ClientFile = parse_global("[appearance]\ntheme = \"neon\"\n", client_path).unwrap();
        assert_eq!(
            client.appearance.theme,
            Some(crate::config::PerDevice::Every("neon".into()))
        );
        // Ungrouped keys are unknown keys.
        assert!(parse_global::<ClientFile>("theme = \"neon\"\n", client_path).is_err());
        // Overrides are checked where they're set: colors only for a palette, the rest for a theme.
        for (text, expected) in [
            (
                "[appearance.tokens]\n\"color.accent.fg\" = \"#000000\"\n",
                "appearance.tokens",
            ),
            (
                "[appearance.overrides.piton.palettes.graphite]\n\"space.base\" = 3\n",
                "appearance.overrides.piton.palettes.graphite",
            ),
            ("[appearance.tokens]\n\"font.body.size\" = \"big\"\n", "font.body.size"),
        ] {
            let err = parse_global::<ClientFile>(text, client_path).unwrap_err().to_string();
            assert!(err.contains(expected), "{err}");
        }
        let fonts = "[appearance.tokens]\n\"font.mono.family\" = { default = \"Iosevka\", ipad = [\"Berkeley Mono\", \"system-mono\"] }\n";
        assert!(parse_global::<ClientFile>(fonts, client_path).is_ok());
    }

    #[test]
    fn missing_files_are_none_and_folders_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert!(
            read_config(&path, LevelKind::Global, Sharing::Shared, Owner::User)
                .unwrap()
                .is_none()
        );
        std::fs::create_dir(&path).unwrap();
        assert!(read_config(&path, LevelKind::Global, Sharing::Shared, Owner::User).is_err());
        assert!(
            read_global::<HostFile>(&dir.path().join("config.host.toml"))
                .unwrap()
                .is_none()
        );
        assert!(load_mcp(&dir.path().join("mcp.json")).unwrap().is_none());
        std::fs::write(dir.path().join("mcp.json"), "[]").unwrap();
        assert!(load_mcp(&dir.path().join("mcp.json")).is_err());
    }
}
