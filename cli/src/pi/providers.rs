//! Which model a pi model pattern names, and which extension provides it: `providers.mjs`, run with pi's own SDK in the
//! workspace's launch (it runs the user's extension code, so it runs where the workspace's sessions do). A one-off pi
//! run then loads only that extension (`--no-extensions -e <file>`), so an extension provider such as `claude-code`
//! works and nothing else loads.
//!
//! Loading every extension takes seconds, so results are cached per pi installation, checkout, trust decision, and
//! pattern, until a file that decides them changes: pi's settings, packages, extensions, and `models.json` in the agent
//! directory, and the project's `.pi/settings.json` and `.pi/extensions/`.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::lookup::{self, Script, ScriptError};
use crate::launch::oneoff;

pub(super) const SCRIPT: &str = include_str!("../../../pi/extensions/__lib/providers.mjs");

/// The model a pattern names, and the extension that provides it (`None`: built into pi, or from `models.json`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Found {
    /// Resolved provider and id (including any thinking suffix), passed as separate arguments.
    pub model: super::models::ModelRef,
    pub extension: Option<PathBuf>,
}

/// Why a pattern resolves to no model.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LookupError {
    /// pi knows no model for the pattern; `message` is pi's.
    #[error("{message}")]
    UnknownModel { pattern: Option<String>, message: String },
    /// No pattern, and pi's settings name no default model.
    #[error("pi has no default model: set one in pi, or select a title model in sessions.defaults.models")]
    NoDefaultModel,
    /// The lookup itself failed.
    #[error("finding the model's provider failed: {0}")]
    Script(#[from] ScriptError),
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Reply {
    Found {
        model: super::models::ModelRef,
        extension: Option<PathBuf>,
    },
    UnknownModel {
        message: String,
    },
    NoDefaultModel,
}

/// What a lookup is for: the same inputs give the same answer while the watched files don't change. The runtime is part
/// of it: an extension may load differently in the sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub package: PathBuf,
    pub checkout: PathBuf,
    pub agent_dir: PathBuf,
    pub runtime: crate::launch::SessionRuntime,
    pub project_trusted: bool,
    pub pattern: Option<String>,
}

/// The files whose change can change a lookup: pi's agent directory's settings, models, packages, and extensions, and
/// the project's pi settings and extensions.
pub fn watched(agent_dir: &Path, checkout: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = ["settings.json", "models.json", "npm", "git", "extensions"]
        .iter()
        .map(|name| agent_dir.join(name))
        .collect();
    files.extend([checkout.join(".pi/settings.json"), checkout.join(".pi/extensions")]);
    files
}

/// Lookups, each kept while its watched files are as they were: only an answer [`kept`].
pub type Cache = lookup::Cache<Key, Result<Found, LookupError>>;

/// Whether an answer holds for later lookups: a model's, or pi's own refusal. A failed lookup is tried again next time.
pub fn kept(answer: &Result<Found, LookupError>) -> bool {
    match answer {
        Ok(_) | Err(LookupError::UnknownModel { .. } | LookupError::NoDefaultModel) => true,
        Err(LookupError::Script(_)) => false,
    }
}

/// Runs the lookup in `launch`, in `checkout`, for `key`.
pub async fn lookup(
    launch: &oneoff::Launch,
    tokens: &std::sync::Arc<crate::agent::Tokens>,
    pi_command: &str,
    key: &Key,
) -> Result<Found, LookupError> {
    probe(
        launch,
        tokens,
        pi_command,
        &key.package,
        &key.checkout,
        key.project_trusted,
        Request::Title(key.pattern.as_deref()),
    )
    .await
}

pub async fn main_model(
    launch: &oneoff::Launch,
    tokens: &std::sync::Arc<crate::agent::Tokens>,
    workspace: &Path,
    project_trusted: bool,
    args: &[String],
    pattern: &str,
) -> Result<super::models::ModelRef, LookupError> {
    let command = &args[0];
    let package = lookup::package(command, launch.env())?;
    let request = Request::Main {
        pattern,
        args: &args[1..],
    };
    Ok(
        probe(launch, tokens, command, &package, workspace, project_trusted, request)
            .await?
            .model,
    )
}

enum Request<'a> {
    Title(Option<&'a str>),
    Main { pattern: &'a str, args: &'a [String] },
}

async fn probe(
    launch: &oneoff::Launch,
    tokens: &std::sync::Arc<crate::agent::Tokens>,
    pi_command: &str,
    package: &Path,
    workspace: &Path,
    project_trusted: bool,
    request: Request<'_>,
) -> Result<Found, LookupError> {
    let (purpose, pattern, input) = match request {
        Request::Title(pattern) => ("title", pattern, String::new()),
        Request::Main { pattern, args } => (
            "main",
            Some(pattern),
            serde_json::to_string(args).expect("pi arguments are strings"),
        ),
    };
    let script = Script {
        source: SCRIPT,
        args: std::iter::once(purpose).chain(pattern).map(str::to_owned).collect(),
        input,
    };
    let out = lookup::run_script(launch, tokens, pi_command, package, workspace, project_trusted, script).await?;
    parse(&out, pattern)
}

/// The line before the answer: anything above it is what extensions printed while they loaded.
const MARKER: &str = "__PITON_PROVIDERS__";

fn parse(stdout: &str, pattern: Option<&str>) -> Result<Found, LookupError> {
    let reply: Reply = lookup::answer(stdout, MARKER)?;
    match reply {
        Reply::Found { model, extension } => Ok(Found { model, extension }),
        Reply::UnknownModel { message } => Err(LookupError::UnknownModel {
            pattern: pattern.map(str::to_string),
            message,
        }),
        Reply::NoDefaultModel => Err(LookupError::NoDefaultModel),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_parse() {
        let answer = |json: &str| format!("extension noise\n{MARKER}\n{json}\n");
        assert_eq!(
            parse(
                &answer(
                    r#"{"kind":"found","model":{"provider":"claude-code","id":"haiku"},"extension":"/e/index.ts"}"#
                ),
                Some("x")
            ),
            Ok(Found {
                model: crate::pi::models::ModelRef::new("claude-code", "haiku"),
                extension: Some("/e/index.ts".into())
            })
        );
        assert_eq!(
            parse(
                &answer(r#"{"kind":"found","model":{"provider":"openai","id":"gpt"},"extension":null}"#),
                None
            )
            .unwrap()
            .extension,
            None
        );
        assert!(matches!(
            parse(&answer(r#"{"kind":"unknown_model","message":"no"}"#), Some("nope/nope")),
            Err(LookupError::UnknownModel { pattern: Some(p), .. }) if p == "nope/nope"
        ));
        assert_eq!(
            parse(&answer(r#"{"kind":"no_default_model"}"#), None),
            Err(LookupError::NoDefaultModel)
        );
        assert!(matches!(parse("garbage", None), Err(LookupError::Script(_))));
    }

    /// The real pi on this machine, when one is installed, with a scratch agent directory whose settings load the faux
    /// extension: the faux provider maps to that file, a built-in model to none, the default model to faux, and an
    /// unknown pattern fails typed. Skipped where pi or node isn't on PATH.
    #[tokio::test]
    async fn looks_up_the_installed_pi() {
        let path = std::env::var("PATH").unwrap_or_default();
        if !path.split(':').any(|d| Path::new(d).join("pi").is_file()) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let agent = dir.path().join("agent");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let faux =
            std::fs::canonicalize(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/faux-extension.ts")).unwrap();
        std::fs::write(
            agent.join("settings.json"),
            serde_json::json!({
                "extensions": [faux],
                "defaultProvider": "faux",
                "defaultModel": "faux-1",
            })
            .to_string(),
        )
        .unwrap();
        let mut env: crate::launch::Env = std::env::vars().collect();
        env.insert("PI_CODING_AGENT_DIR".into(), agent.to_string_lossy().into_owned());
        env.insert("PI_OFFLINE".into(), "1".into());
        let Ok(package) = lookup::package("pi", &env) else {
            return;
        };
        let launch = oneoff::Launch::new(
            &crate::project::place::CheckoutPlace::at(&repo).unwrap(),
            &crate::trust::WorkspaceTrust::nothing(),
            &crate::config::DaemonConfig::for_tests(),
            &crate::launch::Prepared::Host {
                env,
                origins: Default::default(),
                proxy: None,
                fnox_files: Vec::new(),
            },
            &Default::default(),
        )
        .unwrap();
        let tokens = std::sync::Arc::new(crate::agent::Tokens::default());
        let look = |pattern: Option<&str>| Key {
            package: package.clone(),
            checkout: repo.clone(),
            agent_dir: agent.clone(),
            runtime: crate::launch::SessionRuntime::Host,
            project_trusted: false,
            pattern: pattern.map(str::to_string),
        };
        let found = lookup(&launch, &tokens, "pi", &look(Some("faux/faux-1")))
            .await
            .unwrap();
        assert_eq!(found.model.pattern(), "faux/faux-1");
        assert_eq!(found.extension.as_deref(), Some(faux.as_path()));
        let default = lookup(&launch, &tokens, "pi", &look(None)).await.unwrap();
        assert_eq!(default, found);
        let builtin = lookup(&launch, &tokens, "pi", &look(Some("openai/gpt-4o")))
            .await
            .unwrap();
        assert_eq!(builtin.extension, None);
        assert!(matches!(
            lookup(&launch, &tokens, "pi", &look(Some("nope/nope"))).await,
            Err(LookupError::UnknownModel { .. })
        ));
    }

    /// A new models.json (a provider the user just added) asks again; a failed lookup isn't kept.
    #[test]
    fn a_lookup_follows_its_files() {
        let dir = tempfile::tempdir().unwrap();
        let agent = dir.path().join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let key = Key {
            package: "/pi".into(),
            checkout: dir.path().join("repo"),
            agent_dir: agent.clone(),
            runtime: crate::launch::SessionRuntime::Sandbox,
            project_trusted: false,
            pattern: Some("p".into()),
        };
        let cache = Cache::default();
        let found = Ok(Found {
            model: crate::pi::models::ModelRef::new("a", "b"),
            extension: None,
        });
        cache.put(key.clone(), watched(&agent, &key.checkout), &found);
        assert_eq!(cache.get(&key), Some(found.clone()));
        let host = Key {
            runtime: crate::launch::SessionRuntime::Host,
            ..key.clone()
        };
        assert_eq!(cache.get(&host), None, "a sandboxed lookup isn't a host one");
        std::fs::write(agent.join("models.json"), "{}").unwrap();
        assert_eq!(cache.get(&key), None);

        assert!(kept(&found) && kept(&Err(LookupError::NoDefaultModel)));
        assert!(!kept(&Err(ScriptError::failed("x").into())));
    }
}
