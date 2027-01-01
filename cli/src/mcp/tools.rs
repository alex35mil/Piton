//! `piton mcp`'s tools: each a thin call into `crate::config` (or the embedded docs), the same code `piton config`
//! uses. Read tools never fail as a protocol error: a configuration that can't be read is the answer, with
//! `isError`. `set` is in `write.rs`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{Server, docs};
use crate::config::{Family, KeyPath, Paths};

/// A tool's description for `tools/list`.
pub fn list() -> Value {
    let workspace = json!({
        "type": "string",
        "description": "A folder in the project (default: the server's workspace). A worker reads its source's .piton/."
    });
    let family = json!({
        "type": "string",
        "enum": Family::ALL.map(Family::name),
        "description": "project: config.toml and config.local.toml at every level (global tier, parent folders, a repository's .piton/). host: config.host.toml (how the daemon runs). client: config.client.toml (the apps' preferences). Default: project."
    });
    let read_only =
        json!({ "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false });
    json!({
        "tools": [
            {
                "name": "schema",
                "title": "Configuration schema",
                "description": "What Piton's configuration keys mean and where they may be set. A family or a table answers with an outline (each key's type and one-line meaning, two levels deep): start there, then ask for a key. A single key answers with its full JSON Schema (type, allowed values, `description`). `x-piton-levels` (`project`: never the global tier) and `x-piton-files` (`local`: only config.local.toml; `users-own`: never a repository's committed config.toml) say where a key may be set.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "family": family,
                        "key": { "type": "string", "description": "A dotted key (`sandbox`, `chats.assistant.idle_gap`); quote parts with dots: `sandbox.filesystem.\"~/.cache\"`. Default: the whole family." },
                        "detail": { "type": "string", "enum": ["outline", "full"], "description": "`full`: the whole JSON Schema of a family or table, which can be large (the project family is tens of thousands of tokens). Default: an outline for a family or table, the full schema for a single key." }
                    },
                    "additionalProperties": false
                },
                "annotations": read_only,
            },
            {
                "name": "explain",
                "title": "Where a value comes from",
                "description": "Every file that sets a key (path, level, sharing, and the value there), farthest first, the value in effect after merging, and how the key's table merges. For the project family, from the workspace's chain. A repository's committed grants apply only once the user trusts the repository: a file's `trust` says `left_out` with the grants it drops until then.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "key": { "type": "string", "description": "A dotted key." }, "family": family, "workspace": workspace },
                    "required": ["key"],
                    "additionalProperties": false
                },
                "annotations": read_only,
            },
            {
                "name": "get",
                "title": "Resolved configuration",
                "description": "One part of a workspace's resolved configuration (as `piton config get`): its merged value, or why its files can't be used. With `key`, one value inside the part.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "part": { "type": "string", "enum": crate::config::Resolved::PARTS, "description": "The part." },
                        "key": { "type": "string", "description": "A dotted key inside the part (`defaults.runtime` in `sessions`)." },
                        "workspace": workspace
                    },
                    "required": ["part"],
                    "additionalProperties": false
                },
                "annotations": read_only,
            },
            {
                "name": "check",
                "title": "Check configuration",
                "description": "What `piton config check` reports: each part's errors (with file and line), the files read, portability warnings, whether workflows are on, and whether the repository is trusted.",
                "inputSchema": { "type": "object", "properties": { "workspace": workspace }, "additionalProperties": false },
                "annotations": read_only,
            },
            {
                "name": "set",
                "title": "Change configuration",
                "description": "Changes keys of one configuration file, keeping its comments and layout; a value its readers would refuse is refused. Inside a Piton session the user approves the diff first, and `repository` is the session's own project only. Outside one, writes are off unless `[mcp_server] allow_configuration_changes = true` in config.host.toml, and even then only keys that don't decide what an agent may do. Answers `outcome`: `approved` (in a session: the user approved and the file was written; `edited_by_user` is true when the user changed the proposed text before approving, so read the file again for what it holds), `applied` (outside a session: written), `unchanged` (the file already holds these values: nothing written), `rejected` (with the user's `notes`), `refused` (with the `reason`), or `ended` (the session ended before the user answered).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "changes": { "type": "object", "description": "Dotted keys to JSON values; null removes a key: {\"chats.assistant.idle_gap\": \"1h\"}." },
                        "level": { "type": "string", "enum": ["global", "repository", "host", "client"], "description": "global: the global tier's config.toml. repository: the project's .piton/config.toml. host: config.host.toml. client: config.client.toml." },
                        "local": { "type": "boolean", "description": "The level's config.local.toml (this machine's, never committed) instead. Default: false." },
                        "workspace": workspace
                    },
                    "required": ["changes", "level"],
                    "additionalProperties": false
                },
                "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false },
            },
            {
                "name": "search_docs",
                "title": "Search Piton's documentation",
                "description": "Finds sections of Piton's user documentation (running Piton, sessions, workers, configuration, the sandbox, trust, logging) by words, best first, each with its resource URI to read whole.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Words to look for." },
                        "limit": { "type": "integer", "minimum": 1, "maximum": 20, "description": "Default: 5." }
                    },
                    "required": ["query"],
                    "additionalProperties": false
                },
                "annotations": read_only,
            }
        ]
    })
}

/// A tool's answer: its JSON, and whether it's an error the caller can act on.
pub struct Answer {
    pub value: Value,
    pub is_error: bool,
}

impl Answer {
    fn ok(value: Value) -> Self {
        Self { value, is_error: false }
    }
    pub fn error(kind: &str, message: impl Into<String>) -> Self {
        Self {
            value: json!({ "error": { "kind": kind, "message": message.into() } }),
            is_error: true,
        }
    }
}

/// Why a call's arguments can't be used: a protocol error (`-32602`).
pub struct BadArguments(pub String);

/// A read tool's call.
pub fn call(server: &Server, name: &str, arguments: &Value) -> Result<Option<Answer>, BadArguments> {
    Ok(Some(match name {
        "schema" => schema(arguments)?,
        "explain" => explain(server, arguments)?,
        "get" => get(server, arguments)?,
        "check" => check(server, arguments)?,
        "search_docs" => search_docs(arguments)?,
        _ => return Ok(None),
    }))
}

fn string<'a>(arguments: &'a Value, name: &str) -> Result<Option<&'a str>, BadArguments> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(BadArguments(format!("`{name}` must be a string"))),
    }
}

fn required<'a>(arguments: &'a Value, name: &str) -> Result<&'a str, BadArguments> {
    string(arguments, name)?.ok_or_else(|| BadArguments(format!("`{name}` is required")))
}

pub fn family(arguments: &Value) -> Result<Family, BadArguments> {
    match string(arguments, "family")? {
        None => Ok(Family::Project),
        Some(name) => {
            Family::of(name).ok_or_else(|| BadArguments(format!("unknown family {name:?}: project, host, or client")))
        }
    }
}

fn key(text: &str) -> Result<KeyPath, BadArguments> {
    KeyPath::parse(text).map_err(BadArguments)
}

/// How much of a schema `schema` returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Detail {
    Outline,
    Full,
}

fn schema(arguments: &Value) -> Result<Answer, BadArguments> {
    let family = family(arguments)?;
    let detail = match string(arguments, "detail")? {
        None => None,
        Some("outline") => Some(Detail::Outline),
        Some("full") => Some(Detail::Full),
        Some(other) => return Err(BadArguments(format!("unknown detail {other:?}: outline or full"))),
    };
    let schema = crate::config::schema(family);
    let key = string(arguments, "key")?.map(key).transpose()?;
    let node = match &key {
        None => &schema,
        Some(key) => match crate::config::schema_at(&schema, key) {
            Some(node) => node,
            None => {
                return Ok(Answer::error(
                    "unknown_key",
                    format!("{key} isn't a key of the {} family", family.name()),
                ));
            }
        },
    };
    // A table defaults to its outline; a single value's schema is small, so it's whole.
    let detail = detail.unwrap_or(match crate::config::schema_is_table(node) {
        true => Detail::Outline,
        false => Detail::Full,
    });
    let (name, body) = match detail {
        Detail::Outline => ("outline", crate::config::schema_outline(node)),
        Detail::Full => ("schema", node.clone()),
    };
    let mut answer = json!({ "family": family.name(), name: body });
    if let Some(key) = key {
        answer["key"] = json!(key.to_string());
    }
    Ok(Answer::ok(answer))
}

fn explain(server: &Server, arguments: &Value) -> Result<Answer, BadArguments> {
    let family = family(arguments)?;
    let key = key(required(arguments, "key")?)?;
    let workspace = match server.workspace(string(arguments, "workspace")?) {
        Ok(workspace) => workspace,
        Err(answer) => return Ok(answer),
    };
    let resolved = match server.resolve(&workspace) {
        Ok(resolved) => resolved,
        Err(answer) => return Ok(answer),
    };
    let chain = crate::config::explain_chain(&workspace, &server.paths);
    Ok(
        match crate::config::explain(family, &key, &server.paths, &chain, &resolved) {
            Ok(explained) => Answer::ok(serde_json::to_value(explained).unwrap_or_default()),
            Err(crate::config::ExplainError::UnknownKey { .. }) => Answer::error(
                "unknown_key",
                format!("{key} isn't a key of the {} family", family.name()),
            ),
            Err(crate::config::ExplainError::Config(e)) => Answer::error("invalid", e.to_string()),
        },
    )
}

fn get(server: &Server, arguments: &Value) -> Result<Answer, BadArguments> {
    let part = required(arguments, "part")?;
    let inner = string(arguments, "key")?.map(key).transpose()?;
    let workspace = match server.workspace(string(arguments, "workspace")?) {
        Ok(workspace) => workspace,
        Err(answer) => return Ok(answer),
    };
    let resolved = match server.resolve(&workspace) {
        Ok(resolved) => resolved,
        Err(answer) => return Ok(answer),
    };
    Ok(match resolved.part(part) {
        None => Answer::error(
            "unknown_part",
            format!("unknown part {part:?}: {}", crate::config::Resolved::PARTS.join(", ")),
        ),
        Some(Err(message)) => Answer::error("invalid", message),
        Some(Ok(value)) => match inner {
            None => Answer::ok(json!({ "part": part, "value": value })),
            Some(key) => {
                let mut node = &value;
                for name in key.parts() {
                    node = node.get(name).unwrap_or(&Value::Null);
                }
                Answer::ok(json!({ "part": part, "key": key.to_string(), "value": node }))
            }
        },
    })
}

fn check(server: &Server, arguments: &Value) -> Result<Answer, BadArguments> {
    let workspace = match server.workspace(string(arguments, "workspace")?) {
        Ok(workspace) => workspace,
        Err(answer) => return Ok(answer),
    };
    let resolved = match server.resolve(&workspace) {
        Ok(resolved) => resolved,
        Err(answer) => return Ok(answer),
    };
    let report = crate::config::check(&server.paths, &resolved);
    let trust = trust(&server.paths, &workspace, &resolved);
    let mut value = serde_json::to_value(&report).unwrap_or_default();
    if let Value::Object(map) = &mut value {
        map.insert("valid".into(), json!(report.is_valid()));
        map.insert("trust".into(), trust);
    }
    Ok(Answer { value, is_error: false })
}

/// The repository's trust state, as `piton config check` says it.
fn trust(paths: &Paths, workspace: &crate::project::Workspace, resolved: &crate::config::Resolved) -> Value {
    let state = |state: &crate::trust::TrustState| match state {
        crate::trust::TrustState::NothingToTrust => "nothing_to_trust",
        crate::trust::TrustState::Trusted { .. } => "trusted",
        crate::trust::TrustState::Declined { .. } => "declined",
        crate::trust::TrustState::NotCovered { why, .. } => match why {
            crate::trust::NotCovered::UnknownClone => "unknown_clone",
            crate::trust::NotCovered::UnclearSettings { .. } => "unclear_settings",
        },
        crate::trust::TrustState::Needed { .. } => "not_decided",
    };
    let (repository, folders) = match crate::trust::read_state(&crate::trust::state_db(paths), workspace, paths) {
        Ok(trust) => (
            state(&trust.repository.state).to_string(),
            trust
                .folders
                .iter()
                .map(|folder| json!({"folder": folder.inputs.source, "state": state(&folder.state)}))
                .collect(),
        ),
        Err(e) => (format!("unknown: {e}"), Vec::new()),
    };
    let left_out: Vec<Value> = resolved
        .left_out
        .iter()
        .map(|(file, grants)| json!({"file": file, "grants": grants}))
        .collect();
    json!({
        "source": workspace.source(),
        "state": repository,
        "folders": folders,
        "untrusted": left_out,
    })
}

fn search_docs(arguments: &Value) -> Result<Answer, BadArguments> {
    let query = required(arguments, "query")?;
    let limit = match arguments.get("limit") {
        None | Some(Value::Null) => 5,
        Some(value) => value
            .as_u64()
            .filter(|n| (1..=20).contains(n))
            .ok_or_else(|| BadArguments("`limit` must be 1 to 20".into()))? as usize,
    };
    Ok(Answer::ok(json!({ "hits": docs::search(query, limit) })))
}

/// A folder argument, resolved against the server's workspace when relative.
pub fn folder(base: &Path, home: &Path, text: Option<&str>) -> PathBuf {
    match text {
        None => base.to_path_buf(),
        Some(text) => {
            let path = crate::config::expand_home(text, home);
            match path.is_absolute() {
                true => path,
                false => base.join(path),
            }
        }
    }
}
