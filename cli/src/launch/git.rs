//! The daemon's Git on a checkout (a new worker's reset, a source's fast-forward): inside the sandbox a launch there
//! gets, hooks on. See `project/update.rs`.

use std::{path::Path, process::Command, time::Duration};

use super::{
    ClaudeSockets, Env, LaunchError, helper, prepare_sandbox, resolve_config, resolve_program,
    sandbox::{Containment, Policy, contained, containment},
};
use crate::{
    config::DaemonConfig,
    processes::{
        open_files::explain,
        quiet::{self, RunError},
    },
    project::{Workspace, remote::CommandFailure, update::GitRunner},
};

/// Git for one checkout: the policy and environment a sandboxed launch there gets, resolved once.
pub struct CheckoutGit {
    /// pi's environment for a sandboxed launch in the checkout: what Git runs with.
    env: Env,
    policy: Policy,
    containment: Containment,
    helper: std::path::PathBuf,
    /// A filtered network's gate for Git's fetches, while this lives: the policy's entries decide, with nobody to ask.
    _gate: Option<crate::launch::sandbox::network::Gate>,
}

impl CheckoutGit {
    /// Resolves the sandbox of a launch in `workspace` (a source checkout or a worker of one), as [`prepare_sandbox`]
    /// does for pi (environment tools included). `filter` is the source's trust decision.
    pub async fn for_workspace(
        config: &DaemonConfig,
        tools: &crate::integrations::Integrations,
        base: &Env,
        workspace: &Workspace,
        filter: &crate::config::KeptGrants,
    ) -> Result<Self, LaunchError> {
        let checkout = workspace.checkout.as_path();
        let resolved = resolve_config(config, workspace, filter)?;
        // A credential proxy that applies here is checked against this sandbox too (no keychain, no writable fnox
        // files), so the user's hooks don't run where launches are refused. Git itself doesn't run behind the proxy.
        let sandboxed = prepare_sandbox(config, tools, &resolved, base, checkout, ClaudeSockets::None).await?;
        // A command's policy: the hooks are code the agent can write, so pi's credentials stay closed to them.
        let mut policy = sandboxed.commands.session;
        let gate = gate_for(&mut policy, config, checkout)?;
        Ok(Self {
            env: sandboxed.env,
            policy,
            containment: containment(),
            helper: helper()?,
            _gate: gate,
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
        let call = contained(
            &self.helper,
            &self.policy,
            self.containment,
            program,
            git_args,
            &self.env,
        )?;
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

    fn remote(&self, checkout: &Path, args: &[&str], silence: Duration) -> Result<String, CommandFailure> {
        let command = self
            .command(checkout, args)
            .map_err(|stderr| CommandFailure::Failed { stderr })?;
        run_remote(&mut command.into(), silence)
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
