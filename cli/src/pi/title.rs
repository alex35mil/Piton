//! A session's title from its first prompt: a one-off `pi --print` in the workspace's launch, with the chosen title model (unset: pi's default) and only the extension that provides it. No session file, tools, skills, context
//! files, prompt templates, or themes; the prompt goes on stdin, so pi never expands `@file` in it. A failure or timeout
//! is a typed error the caller shows; there's no fallback title.

use std::time::Duration;

use super::{
    lookup,
    providers::{self, Found, Key, LookupError},
};
use crate::{
    launch::{self, SessionRuntime, oneoff},
    project::place::CheckoutPlace,
};

/// What a title run needs from the daemon.
pub struct Context<'a> {
    pub config: &'a crate::config::DaemonConfig,
    pub integrations: &'a crate::integrations::Integrations,
    /// The daemon's base environment: what a launch's environment starts from.
    pub base_env: &'a launch::Env,
    pub tokens: &'a std::sync::Arc<crate::agent::Tokens>,
    pub providers: &'a providers::Cache,
}

/// The title for `prompt` in `workspace`'s launch in `runtime`, with its selected title model, within [`TIMEOUT`]
/// (preparing the launch, looking up the provider, and pi's answer together) and what the lookup and pi may wait for fnox
/// to read secrets. `trust` reads the user's decision for
/// the workspace's repository: the run gets the grants and project trust a session there would.
pub async fn for_workspace(
    context: &Context<'_>,
    workspace: &CheckoutPlace,
    runtime: SessionRuntime,
    trust: &Trust<'_>,
    prompt: &str,
    pattern: Option<&str>,
) -> Result<Title, TitleError> {
    // One deadline for the whole title; the children of a run that's dropped are killed with it.
    let limit = TIMEOUT + context.integrations.fnox_waits(2);
    tokio::time::timeout(limit, within(context, workspace, runtime, trust, prompt, pattern))
        .await
        .unwrap_or(Err(TitleError::TimedOut { after: limit }))
}

/// Reads the user's trust decision for a workspace's repository.
pub type Trust<'a> =
    dyn Fn(&crate::project::Workspace) -> Result<crate::trust::WorkspaceTrust, launch::LaunchError> + Send + Sync + 'a;

async fn within(
    context: &Context<'_>,
    workspace: &CheckoutPlace,
    runtime: SessionRuntime,
    trust: &Trust<'_>,
    prompt: &str,
    pattern: Option<&str>,
) -> Result<Title, TitleError> {
    let config = context.config;
    match runtime {
        SessionRuntime::Sandbox => launch::check_workspace_links(workspace.checkout())?,
        SessionRuntime::Host => {}
    }
    let place = workspace;
    let workspace = place.workspace();
    let state = trust(&workspace)?;
    let filter = state.filter();
    let launch_config = launch::resolve_config(config, &workspace, &filter)?;
    let pattern = pattern.map(str::to_owned);
    let prepared = launch::prepare(
        config,
        context.integrations,
        &launch_config,
        context.base_env,
        &workspace.path,
        runtime,
    )
    .await?;
    let run = oneoff::Launch::new(place, config, &prepared, &launch_config.mcp_hosts);
    let pi = &config.pi.command;
    let pi_program = pi.first().map(String::as_str).unwrap_or("pi");
    let project_trusted = state.pi_trusts();
    let agent_dir = launch::sandbox::agent_dir(
        run.env()
            .get("PI_CODING_AGENT_DIR")
            .filter(|v| !v.is_empty())
            .map(String::as_str),
        &config.paths.home,
        &workspace.path,
    );
    let key = Key {
        package: lookup::package(pi_program, run.env()).map_err(LookupError::from)?,
        checkout: workspace.checkout.clone(),
        agent_dir: agent_dir.clone(),
        runtime,
        project_trusted,
        pattern,
    };
    let found = match context.providers.get(&key) {
        Some(found) => found,
        None => {
            let started = std::time::Instant::now();
            let found = providers::lookup(&run, context.tokens, pi_program, &key).await;
            crate::debug!("title: provider lookup in {}ms", started.elapsed().as_millis());
            if providers::kept(&found) {
                let watched = providers::watched(&agent_dir, &workspace.checkout);
                context.providers.put(key, watched, &found);
            }
            found
        }
    }?;
    generate(
        &run,
        context.tokens,
        pi,
        &found,
        project_trusted,
        &workspace.path,
        prompt,
    )
    .await
}

/// How long pi may take to answer.
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// What the model is told to do.
pub const INSTRUCTIONS: &str = "You write titles. Reply with only a short title for the request the user sends: at \
                                most 6 words, in the request's language. No quotes, no trailing punctuation, nothing \
                                else.";

/// A session's title: one line, never empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Title(String);

impl Title {
    /// A title the daemon gives without a model (a prompt with nothing to title).
    pub fn named(title: &str) -> Self {
        Title(title.to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why no title was made.
#[derive(Debug, thiserror::Error)]
pub enum TitleError {
    /// The workspace's launch couldn't be prepared or started.
    #[error(transparent)]
    Launch(#[from] crate::launch::LaunchError),
    /// The model couldn't be found, or its provider's extension couldn't be looked up.
    #[error(transparent)]
    Lookup(#[from] LookupError),
    /// pi exited with an error; `stderr` is its last lines.
    #[error("pi failed ({status}): {stderr}")]
    Failed { status: String, stderr: String },
    /// pi answered with nothing usable.
    #[error("pi returned no title")]
    Empty,
    #[error("pi didn't answer within {}s", after.as_secs())]
    TimedOut { after: Duration },
}

/// The pi command line for a title with `found`'s model: `pi` (and its leading arguments, from `[pi] command`), with
/// project trust as the user decided.
pub fn command_line(pi: &[String], found: &Found, project_trusted: bool) -> Vec<String> {
    let mut argv = pi.to_vec();
    argv.extend(
        [
            "--print",
            "--no-session",
            "--no-tools",
            "--no-extensions",
            "--no-skills",
            "--no-context-files",
            "--no-prompt-templates",
            "--no-themes",
        ]
        .map(String::from),
    );
    if let Some(extension) = &found.extension {
        argv.push("--extension".into());
        argv.push(extension.to_string_lossy().into_owned());
    }
    argv.push(crate::launch::approve_flag(project_trusted).into());
    argv.extend([
        "--system-prompt".into(),
        INSTRUCTIONS.into(),
        "--provider".into(),
        found.model.provider.clone(),
        "--model".into(),
        found.model.id.clone(),
    ]);
    argv
}

/// The title in pi's answer: its first non-empty line, without surrounding quotes or trailing punctuation.
pub fn clean(answer: &str) -> Option<Title> {
    const QUOTES: &[char] = &['"', '\'', '`', '“', '”', '‘', '’', '«', '»', '*'];
    const TRAILING: &[char] = &['.', '!', '?', ',', ';', ':', '。', '！', '？'];
    let unquote = |s: &str| {
        s.trim_matches(|c: char| QUOTES.contains(&c) || c.is_whitespace())
            .trim_end_matches(|c: char| TRAILING.contains(&c) || c.is_whitespace())
            .trim_matches(|c: char| QUOTES.contains(&c) || c.is_whitespace())
            .to_string()
    };
    let line = unquote(answer.lines().map(str::trim).find(|l| !l.is_empty())?);
    let title = match line.strip_prefix("Title:") {
        Some(rest) => unquote(rest),
        None => line,
    };
    (!title.is_empty()).then_some(Title(title))
}

/// The title for `prompt`, run in `launch` in `workspace` with `found`'s model.
pub async fn generate(
    launch: &oneoff::Launch,
    tokens: &std::sync::Arc<crate::agent::Tokens>,
    pi: &[String],
    found: &Found,
    project_trusted: bool,
    workspace: &std::path::Path,
    prompt: &str,
) -> Result<Title, TitleError> {
    let argv = command_line(pi, found, project_trusted);
    let out = match launch.run(tokens, argv, workspace, prompt, TIMEOUT).await {
        Ok(out) => out,
        Err(oneoff::RunError::Launch(e)) => return Err(TitleError::Launch(e)),
        Err(oneoff::RunError::TimedOut { after }) => return Err(TitleError::TimedOut { after }),
    };
    if !out.status.success() {
        let lines: Vec<&str> = out.stderr.lines().filter(|l| !l.trim().is_empty()).collect();
        let tail = lines[lines.len().saturating_sub(3)..].join("\n");
        return Err(TitleError::Failed {
            status: out.status.to_string(),
            stderr: tail,
        });
    }
    clean(&out.stdout).ok_or(TitleError::Empty)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_cleaned() {
        let t = |s: &str| clean(s).map(|t| t.0);
        assert_eq!(t("Add dark mode toggle\n").as_deref(), Some("Add dark mode toggle"));
        assert_eq!(t("\n  \"Fix login bug.\"  \n").as_deref(), Some("Fix login bug"));
        assert_eq!(t("Title: **Refactor auth**").as_deref(), Some("Refactor auth"));
        assert_eq!(t("\"Title: Fix it.\"").as_deref(), Some("Fix it"));
        assert_eq!(t("«Настройки темы»!").as_deref(), Some("Настройки темы"));
        assert_eq!(t("First\nSecond").as_deref(), Some("First"));
        assert_eq!(t("v2.0 release notes").as_deref(), Some("v2.0 release notes"));
        assert_eq!(t("  \n\"\"\n"), None);
        assert_eq!(t(""), None);
    }

    /// A host launch whose `pi` is a script: `answer` is its body after reading stdin into `$prompt`.
    fn fake(answer: &str) -> (tempfile::TempDir, oneoff::Launch) {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("pi");
        std::fs::write(&bin, format!("#!/bin/sh\nprompt=$(cat)\n{answer}\n")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let env: crate::launch::Env = [
            ("PATH".to_string(), format!("{}:/usr/bin:/bin", dir.path().display())),
            ("HOME".to_string(), dir.path().display().to_string()),
        ]
        .into();
        let launch = oneoff::Launch::new(
            &CheckoutPlace::at(dir.path()).unwrap(),
            &crate::config::DaemonConfig::for_tests(),
            &crate::launch::Prepared::Host {
                env,
                origins: Default::default(),
                proxy: None,
                fnox_files: Vec::new(),
            },
            &Default::default(),
        );
        (dir, launch)
    }

    async fn title_from(answer: &str, timeout: Duration) -> Result<Title, TitleError> {
        let (dir, launch) = fake(answer);
        let found = Found {
            model: crate::pi::models::ModelRef::new("faux", "faux-1"),
            extension: None,
        };
        let tokens = std::sync::Arc::new(crate::agent::Tokens::default());
        let argv = command_line(&["pi".into()], &found, false);
        let out = launch
            .run(&tokens, argv, dir.path(), "add a dark mode toggle", timeout)
            .await;
        match out {
            Ok(out) if out.status.success() => clean(&out.stdout).ok_or(TitleError::Empty),
            Ok(out) => Err(TitleError::Failed {
                status: out.status.to_string(),
                stderr: out.stderr,
            }),
            Err(oneoff::RunError::TimedOut { after }) => Err(TitleError::TimedOut { after }),
            Err(oneoff::RunError::Launch(e)) => Err(TitleError::Launch(e)),
        }
    }

    /// The prompt reaches pi on stdin, and its answer, failure, silence, or hang become the title or a typed error.
    #[tokio::test]
    async fn one_off_runs_end_in_a_title_or_a_typed_error() {
        let long = Duration::from_secs(10);
        let echoed = title_from(r#"printf '"Title: %s."\n' "$prompt""#, long).await.unwrap();
        assert_eq!(echoed.as_str(), "add a dark mode toggle");
        let failed = title_from("echo 'Model not found' >&2; exit 1", long).await;
        assert!(
            matches!(&failed, Err(TitleError::Failed { stderr, .. }) if stderr.contains("Model not found")),
            "{failed:?}"
        );
        assert!(matches!(title_from("echo", long).await, Err(TitleError::Empty)));
        let started = std::time::Instant::now();
        let hung = title_from("sleep 30", Duration::from_millis(300)).await;
        assert!(matches!(hung, Err(TitleError::TimedOut { .. })), "{hung:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// A real title, from a host shell: this user's pi, in `PITON_TITLE_WORKSPACE` (a real project, so its environment
    /// is a session's there; else a scratch repository) with the daemon's environment and the chosen title model, on the host and in the sandbox (through the built `piton` in `PITON_TEST_HELPER`, the sandbox helper).
    /// A scratch repository takes the model from `PITON_TITLE_MODEL`. With fnox when it's used, as a launch is; the
    /// state folder is a scratch one, so the helper's report to the agent socket fails harmlessly (only a filtered
    /// network's gate needs it) and the running daemon is never touched.
    /// `PITON_TEST_HELPER=target/debug/piton PITON_TITLE_WORKSPACE=<project> cargo test -- --ignored real_title
    /// --nocapture` from a host shell.
    #[tokio::test]
    #[ignore = "host only: runs the user's pi and model"]
    async fn real_title() {
        let dir = tempfile::tempdir().unwrap();
        let repo = match std::env::var_os("PITON_TITLE_WORKSPACE") {
            Some(workspace) => std::path::PathBuf::from(workspace),
            None => {
                let repo = std::fs::canonicalize(dir.path()).unwrap().join("repo");
                std::fs::create_dir_all(repo.join(".piton")).unwrap();
                assert!(
                    std::process::Command::new("git")
                        .args(["init", "-q"])
                        .arg(&repo)
                        .status()
                        .unwrap()
                        .success()
                );
                repo
            }
        };
        let mut config = crate::config::DaemonConfig::for_tests();
        config.socket = dir.path().join("state/piton.sock");
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let base_env = crate::launch::login_shell_env()
            .await
            .expect("the login shell's environment");
        let integrations = crate::integrations::Integrations::resolve(&config, &base_env);
        let tokens = std::sync::Arc::new(crate::agent::Tokens::default());
        let cache = providers::Cache::default();
        let context = Context {
            config: &config,
            integrations: &integrations,
            base_env: &base_env,
            tokens: &tokens,
            providers: &cache,
        };
        let trust = |_: &crate::project::Workspace| Ok(crate::trust::WorkspaceTrust::nothing());
        let runtimes = match std::env::var_os("PITON_TEST_HELPER") {
            Some(_) => vec![SessionRuntime::Host, SessionRuntime::Sandbox],
            None => vec![SessionRuntime::Host],
        };
        for runtime in runtimes {
            let started = std::time::Instant::now();
            let title = for_workspace(
                &context,
                &CheckoutPlace::at(&repo).unwrap(),
                runtime,
                &trust,
                "add a dark mode toggle to the settings screen",
                std::env::var("PITON_TITLE_MODEL").ok().as_deref(),
            )
            .await
            .unwrap_or_else(|e| panic!("{runtime:?}: {e}"));
            eprintln!(
                "{runtime:?}: {:?} in {}ms",
                title.as_str(),
                started.elapsed().as_millis()
            );
            assert!(!title.as_str().is_empty());
            // Again: the provider lookup is cached now, so this is the launch and pi's answer alone.
            let started = std::time::Instant::now();
            for_workspace(
                &context,
                &CheckoutPlace::at(&repo).unwrap(),
                runtime,
                &trust,
                "fix the login redirect loop",
                std::env::var("PITON_TITLE_MODEL").ok().as_deref(),
            )
            .await
            .unwrap_or_else(|e| panic!("{runtime:?}, cached: {e}"));
            eprintln!("{runtime:?}, cached: {}ms", started.elapsed().as_millis());
        }
    }

    #[test]
    fn the_command_loads_only_the_provider_s_extension() {
        let found = Found {
            model: crate::pi::models::ModelRef::new("claude-code", "claude-haiku-4-5"),
            extension: Some("/x/pi-claude-code/src/index.ts".into()),
        };
        let argv = command_line(&["pi".into()], &found, false);
        let at = |flag: &str| argv.iter().position(|a| a == flag).unwrap();
        assert_eq!(argv[0], "pi");
        assert!(at("--no-extensions") < at("--extension"));
        assert_eq!(argv[at("--extension") + 1], "/x/pi-claude-code/src/index.ts");
        assert_eq!(argv[at("--provider") + 1], "claude-code");
        assert_eq!(argv[at("--model") + 1], "claude-haiku-4-5");
        assert!(argv.contains(&"--no-approve".to_string()));
        assert!(argv.contains(&"--no-session".to_string()) && argv.contains(&"--no-tools".to_string()));

        let builtin = Found {
            model: crate::pi::models::ModelRef::new("openai", "gpt"),
            extension: None,
        };
        let argv = command_line(&["/opt/pi".into(), "--offline".into()], &builtin, true);
        assert!(!argv.contains(&"--extension".to_string()));
        assert!(argv.contains(&"--approve".to_string()));
        assert_eq!(&argv[..2], ["/opt/pi", "--offline"]);
    }
}
