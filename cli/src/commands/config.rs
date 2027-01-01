//! `piton config resolve|get|set|check`: the resolved configuration for a workspace, for the pi package, the Neovim
//! plugin, and the user, and changes to it. Reads and writes files; inside a session it also asks the daemon for the
//! session's view (`facts`: its runtime, kept grants, protected files, and global tier). Outside one the daemon needn't
//! run.

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

use serde::Serialize;

use super::ConfigAction;
use crate::{
    agent::facts::View,
    config::{ConfigError, Paths, Resolved, SessionRuntime},
};

/// Version of `piton config resolve --json`. Clients refuse a version they don't know.
pub const RESOLVE_FORMAT: u32 = 1;

/// Exit code for invalid configuration, so callers can tell it from a failure to run.
const EXIT_INVALID: u8 = 3;

#[derive(Serialize)]
struct Output<'a> {
    format: u32,
    #[serde(flatten)]
    resolved: &'a Resolved,
}

#[derive(Serialize)]
struct ErrorOutput {
    format: u32,
    error: ErrorBody,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ErrorBody {
    /// The configuration is invalid: fix it, then try again.
    Invalid { message: String },
    /// The workspace isn't a folder, or a worker's layout is wrong.
    Workspace { message: String },
}

pub fn run(action: &ConfigAction, config_home: Option<&Path>) -> ExitCode {
    // `validate` reads nothing a session decides; the rest resolve (or, `set`, write the global tier) with the session's
    // view.
    let view = match action {
        ConfigAction::Validate { .. } => View::NoSession,
        ConfigAction::Set { .. }
        | ConfigAction::Resolve { .. }
        | ConfigAction::Get { .. }
        | ConfigAction::Check { .. }
        | ConfigAction::Protected { .. } => match View::current() {
            Ok(view) => view,
            Err(e) => return print_error(ErrorBody::Invalid { message: e.to_string() }),
        },
    };
    let paths = view.paths(config_home);
    match action {
        ConfigAction::Resolve {
            workspace,
            runtime,
            global: true,
        } => {
            let _ = (workspace, runtime);
            #[derive(Serialize)]
            struct GlobalOutput<'a> {
                format: u32,
                #[serde(flatten)]
                resolved: &'a crate::config::GlobalResolved,
            }
            let resolved = crate::config::resolve_global(&paths);
            let output = GlobalOutput {
                format: RESOLVE_FORMAT,
                resolved: &resolved,
            };
            println!("{}", serde_json::to_string(&output).unwrap_or_default());
            ExitCode::SUCCESS
        }
        ConfigAction::Resolve {
            workspace,
            runtime,
            global: false,
        } => {
            let runtime = match runtime.as_deref() {
                None => Ok(view.runtime()),
                Some("host") => Ok(SessionRuntime::Host),
                Some("sandbox") => Ok(SessionRuntime::Sandbox),
                Some(other) => Err(format!("unknown runtime {other:?}: host or sandbox")),
            };
            let runtime = match runtime {
                Ok(runtime) => runtime,
                Err(message) => return print_error(ErrorBody::Invalid { message }),
            };
            match resolve(&view, &paths, workspace.as_deref(), runtime) {
                Ok(resolved) => {
                    let output = Output {
                        format: RESOLVE_FORMAT,
                        resolved: &resolved,
                    };
                    println!("{}", serde_json::to_string(&output).unwrap_or_default());
                    ExitCode::SUCCESS
                }
                Err(body) => print_error(body),
            }
        }
        ConfigAction::Get { part, workspace } => match resolve(&view, &paths, workspace.as_deref(), view.runtime()) {
            Ok(resolved) => match resolved.part(part) {
                Some(Ok(value)) => {
                    println!("{}", serde_json::to_string(&value).unwrap_or_default());
                    ExitCode::SUCCESS
                }
                Some(Err(message)) => print_error(ErrorBody::Invalid { message }),
                None => {
                    eprintln!("piton: unknown configuration part {part:?}");
                    ExitCode::from(1)
                }
            },
            Err(body) => print_error(body),
        },
        ConfigAction::Set {
            key,
            value,
            changes,
            workspace,
            global,
            scope,
            local,
            unset,
            dry_run,
        } => set(
            &view,
            &paths,
            &SetRequest {
                key,
                value: value.as_deref(),
                changes: *changes,
                workspace: workspace.as_deref(),
                global: *global,
                scope: scope.as_deref(),
                local: *local,
                unset: *unset,
                dry_run: *dry_run,
            },
        ),
        ConfigAction::Check { workspace } => match resolve(&view, &paths, workspace.as_deref(), view.runtime()) {
            Ok(resolved) => {
                let report = crate::config::check(&paths, &resolved);
                for error in &report.errors {
                    eprintln!("piton: {}: {}", error.part, error.message);
                }
                println!("workspace: {}", report.workspace.display());
                println!("global tier: {}", report.global.display());
                for file in &report.files {
                    println!("  {:?}  {}", file.level, file.path.display());
                }
                // Warnings only: the files still work here.
                for warning in &report.warnings {
                    eprintln!("piton: warning: {warning}");
                }
                print_trust(&paths, &resolved);
                if let Some(line) = workflows_line(&resolved) {
                    println!("{line}");
                }
                match report.is_valid() {
                    true => ExitCode::SUCCESS,
                    false => ExitCode::from(EXIT_INVALID),
                }
            }
            Err(ErrorBody::Invalid { message } | ErrorBody::Workspace { message }) => {
                eprintln!("piton: {message}");
                ExitCode::from(EXIT_INVALID)
            }
        },
        ConfigAction::Validate { table, value } => match validate(table, value) {
            Ok(value) => {
                let output = serde_json::json!({"format": RESOLVE_FORMAT, "ok": value});
                println!("{output}");
                ExitCode::SUCCESS
            }
            Err(message) => print_error(ErrorBody::Invalid { message }),
        },
        ConfigAction::Protected { path, workspace } => {
            let dir = workspace
                .clone()
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_else(|| PathBuf::from("."));
            let workspace = match crate::launch::resolve_workspace(&dir) {
                Ok(workspace) => workspace,
                Err(e) => return print_error(ErrorBody::Workspace { message: e.to_string() }),
            };
            let agent_dir = std::env::var("PI_CODING_AGENT_DIR").ok().filter(|v| !v.is_empty());
            let protected = match protected_of(&workspace, &paths, view.protected(), agent_dir.as_deref()) {
                Ok(protected) => protected,
                Err(message) => return print_error(ErrorBody::Invalid { message }),
            };
            let target = crate::agent::canonical_target(&workspace.path.join(path));
            let protected = protected.check(&target).is_some();
            let output = serde_json::json!({"format": RESOLVE_FORMAT, "path": target, "protected": protected});
            println!("{output}");
            ExitCode::SUCCESS
        }
    }
}

/// The protected files `piton config protected` answers from: the session's (`facts`, the definition the daemon checks
/// a write against), or outside one, the workspace's.
fn protected_of(
    workspace: &crate::project::Workspace,
    paths: &Paths,
    session: Option<&crate::agent::Protected>,
    agent_dir: Option<&str>,
) -> Result<crate::agent::Protected, String> {
    match session {
        Some(protected) => Ok(protected.clone()),
        None => workspace_protected(workspace, paths, agent_dir).map_err(|e| e.to_string()),
    }
}

/// The protected files of a pi outside a session the daemon launched: the checkout's, the workspace's configuration
/// levels, and pi's agent directory (`PI_CODING_AGENT_DIR`, else `~/.pi/agent`). No fnox files: only a launch knows
/// which fnox uses. The credential denies and the daemon's state are left out, as in a session; the user's `[sandbox]
/// deny` isn't read (a broken file mustn't stop the answer), so a link to a path only it closes still routes to the
/// review.
fn workspace_protected(
    workspace: &crate::project::Workspace,
    paths: &Paths,
    agent_dir: Option<&str>,
) -> Result<crate::agent::Protected, ConfigError> {
    let levels = crate::config::launch_levels(workspace, paths)?;
    let agent = crate::launch::sandbox::agent_dir(agent_dir, &paths.home, &workspace.path);
    let no_lists = crate::config::LaunchConfig {
        sandbox: Default::default(),
        workers: Default::default(),
        source: workspace.source().to_path_buf(),
        checkout: workspace.checkout.clone(),
        levels: levels.clone(),
        mcp_hosts: Default::default(),
        untrusted: Vec::new(),
        fnox: crate::config::Approval::Own,
    };
    let mut excluded = crate::launch::sandbox::never_configuration(&no_lists, &paths.home, &Default::default());
    excluded.extend(
        crate::config::default_socket(&paths.home)
            .parent()
            .map(Path::to_path_buf),
    );
    Ok(crate::agent::Protected::new(&crate::agent::ProtectedFacts {
        source: workspace.source(),
        checkout: &workspace.checkout,
        levels: &levels,
        agent_dirs: &[agent],
        fnox_files: &[],
        global: &paths.global,
        home: &paths.home,
        excluded: &excluded,
    }))
}

/// `piton config check`'s workflows line: on, or off with the file that turned them off. None when `[workflows]` can't
/// be read: the check reports that with the other parts' errors.
fn workflows_line(resolved: &Resolved) -> Option<String> {
    match resolved.workflows.as_ref().ok()? {
        crate::config::Workflows::On { merge_queue: true } => Some("workflows: on".into()),
        crate::config::Workflows::On { merge_queue: false } => Some("workflows: on, merge queue off".into()),
        crate::config::Workflows::Off { path } => Some(format!("workflows: off ({})", path.display())),
    }
}

/// `piton config check`'s trust lines: whether the grants of the repository, and of each folder above that's in one, apply,
/// and which are left out of which file.
fn print_trust(paths: &Paths, resolved: &Resolved) {
    let Ok(workspace) = crate::launch::resolve_workspace(&resolved.workspace) else {
        return;
    };
    let trust = match crate::trust::read_state(&crate::trust::state_db(paths), &workspace, paths) {
        Ok(trust) => trust,
        Err(e) => return println!("trust: {} unknown ({e})", workspace.source().display()),
    };
    for decided in trust.decisions() {
        let source = decided.inputs.source.display();
        let allow = match decided.inputs.about.subject() {
            crate::config::TrustSubject::Repository => format!("piton trust allow {source}"),
            crate::config::TrustSubject::Folder => format!("piton trust allow --folder {source}"),
            crate::config::TrustSubject::Fnox => format!("piton trust allow --fnox {source}"),
        };
        let line = match &decided.state {
            crate::trust::TrustState::NothingToTrust => "nothing to trust".to_string(),
            crate::trust::TrustState::Trusted { .. } => "trusted".to_string(),
            crate::trust::TrustState::Declined { .. } => "declined: its grants are left out".to_string(),
            crate::trust::TrustState::NotCovered { why, .. } => match why {
                crate::trust::NotCovered::UnknownClone => {
                    "not shared: Piton didn't make this worker, so its source's grants are left out".to_string()
                }
                crate::trust::NotCovered::UnclearSettings { reason } => {
                    format!("unclear which repository its settings come from ({reason}): its grants are left out")
                }
            },
            crate::trust::TrustState::Needed { added, .. } => format!(
                "not decided ({} grant(s) to decide): the next launch asks; `{allow}` answers ahead",
                added.len()
            ),
        };
        println!("trust: {} {line}", decided.inputs.source.display());
    }
    for (file, grants) in &resolved.left_out {
        for grant in grants {
            println!("  untrusted  {grant}  ({})", file.display());
        }
    }
}

fn resolve(
    view: &View,
    paths: &Paths,
    workspace: Option<&Path>,
    runtime: SessionRuntime,
) -> Result<Resolved, ErrorBody> {
    let path = workspace
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let workspace =
        crate::launch::resolve_workspace(&path).map_err(|e| ErrorBody::Workspace { message: e.to_string() })?;
    // Inside a session: what its launch kept; outside: the user's recorded decision.
    let filter = crate::trust::workspace_filter(view, &workspace, paths);
    crate::config::resolve(&workspace, paths, runtime, &filter).map_err(|e| match e {
        ConfigError::Read { .. }
        | ConfigError::Invalid { .. }
        | ConfigError::NotInProjectConfig { .. }
        | ConfigError::ProjectOnly { .. }
        | ConfigError::GlobalOnly { .. }
        | ConfigError::LocalOnly { .. }
        | ConfigError::NotTheUsersOwn { .. }
        | ConfigError::GitNotRun(_)
        | ConfigError::Conflict { .. } => ErrorBody::Invalid { message: e.to_string() },
    })
}

/// `piton config validate`: `value` read and checked as `table`, and printed back as the file would hold it. Its errors
/// name the key; a key that isn't a table, or text that isn't JSON, is an error too.
fn validate(table: &str, value: &str) -> Result<serde_json::Value, String> {
    let value: serde_json::Value = serde_json::from_str(value).map_err(|e| format!("VALUE isn't JSON: {e}"))?;
    crate::config::validate_table(table, &value).map_err(|e| e.to_string())
}

struct SetRequest<'a> {
    key: &'a str,
    value: Option<&'a str>,
    changes: bool,
    workspace: Option<&'a Path>,
    global: bool,
    scope: Option<&'a str>,
    local: bool,
    unset: bool,
    dry_run: bool,
}

/// What `set --dry-run` prints: the file to write and its new content (`null` content: no change).
#[derive(Serialize)]
struct Planned {
    format: u32,
    path: PathBuf,
    content: Option<String>,
}

/// `piton config set`: one key of a level's `config.toml` or `config.local.toml`, written with its comments and layout
/// kept, and refused when the file would no longer be valid.
fn set(view: &View, paths: &Paths, request: &SetRequest) -> ExitCode {
    use crate::config::{ConfigFile, KeyChange, KeyPath, Sharing, WriteLevel};
    let invalid = |message: String| print_error(ErrorBody::Invalid { message });
    let level = match (request.scope, request.global) {
        (Some("host"), _) => WriteLevel::Host,
        (Some("client"), _) => WriteLevel::Client,
        (Some(other), _) => return invalid(format!("unknown --scope {other:?}: host or client")),
        (None, true) => WriteLevel::Global,
        (None, false) => {
            let path = request
                .workspace
                .map(Path::to_path_buf)
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_else(|| PathBuf::from("."));
            match crate::launch::resolve_workspace(&path) {
                Ok(workspace) => crate::trust::repository_level(view, workspace.source(), paths),
                Err(e) => return print_error(ErrorBody::Workspace { message: e.to_string() }),
            }
        }
    };
    let sharing = if request.local { Sharing::Local } else { Sharing::Shared };
    let target = ConfigFile { level, sharing };
    // Each change: a TOML dotted key (a part with dots or slashes quoted), and its JSON value (`None`: remove it).
    let key = |text: &str| KeyPath::parse(text);
    let changes: Vec<KeyChange> = match (request.changes, request.unset, request.value) {
        (true, false, None) => match serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(request.key) {
            Ok(map) => match KeyChange::from_changes(map) {
                Ok(changes) => changes,
                Err(e) => return invalid(e),
            },
            Err(e) => return invalid(format!("--changes: a JSON object of keys and values: {e}")),
        },
        (false, true, None) => match key(request.key) {
            Ok(key) => vec![KeyChange { key, value: None }],
            Err(e) => return invalid(e),
        },
        // JSON, or a bare string.
        (false, false, Some(text)) => match key(request.key) {
            Ok(key) => vec![KeyChange {
                key,
                value: Some(serde_json::from_str(text).unwrap_or_else(|_| serde_json::Value::String(text.to_string()))),
            }],
            Err(e) => return invalid(e),
        },
        (true, _, _) | (false, true, Some(_)) | (false, false, None) => {
            eprintln!("piton: give KEY VALUE, KEY --unset, or a JSON object with --changes");
            return ExitCode::from(1);
        }
    };
    if request.dry_run {
        let plan = match target.plan(paths, &changes) {
            Ok(plan) => plan,
            Err(e) => return invalid(e.to_string()),
        };
        let planned = Planned {
            format: RESOLVE_FORMAT,
            path: plan.path,
            content: plan.content,
        };
        println!("{}", serde_json::to_string(&planned).unwrap_or_default());
        return ExitCode::SUCCESS;
    }
    match target.write(paths, &changes) {
        Ok(added) => {
            if let Some(added) = added {
                eprintln!("{added}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => invalid(e.to_string()),
    }
}

fn print_error(body: ErrorBody) -> ExitCode {
    let output = ErrorOutput {
        format: RESOLVE_FORMAT,
        error: body,
    };
    println!("{}", serde_json::to_string(&output).unwrap_or_default());
    ExitCode::from(EXIT_INVALID)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Relation, Workspace};

    /// The JSON the pi package reads: the format version and the resolved fields at the top level.
    #[test]
    fn resolve_output_shape() {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        let repo = home.join("repo");
        std::fs::create_dir_all(repo.join(".piton")).unwrap();
        std::fs::write(
            repo.join(".piton/config.toml"),
            "[tools.permissions]\nallow = [\"read\"]\n[workflows.branches]\nformat = 1\n",
        )
        .unwrap();
        let paths = Paths {
            home: home.clone(),
            global: home.join(".config/piton"),
        };
        let workspace = Workspace {
            path: repo.clone(),
            checkout: repo.clone(),
            relation: Relation::Source,
        };
        let resolved = crate::config::resolve(
            &workspace,
            &paths,
            SessionRuntime::Sandbox,
            &crate::config::GrantFilter::All.into(),
        )
        .unwrap();
        let json = serde_json::to_value(Output {
            format: RESOLVE_FORMAT,
            resolved: &resolved,
        })
        .unwrap();
        assert_eq!(json["format"], RESOLVE_FORMAT);
        assert_eq!(json["runtime"], "sandbox");
        // Each part is `{ok}` or `{error: {message}}`.
        assert_eq!(json["tools"]["ok"]["permissions"]["merged"]["allow"][0], "read");
        // The default is filled in: the pi package has none of its own.
        assert_eq!(
            json["tools"]["ok"]["bash"]["timeout"],
            serde_json::json!({"kind": "after", "seconds": 600.0, "text": "10m"})
        );
        assert!(json.get("permissions").is_none());
        assert_eq!(
            resolved.part("tools").unwrap().unwrap()["permissions"]["merged"]["allow"][0],
            "read"
        );
        let absent = serde_json::json!({"state": "off", "reason": "absent"});
        assert_eq!(json["tracker"]["ok"], absent);
        assert_eq!(resolved.part("tracker").unwrap().unwrap(), absent);
        // Unset everywhere: workflows are on, and agents take turns to merge.
        assert_eq!(
            json["workflows"]["ok"],
            serde_json::json!({"state": "on", "merge_queue": true})
        );
        assert_eq!(workflows_line(&resolved).as_deref(), Some("workflows: on"));
        assert!(resolved.part("workflows.branches").unwrap().is_err());
        assert!(resolved.part("watch").is_none());
        assert!(
            json["workflows.branches"]["error"]["message"]
                .as_str()
                .unwrap()
                .contains("config.toml")
        );
        assert!(json["workflows.branches"].get("ok").is_none());
        assert!(json["watch"].as_array().unwrap().len() > 5);

        let error = serde_json::to_value(ErrorOutput {
            format: RESOLVE_FORMAT,
            error: ErrorBody::Invalid { message: "m".into() },
        })
        .unwrap();
        assert_eq!(error["error"]["kind"], "invalid");
        assert_eq!(error["error"]["message"], "m");
    }

    /// `piton config protected` answers from the session's description when the daemon set it (so pi routes a fnox
    /// file it alone knows), and from the workspace outside a session: its levels (even with a broken file in one) and
    /// pi's agent directory.
    #[test]
    fn protected_answers_from_the_session_or_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        let repo = home.join("repo");
        for d in [home.join(".config/piton"), repo.join(".piton"), home.join("agent")] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(home.join(".config/piton/config.toml"), "not toml [").unwrap();
        let paths = Paths {
            home: home.clone(),
            global: home.join(".config/piton"),
        };
        let workspace = Workspace {
            path: repo.clone(),
            checkout: repo.clone(),
            relation: Relation::Source,
        };
        let check = |session: Option<&crate::agent::Protected>, agent: Option<&str>, path: &Path| {
            protected_of(&workspace, &paths, session, agent)
                .unwrap()
                .check(path)
                .is_some()
        };
        let global = home.join(".config/piton/config.toml");
        assert!(check(None, None, &global));
        assert!(check(None, None, &home.join(".pi/agent/settings.json")));
        assert!(!check(None, None, &home.join("agent/settings.json")));
        assert!(check(None, Some("~/agent"), &home.join("agent/settings.json")));
        assert!(!check(None, None, &home.join(".pi/agent/auth.json")));
        assert!(check(None, None, &repo.join(".piton/config.toml")));
        assert!(!check(None, None, &repo.join("src/main.rs")));

        let fnox = home.join(".config/fnox/config.toml");
        let session = crate::agent::Protected::new(&crate::agent::ProtectedFacts {
            source: &repo,
            checkout: &repo,
            levels: &[],
            agent_dirs: &[],
            fnox_files: std::slice::from_ref(&fnox),
            global: &home.join(".config/piton"),
            home: &home,
            excluded: &[],
        });
        assert!(check(Some(&session), None, &fnox));
        assert!(
            !check(Some(&session), None, &global),
            "the session's description decides"
        );
    }
}
