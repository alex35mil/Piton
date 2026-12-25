//! The daemon's Git on a checkout (a new worker's reset, a source's fast-forward): inside the sandbox a launch there
//! gets, hooks on. See `project/update.rs`.

use std::{
    path::Path,
    process::{Command, Output},
    time::Duration,
};

use super::{
    ClaudeSockets, Env, LaunchError, helper, prepare_sandbox, resolve_config, resolve_program,
    sandbox::{Containment, Policy, contained, containment},
};
use crate::{
    config::DaemonConfig,
    project::{
        Workspace,
        update::{GitFailure, GitLimit, GitRunner},
    },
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
        filter: &crate::config::GrantFilter,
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

impl GitRunner for CheckoutGit {
    fn sandboxed(&self, checkout: &Path, args: &[&str], limit: GitLimit) -> Result<String, GitFailure> {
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
        )
        .map_err(GitFailure::Failed)?;
        let mut command = Command::new(&call.program);
        command
            .args(&call.args)
            .env_clear()
            .envs(&call.env)
            // Never wait on a prompt nobody sees: a credential request fails instead.
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(std::process::Stdio::null());
        let out = output(command, limit)?;
        match out.status.success() {
            true => Ok(String::from_utf8_lossy(&out.stdout).trim().to_string()),
            false => {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                Err(GitFailure::Failed(match stderr.is_empty() {
                    true => format!("git exited with {}", out.status),
                    false => stderr,
                }))
            }
        }
    }
}

/// `command`'s output, within `limit`.
fn output(command: Command, limit: GitLimit) -> Result<Output, GitFailure> {
    match limit {
        GitLimit::Within(after) => output_within(command, after),
        GitLimit::None => {
            let mut command = command;
            command
                .output()
                .map_err(|e| GitFailure::Failed(format!("can't run git: {e}")))
        }
    }
}

/// `command`'s output when it ends within `after`; otherwise its whole process group is killed: Git's transport (`ssh`,
/// `git-remote-https`) is a child of its own, and it's what hangs.
fn output_within(mut command: Command, after: Duration) -> Result<Output, GitFailure> {
    use std::os::unix::process::CommandExt;
    let failed = |e: std::io::Error| GitFailure::Failed(format!("can't run git: {e}"));
    let child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(failed)?;
    let group = nix::unistd::Pid::from_raw(child.id() as i32);
    let (done, ended) = std::sync::mpsc::channel();
    // Reads both pipes while it waits, so a long output never blocks Git. After a kill it ends by itself.
    std::thread::spawn(move || {
        let _ = done.send(child.wait_with_output());
    });
    match ended.recv_timeout(after) {
        Ok(out) => out.map_err(failed),
        Err(_) => {
            let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL);
            Err(GitFailure::TimedOut { after })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn sh(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn a_command_that_ends_in_time_gives_its_output() {
        // More than a pipe holds.
        let script = "head -c 300000 /dev/zero; echo oops >&2; exit 3";
        for limit in [GitLimit::Within(Duration::from_secs(20)), GitLimit::None] {
            let out = output(sh(script), limit).unwrap();
            assert_eq!(out.stdout.len(), 300_000);
            assert_eq!(out.stderr, b"oops\n");
            assert_eq!(out.status.code(), Some(3));
        }
    }

    #[test]
    fn a_command_over_its_limit_ends_with_its_children() {
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("pid");
        let script = format!("sleep 60 & echo $! > '{}'; wait", pid.display());
        let started = Instant::now();
        let after = Duration::from_millis(500);
        let failure = output(sh(&script), GitLimit::Within(after)).unwrap_err();
        assert_eq!(failure, GitFailure::TimedOut { after });
        assert!(started.elapsed() < Duration::from_secs(20));
        let child = nix::unistd::Pid::from_raw(std::fs::read_to_string(&pid).unwrap().trim().parse().unwrap());
        let gone = || nix::sys::signal::kill(child, None).is_err();
        while !gone() && started.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(gone(), "the transport is killed too");
    }
}
