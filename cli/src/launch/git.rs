//! The daemon's Git on a checkout (a new worker's reset, a source's fast-forward, the checkout's end of a transfer): inside
//! the sandbox a launch there gets, hooks on, without the user's Git logins. The Git that signs in runs in the project's
//! depot instead (`project/depot`). See `project/update.rs`.

use std::{path::Path, process::Command, time::Duration};

use super::{
    ClaudeSockets, Env, GitLoginsIn, LaunchError,
    env::{Origin, ToolSource},
    helper, prepare_sandbox, resolve_config, resolve_program,
    sandbox::{Access, Containment, GitLogins, Policy, contained, containment},
};
use crate::{
    agent::canonical_target,
    config::{DaemonConfig, KeptGrants},
    processes::{
        open_files::explain,
        quiet::{self, RunError},
    },
    project::{
        Workspace,
        depot::{CloneEnd, Login, Reachable, for_the_project, with_the_tools},
        remote::CommandFailure,
        update::{Fed, GitRunner},
    },
    trust::WorkspaceTrust,
};

/// Git for one checkout, with the user's Git logins closed to it and to everything the project has run there, its
/// environment tools included.
pub struct CheckoutGit {
    /// pi's environment for a sandboxed launch in the checkout, without a login.
    env: Env,
    policy: Policy,
    containment: Containment,
    helper: std::path::PathBuf,
    /// The source's trust decision its sandbox was made under. None when it couldn't be read: nothing of it was granted.
    trust: Option<WorkspaceTrust>,
    /// A filtered network's gate for what Git runs there, while this lives: the policy's entries decide, with nobody to ask.
    _gate: Option<crate::launch::sandbox::network::Gate>,
}

/// The policy a launch in `workspace` starts from, before the project's own tools ran: what an agent there may write.
pub fn policy_before_tools(
    config: &DaemonConfig,
    base: &Env,
    workspace: &Workspace,
    filter: &crate::config::KeptGrants,
) -> Result<Policy, LaunchError> {
    let resolved = resolve_config(config, workspace, filter)?;
    let env = super::env::SandboxEnv::daemon(base);
    let fnox = super::FnoxClosed::default();
    super::sandbox_policy(config, &resolved, base, &env, &workspace.checkout, &fnox, None).map(|r| r.policy)
}

impl CheckoutGit {
    /// Git there before the project's tools ran: for asking whether a login is in reach before anything of the project is.
    pub fn before_tools(
        config: &DaemonConfig,
        base: &Env,
        workspace: &Workspace,
        trust: Option<WorkspaceTrust>,
        login: &Login,
    ) -> Result<Self, LaunchError> {
        let filter = trust.as_ref().map_or_else(KeptGrants::none, WorkspaceTrust::filter);
        let policy = policy_before_tools(config, base, workspace, &filter)?;
        let logins = GitLogins::of(&config.paths.home, &[base], &login.sockets, &login.files);
        Ok(Self {
            env: for_the_project(base, login),
            policy: logins.close(&policy),
            containment: containment(),
            helper: helper()?,
            trust,
            _gate: None,
        })
    }

    /// Resolves the sandbox of a launch in `workspace` (a source checkout or a worker of one), as [`prepare_sandbox`]
    /// does for pi (environment tools included), with `login` and the usual places of a Git login closed from the start.
    /// `trust` is the source's trust decision.
    pub async fn for_workspace(
        config: &DaemonConfig,
        tools: &crate::integrations::Integrations,
        base: &Env,
        workspace: &Workspace,
        trust: Option<WorkspaceTrust>,
        login: &Login,
    ) -> Result<Self, LaunchError> {
        let filter = &trust.as_ref().map_or_else(KeptGrants::none, WorkspaceTrust::filter);
        let checkout = workspace.checkout.as_path();
        let resolved = resolve_config(config, workspace, filter)?;
        let home = &config.paths.home;
        let logins = GitLogins::of(home, &[base], &login.sockets, &login.files);
        let closed = GitLoginsIn::Closed { logins: &logins, login };
        // A credential proxy that applies here is checked against this sandbox too (no keychain, no writable fnox
        // files), so the user's hooks don't run where launches are refused. Git itself doesn't run behind the proxy.
        let sandboxed = prepare_sandbox(config, tools, &resolved, base, checkout, ClaudeSockets::None, closed).await?;
        // The project's tools may name other places (`XDG_CONFIG_HOME`).
        let logins = GitLogins::of(home, &[base, &sandboxed.env], &login.sockets, &login.files);
        // A command's policy: the hooks are code the agent can write, so pi's credentials stay closed to them.
        let mut policy = logins.close(&sandboxed.commands.session);
        let gate = gate_for(&mut policy, config, checkout)?;
        let set_by_tools = |name: &str| match sandboxed.origins.get(name) {
            Some(Origin::Tool { source, .. }) => match source {
                // The user's own file, outside the checkout, may hold a login.
                ToolSource::File(file) => canonical_target(file).starts_with(checkout),
                // What the tool sets itself: `PATH`, and where its programs are.
                ToolSource::Unknown => true,
            },
            Some(Origin::Daemon) | None => false,
        };
        let mut tools = sandboxed.env.clone();
        tools.retain(|name, _| set_by_tools(name));
        Ok(Self {
            env: with_the_tools(for_the_project(base, login), &tools, login),
            policy,
            containment: containment(),
            helper: helper()?,
            trust,
            _gate: gate,
        })
    }

    /// Whether what runs here may write `path`.
    pub fn writable(&self, path: &Path) -> bool {
        self.policy.decide(path, Access::Write).allowed
    }

    /// Refuses when the user's credential helper gives `login` here too. Blocking: the helper.
    pub fn check_login(&self, login: &Login) -> Result<(), Reachable> {
        login.check_closed(&|program, args, env| {
            let args = args.iter().map(std::ffi::OsString::from).collect();
            self.start(program.to_string_lossy().into_owned(), args, env)
        })
    }
}

/// A gate for Git under a filtered network: the policy's `[sandbox.network.connections]` entries decide; a host they
/// don't list is refused and logged (no session to ask). Git doesn't run behind fnox, so the gate dials directly.
fn gate_for(
    policy: &mut Policy,
    config: &DaemonConfig,
    checkout: &Path,
) -> Result<Option<crate::launch::sandbox::network::Gate>, LaunchError> {
    use crate::launch::sandbox::{Gate, Network};
    match &policy.network {
        Network::Open { .. } | Network::Direct { .. } => return Ok(None),
        Network::Filtered { .. } => {}
    }
    let decider = policy.clone();
    let checkout = checkout.to_path_buf();
    let decide: crate::launch::sandbox::network::Decide = std::sync::Arc::new(move |_user, to| {
        let verdict = match decider.decide_network(&to).allowed {
            true => crate::launch::sandbox::network::Verdict::Allow {
                literal: to.host.parse::<std::net::IpAddr>().is_ok(),
            },
            false => {
                crate::log!(
                    "git in {}: the network gate refused {to} (no entry in [sandbox.network.connections] allows it)",
                    checkout.display()
                );
                crate::launch::sandbox::network::Verdict::Deny {
                    reason: format!(
                        "Piton's sandbox refused {to}: no entry in [sandbox.network.connections] allows it"
                    ),
                }
            }
        };
        Box::pin(async move { verdict })
    });
    let (refused, _) = tokio::sync::mpsc::unbounded_channel();
    let gate = crate::launch::sandbox::network::Gate::start(
        decide,
        Some(crate::launch::sandbox::network::Route::Direct),
        refused,
    )
    .map_err(|source| LaunchError::Spawn {
        program: "the network gate".into(),
        source,
    })?;
    let (user, credential) = gate.issue("git");
    if let Network::Filtered { gate: slot, .. } = &mut policy.network {
        *slot = Gate::Listening {
            port: gate.port,
            user,
            credential,
            ssh: crate::launch::sandbox::network::ssh::ensure(&config.state_dir()),
        };
    }
    Ok(Some(gate))
}

impl CheckoutGit {
    /// `git <args>` in `checkout`, inside the sandbox.
    fn command(&self, checkout: &Path, args: &[&str]) -> Result<Command, String> {
        let program = resolve_program("git", &self.env);
        let mut git_args: Vec<std::ffi::OsString> = vec!["-C".into(), checkout.as_os_str().to_os_string()];
        git_args.extend(args.iter().map(std::ffi::OsString::from));
        self.start(program, git_args, &self.env)
    }

    /// `program` inside the sandbox, with the environment `env` alone.
    fn start(&self, program: String, args: Vec<std::ffi::OsString>, env: &Env) -> Result<Command, String> {
        let call = contained(&self.helper, &self.policy, self.containment, program, args, env)?;
        let mut command = crate::processes::command(&call.program);
        command
            .args(&call.args)
            .env_clear()
            .envs(&call.env)
            // Never wait on a prompt nobody sees: a credential request fails instead.
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(std::process::Stdio::null());
        Ok(command)
    }
}

impl GitRunner for CheckoutGit {
    fn sandboxed(&self, checkout: &Path, args: &[&str]) -> Result<String, String> {
        let out = self
            .command(checkout, args)?
            .output()
            .map_err(|e| format!("can't run git: {}", explain(&e)))?;
        result(out.status, &out.stdout, &out.stderr)
    }

    fn fed(&self, checkout: &Path, args: &[&str], fed: Fed) -> Result<String, String> {
        let mut command = self.command(checkout, args)?;
        fed.to(&mut command);
        let out =
            crate::processes::output::given(&mut command).map_err(|e| format!("can't run git: {}", explain(&e)))?;
        result(out.status, &out.stdout, &out.stderr)
    }

    fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
        let program = resolve_program("git", &self.env);
        let args = vec![service.into()];
        let call = contained(&self.helper, &self.policy, self.containment, program, args, &self.env)?;
        // The depot's own settings are for the Git that starts this, not for the checkout's.
        let mut words: Vec<String> = vec!["/usr/bin/env".into()];
        for name in crate::project::depot::OWN_VARIABLES {
            words.extend(["-u".into(), name.into()]);
        }
        words.push(call.program);
        words.extend(call.args.iter().map(|arg| arg.to_string_lossy().into_owned()));
        let quoted: Vec<String> = words
            .iter()
            .map(|word| format!("'{}'", word.replace('\'', "'\\''")))
            .collect();
        Ok(CloneEnd {
            command: quoted.join(" "),
            env: call.env,
        })
    }

    fn remote(&self, command: Command, silence: Duration) -> Result<String, CommandFailure> {
        run_remote(&mut command.into(), silence)
    }

    fn stands(&self) -> Result<(), String> {
        match self.trust.as_ref().map(WorkspaceTrust::stands) {
            None | Some(Ok(true)) => Ok(()),
            Some(Ok(false)) => Err("what you trust in this project changed meanwhile: try again".into()),
            Some(Err(e)) => Err(format!("state database: {e}")),
        }
    }
}

/// Runs a Git command that talks to the remote, ended once it printed nothing for `silence`. Blocks its thread, one of the
/// daemon's blocking ones.
pub(crate) fn run_remote(command: &mut tokio::process::Command, silence: Duration) -> Result<String, CommandFailure> {
    // Git's own messages untranslated: what failed is told from them (`project/remote.rs`).
    command.env("LC_ALL", "C");
    match tokio::runtime::Handle::current().block_on(quiet::run(command, silence)) {
        Ok(out) => result(out.status, &out.stdout, &out.stderr).map_err(|stderr| CommandFailure::Failed { stderr }),
        Err(RunError::Silent { after }) => Err(CommandFailure::Silent { after }),
        Err(RunError::Io(e)) => Err(CommandFailure::Failed {
            stderr: format!("can't run git: {}", explain(&e)),
        }),
    }
}

/// A finished Git's trimmed stdout, or what it said when it failed.
fn result(status: std::process::ExitStatus, stdout: &[u8], stderr: &[u8]) -> Result<String, String> {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_string();
    match status.success() {
        true => Ok(text(stdout)),
        false => Err(match text(stderr) {
            stderr if stderr.is_empty() => format!("git exited with {status}"),
            stderr => stderr,
        }),
    }
}
