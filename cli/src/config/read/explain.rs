//! Where a key's value comes from: every file that sets it, in merge order, with its level and the value it writes
//! there, and the value in effect once the key's family is merged (a workspace's chain, or the global tier's host or
//! client pair). For `piton mcp`'s `explain` and anything else that has to answer "why is this set".

use std::path::PathBuf;

use serde::Serialize;

use super::{
    global::read_scope,
    parse::{GlobalFile, read_text},
    resolve::Resolved,
};
use crate::config::{
    ConfigError, KeyPath,
    model::{
        client::ClientFile,
        host::HostFile,
        level::{Chain, LevelKind},
        paths::{FilePair, Paths, Sharing},
        schema::Family,
        tables::Table,
    },
};

/// Where a key's value comes from.
#[derive(Debug, Clone, Serialize)]
pub struct Explained {
    pub key: String,
    pub family: &'static str,
    /// Every file that sets the key, farthest first: the order they merge in.
    pub set_in: Vec<Setting>,
    /// The value after merging, or why the key's part can't be read. `null` when nothing sets it (the code's default
    /// applies; the schema's description names it).
    pub effective: Effective,
    /// How the key's table merges across files.
    pub merge: &'static str,
}

/// One file that sets the key.
#[derive(Debug, Clone, Serialize)]
pub struct Setting {
    pub path: PathBuf,
    /// `global`, `parent`, or `repository` (the global tier's host and client files are `global`).
    pub level: LevelKind,
    pub sharing: Sharing,
    /// The value as this file writes it.
    pub value: serde_json::Value,
    /// Whether it applies, or trust left some of it out.
    pub trust: SettingTrust,
}

/// Whether a file's value applies. The grants of a file that isn't the user's own apply once they trust what it came with
/// (`crate::trust`), its restrictions always.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SettingTrust {
    /// It applies as written.
    Applies,
    /// These grants under the key are left out until the user trusts the repository or the folder (`piton trust`).
    LeftOut { grants: Vec<String> },
    /// It doesn't count, whatever the user trusts: only their own files may set it.
    Ignored { why: String },
}

/// The value in effect.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Effective {
    /// The merged value; `null` when no file sets it.
    Value { value: serde_json::Value },
    /// The key's part can't be used: the error names the file and line.
    Invalid { message: String },
}

/// Why a key can't be explained.
#[derive(Debug, thiserror::Error)]
pub enum ExplainError {
    #[error("`{key}` isn't a key of {family}: its first part must be one of {expected}")]
    UnknownKey {
        key: String,
        family: &'static str,
        expected: String,
    },
    #[error(transparent)]
    Config(#[from] ConfigError),
}

/// Where `key` of `family` is set. For the project family, `chain` is the workspace's and `resolved` its resolution
/// (which kept the repository's committed grants as the session or the user's trust decided).
pub fn explain(
    family: Family,
    key: &KeyPath,
    paths: &Paths,
    chain: &Chain,
    resolved: &Resolved,
) -> Result<Explained, ExplainError> {
    let first = key.parts().first().map(String::as_str).unwrap_or_default();
    let unknown = |expected: Vec<&str>| ExplainError::UnknownKey {
        key: key.to_string(),
        family: family.name(),
        expected: expected.join(", "),
    };
    match family {
        Family::Project => {
            let table = Table::of_key(key).ok_or_else(|| {
                let mut names: Vec<&str> = Vec::new();
                for name in Table::ALL.iter().filter_map(|table| table.path().first().copied()) {
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
                unknown(names)
            })?;
            let mut set_in = Vec::new();
            for level in &chain.piton {
                let pair = FilePair::project(&level.dir);
                set_in.extend(settings(&pair, level.kind, key)?);
            }
            // What the resolution left out of each file under `key`.
            for setting in &mut set_in {
                let grants = resolved
                    .left_out
                    .get(&setting.path)
                    .map(|grants| left_out(grants, key))
                    .unwrap_or_default();
                if !grants.is_empty() {
                    setting.trust = SettingTrust::LeftOut { grants };
                }
            }
            let ignored = resolved.sync.as_ref().map_or(&[][..], |sync| &sync.ignored);
            for setting in set_in.iter_mut().filter(|_| table == Table::Sync) {
                if let Some(ignored) = ignored.iter().find(|ignored| ignored.path == setting.path) {
                    setting.trust = SettingTrust::Ignored {
                        why: ignored.to_string(),
                    };
                }
            }
            let effective = match part_json(resolved, table) {
                Ok(json) => Effective::Value {
                    value: lookup(&json, &key.parts()[table.path().len()..]).unwrap_or(serde_json::Value::Null),
                },
                Err(message) => Effective::Invalid { message },
            };
            Ok(Explained {
                key: key.to_string(),
                family: family.name(),
                set_in,
                effective,
                merge: merge_rule(table),
            })
        }
        Family::Host => global::<HostFile>(family, key, paths, first, unknown),
        Family::Client => global::<ClientFile>(family, key, paths, first, unknown),
    }
}

fn global<T: GlobalFile + Serialize>(
    family: Family,
    key: &KeyPath,
    paths: &Paths,
    first: &str,
    unknown: impl Fn(Vec<&str>) -> ExplainError,
) -> Result<Explained, ExplainError> {
    let tables: Vec<String> = match serde_json::to_value(crate::config::model::schema::family(family)) {
        Ok(schema) => schema
            .get("properties")
            .and_then(serde_json::Value::as_object)
            .map(|p| p.keys().cloned().collect())
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    if !tables.iter().any(|t| t == first) {
        return Err(unknown(tables.iter().map(String::as_str).collect()));
    }
    let pair = paths.global_files(T::SCOPE);
    let set_in = settings(&pair, LevelKind::Global, key)?;
    let effective = match read_scope::<T>(paths) {
        Ok(merged) => Effective::Value {
            value: serde_json::to_value(&merged)
                .ok()
                .and_then(|json| lookup(&json, key.parts()))
                .unwrap_or(serde_json::Value::Null),
        },
        Err(e) => Effective::Invalid { message: e.to_string() },
    };
    Ok(Explained {
        key: key.to_string(),
        family: family.name(),
        set_in,
        effective,
        merge: "per key: the local file's value replaces the shared file's",
    })
}

/// The files of `pair` that set `key`, with the value each writes. A file that isn't TOML is an error: the key could
/// be set in it.
fn settings(pair: &FilePair, level: LevelKind, key: &KeyPath) -> Result<Vec<Setting>, ConfigError> {
    let mut out = Vec::new();
    for (sharing, path) in pair.paths() {
        let Some(text) = read_text(path)? else { continue };
        let document: toml::Table =
            toml::from_str(&text).map_err(|e| ConfigError::invalid(path, e.message().to_string()))?;
        let document = serde_json::to_value(document).unwrap_or_default();
        if let Some(value) = lookup(&document, key.parts()) {
            out.push(Setting {
                path: path.to_path_buf(),
                level,
                sharing,
                value,
                trust: SettingTrust::Applies,
            });
        }
    }
    Ok(out)
}

/// The left-out grants at or under `key`: each grant's line starts with its key (`sandbox.filesystem."~/x" = "write"`,
/// `sandbox.presets "rust"`).
fn left_out(untrusted: &crate::config::Grants, key: &KeyPath) -> Vec<String> {
    let key = key.to_string();
    untrusted
        .iter()
        .map(ToString::to_string)
        .filter(|line| {
            line.strip_prefix(&key)
                .is_some_and(|rest| rest.starts_with([' ', '.']) || rest.is_empty())
        })
        .collect()
}

/// The value at `parts` under `json`, through objects.
fn lookup(json: &serde_json::Value, parts: &[String]) -> Option<serde_json::Value> {
    let mut node = json;
    for part in parts {
        node = node.get(part)?;
    }
    Some(node.clone())
}

/// `table`'s resolved part as JSON, or its error's message.
fn part_json(resolved: &Resolved, table: Table) -> Result<serde_json::Value, String> {
    let json = serde_json::to_value(resolved).map_err(|e| e.to_string())?;
    let part = json.get(table.name()).cloned().unwrap_or_default();
    match (part.get("ok"), part.get("error")) {
        (Some(ok), _) => Ok(resolved_table(table, ok.clone())),
        (None, Some(error)) => Err(error
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string()),
        (None, None) => Ok(serde_json::Value::Null),
    }
}

/// A resolved part in the file's shape: the parts that resolve to something else (`[tools]` to its merged and per-file
/// rules, `[tracker]` and `[forge]` to the role's state) map back to what the file's keys mean.
fn resolved_table(table: Table, part: serde_json::Value) -> serde_json::Value {
    match table {
        Table::Tools => {
            // The limit as the file writes it: `"10m"`, or its kind, `"never"`.
            let limit = &part["bash"]["timeout"];
            let timeout = limit.get("text").or_else(|| limit.get("kind"));
            serde_json::json!({
                "permissions": part["permissions"]["merged"].clone(),
                "bash": { "timeout": timeout },
            })
        }
        Table::Tracker | Table::Forge => part.get("config").cloned().unwrap_or(serde_json::Value::Null),
        // What a file near the project proposes, else what applies.
        Table::Shipping => {
            let lands_by = part.pointer("/proposed/lands_by").or_else(|| part.get("lands_by"));
            serde_json::json!({ "lands_by": lands_by })
        }
        // Every answer, an unset one as what it means.
        Table::Sync => serde_json::json!({
            "bring_in": part["exchange"]["comes_in"]["what"],
            "share_new_items": part["exchange"]["share_new_items"],
            "others_issues": part["exchange"]["comes_in"]["others_issues"],
        }),
        Table::Sandbox
        | Table::Workers
        | Table::Branches
        | Table::WebSearch
        | Table::Trust
        | Table::Rules
        | Table::Workflows
        | Table::Models
        | Table::Sessions
        | Table::Chats
        | Table::Apps => part,
    }
}

/// How a table merges across the chain, as its `Merge` does it.
fn merge_rule(table: Table) -> &'static str {
    match table {
        Table::Sandbox => {
            "map entries per key, the nearest level's value winning; presets, silence, and commands add up; profile and \
             switches from the nearest level that sets them"
        }
        Table::Tools => {
            "allow, ask, and deny lists add up across levels (deny and ask beat allow); default_mode and skill_grants \
             from the nearest table that sets them; the runtime's own table after each file's; bash.timeout from the \
             nearest level that sets it"
        }
        Table::Workers => "clone.skipped_paths adds up; each permission from the nearest level that sets it",
        Table::Tracker | Table::Forge => "the nearest level's table replaces farther ones whole",
        Table::Models => "profiles by name: a nearer profile replaces a farther one of the same name whole",
        Table::Sessions => {
            "each default from the nearest level; the nearest models selection replaces the whole selection"
        }
        Table::Workflows => "the nearest enabled wins; unset everywhere is on",
        Table::Rules => "each rule's switch from the nearest level that sets it",
        Table::Shipping => {
            "the global tier's lands_by applies; the nearest other file's is a proposal, which counts once the user agreed \
             (`piton agreements`)"
        }
        Table::Sync => {
            "per key: the nearest of the user's own files wins; any other file's is ignored. It counts once the project is \
             connected with it (`piton tracker`)"
        }
        Table::Branches | Table::WebSearch | Table::Trust | Table::Chats | Table::Apps => {
            "per key: the nearest level that sets it wins"
        }
    }
}

/// The chain `explain` reads for a workspace.
pub fn chain(workspace: &crate::project::Workspace, paths: &Paths) -> Chain {
    Chain::for_workspace(workspace, &paths.home, &paths.global)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::{GrantFilter, SessionRuntime},
        project::{Relation, Workspace},
    };

    struct Tree {
        _dir: tempfile::TempDir,
        paths: Paths,
        workspace: Workspace,
    }

    /// A global tier, a parent folder, and a repository, each with a shared and a local file.
    fn tree() -> Tree {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        let global = home.join(".config/piton");
        let parent = home.join("Projects/.piton");
        let repo = home.join("Projects/app");
        for folder in [&global, &parent, &repo.join(".piton")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let write = |path: PathBuf, text: &str| std::fs::write(path, text).unwrap();
        write(global.join("config.toml"), "[chats.assistant]\nidle_gap = \"30m\"\n");
        write(
            global.join("config.local.toml"),
            "[chats.assistant]\nidle_gap = \"40m\"\n",
        );
        write(parent.join("config.toml"), "[chats.assistant]\nidle_gap = \"50m\"\n");
        write(
            repo.join(".piton/config.toml"),
            "[chats.assistant]\nidle_gap = \"1h\"\n[sandbox.filesystem]\n\"~/data\" = \"write\"\n\"~/secret\" = \"deny\"\n",
        );
        write(
            repo.join(".piton/config.local.toml"),
            "[chats.assistant]\nidle_gap = \"2h\"\n",
        );
        Tree {
            paths: Paths {
                home: home.clone(),
                global,
            },
            workspace: Workspace {
                path: repo.clone(),
                checkout: repo,
                relation: Relation::Source,
            },
            _dir: dir,
        }
    }

    fn run(tree: &Tree, key: &str, filter: &GrantFilter) -> Explained {
        let resolved = crate::config::resolve(
            &tree.workspace,
            &tree.paths,
            SessionRuntime::Sandbox,
            &filter.clone().into(),
        )
        .unwrap();
        let chain = chain(&tree.workspace, &tree.paths);
        explain(
            Family::Project,
            &KeyPath::parse(key).unwrap(),
            &tree.paths,
            &chain,
            &resolved,
        )
        .unwrap()
    }

    /// Every file that sets the key, farthest first (global, parent, repository; shared before local), and the nearest
    /// value in effect.
    #[test]
    fn every_level_in_merge_order() {
        let tree = tree();
        let explained = run(&tree, "chats.assistant.idle_gap", &GrantFilter::All);
        let order: Vec<_> = explained
            .set_in
            .iter()
            .map(|s| (s.level, s.sharing, s.value.as_str().unwrap().to_string()))
            .collect();
        assert_eq!(
            order,
            [
                (LevelKind::Global, Sharing::Shared, "30m".into()),
                (LevelKind::Global, Sharing::Local, "40m".into()),
                (LevelKind::Parent, Sharing::Shared, "50m".into()),
                (LevelKind::Repository, Sharing::Shared, "1h".into()),
                (LevelKind::Repository, Sharing::Local, "2h".into()),
            ]
        );
        assert!(explained.set_in.iter().all(|s| s.trust == SettingTrust::Applies));
        assert!(matches!(&explained.effective, Effective::Value { value } if value == "2h"));
        assert!(explained.merge.contains("nearest"));
    }

    /// An untrusted repository's committed grant is listed with the trust that left it out, and isn't in effect; its
    /// restriction applies.
    #[test]
    fn a_grant_left_out_by_trust() {
        let tree = tree();
        let untrusted = run(&tree, "sandbox.filesystem", &GrantFilter::None);
        let [repo] = untrusted.set_in.as_slice() else {
            panic!("{:?}", untrusted.set_in)
        };
        assert_eq!(
            repo.trust,
            SettingTrust::LeftOut {
                grants: vec!["sandbox.filesystem.\"~/data\" = \"write\"".into()]
            }
        );
        let Effective::Value { value } = &untrusted.effective else {
            panic!()
        };
        assert!(value.get("~/data").is_none(), "{value}");
        assert_eq!(value["~/secret"], "deny");

        let trusted = run(&tree, "sandbox.filesystem", &GrantFilter::All);
        assert_eq!(trusted.set_in[0].trust, SettingTrust::Applies);
        let Effective::Value { value } = &trusted.effective else {
            panic!()
        };
        assert_eq!(value["~/data"], "write");

        // A key the left-out grant isn't under applies as written.
        let other = run(&tree, "chats.assistant.idle_gap", &GrantFilter::None);
        assert!(other.set_in.iter().all(|s| s.trust == SettingTrust::Applies));
    }

    /// A repository's `[sync]` is listed as ignored, trusted or not, and isn't in effect.
    #[test]
    fn an_ignored_answer_says_so() {
        let tree = tree();
        let global = tree.paths.global.join("config.toml");
        let committed = tree.workspace.checkout.join(".piton/config.toml");
        for (path, shared) in [(&global, "false"), (&committed, "true")] {
            let text = std::fs::read_to_string(path).unwrap();
            std::fs::write(path, format!("{text}\n[sync]\nshare_new_items = {shared}\n")).unwrap();
        }
        let explained = run(&tree, "sync.share_new_items", &GrantFilter::All);
        let [own, theirs] = explained.set_in.as_slice() else {
            panic!("{:?}", explained.set_in)
        };
        assert_eq!((&own.path, &own.trust), (&global, &SettingTrust::Applies));
        assert!(matches!(&theirs.trust, SettingTrust::Ignored { why } if why.contains("the repository's file")));
        assert!(matches!(&explained.effective, Effective::Value { value } if value == false));
        // Unset everywhere, it says what that means.
        let unset = run(&tree, "sync.bring_in", &GrantFilter::All);
        assert!(matches!(&unset.effective, Effective::Value { value } if value == "picked"));
    }

    #[test]
    fn unknown_keys() {
        let tree = tree();
        let resolved = crate::config::resolve(
            &tree.workspace,
            &tree.paths,
            SessionRuntime::Sandbox,
            &GrantFilter::All.into(),
        )
        .unwrap();
        let chain = chain(&tree.workspace, &tree.paths);
        for (family, key) in [
            (Family::Project, "nope.x"),
            (Family::Host, "nope"),
            (Family::Client, "nope"),
        ] {
            let error = explain(family, &KeyPath::parse(key).unwrap(), &tree.paths, &chain, &resolved);
            assert!(matches!(error, Err(ExplainError::UnknownKey { .. })), "{key}");
        }
        let host = explain(
            Family::Host,
            &KeyPath::parse("daemon.keep_awake").unwrap(),
            &tree.paths,
            &chain,
            &resolved,
        )
        .unwrap();
        assert!(host.set_in.is_empty());
        assert!(matches!(host.effective, Effective::Value { .. }));
    }
}
