//! One-off runs: a command the daemon starts in a workspace's launch and waits on, with no session (a title, the
//! provider lookup). It gets what a session's pi there gets: the same environment, credential proxy, and, for a
//! sandboxed launch, the same sandbox policy. A filtered network gets a gate of its own that decides as a session's
//! does but has nobody to ask: `[sandbox.network.connections]` entries and pi's own hosts decide, the rest is refused
//! and logged. Behind fnox it routes through fnox's proxy, reported by the helper with a one-time run token, exactly as
//! a session's gate is. Its time limit counts from the program's start: fnox reading its secrets before has limits of its
//! own (`fnox_daemon`).

use std::{process::Stdio, sync::Arc, time::Duration};

use tokio::{io::AsyncWriteExt, process::Command};

use super::{
    Env, LaunchError, Prepared, SessionRuntime,
    basis::Basis,
    fnox,
    fnox_daemon::{Attempt, Reading},
    folder_check::FolderCheck,
    sandbox,
};
use crate::{
    agent::Tokens,
    config::DaemonConfig,
    launch::sandbox::network::{self as gate, Verdict},
    processes::{Leader, StopOnDrop},
    project::place::CheckoutPlace,
};

/// A prepared launch, ready for one-off runs in its workspace.
pub struct Launch {
    /// What it was prepared from, looked at again right before each program starts.
    basis: Arc<Basis>,
    runtime: SessionRuntime,
    env: Env,
    /// The sandbox, for a sandboxed launch.
    policy: Option<sandbox::Policy>,
    /// pi's trusted hosts, for a filtered network's gate.
    catalog: Option<crate::pi::catalog::Catalog>,
    state_dir: std::path::PathBuf,
}

/// What a one-off run printed, when it exited.
#[derive(Debug)]
pub struct Output {
    pub status: std::process::ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

/// Why a one-off run didn't finish.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error(transparent)]
    Launch(#[from] LaunchError),
    #[error("it didn't finish within {}s", after.as_secs())]
    TimedOut { after: Duration },
}

impl From<fnox::FnoxError> for RunError {
    fn from(e: fnox::FnoxError) -> Self {
        RunError::Launch(e.into())
    }
}

impl Launch {
    /// The launch `prepared` for `place`: its catalog of pi's own hosts read with pi's environment, as a session's
    /// is.
    pub fn new(
        place: &CheckoutPlace,
        trust: &crate::trust::WorkspaceTrust,
        config: &DaemonConfig,
        prepared: &Prepared,
        mcp: &crate::config::McpHosts,
    ) -> Result<Self, LaunchError> {
        let state_dir = config.state_dir();
        let folder = FolderCheck::of(place, trust, &config.paths.home)?;
        let basis = |proxy: Option<fnox::Proxy>| Basis::of(place, trust, folder, proxy);
        Ok(match prepared {
            Prepared::Host { env, proxy, .. } => Self {
                basis: basis(proxy.as_deref().cloned()),
                runtime: SessionRuntime::Host,
                env: env.clone(),
                policy: None,
                catalog: None,
                state_dir,
            },
            Prepared::Sandbox(sandboxed) => {
                let super::Sandboxed {
                    env, resolution, proxy, ..
                } = sandboxed.as_ref();
                let catalog = match &resolution.policy.network {
                    sandbox::Network::Filtered { .. } => {
                        let builtin = config
                            .pi
                            .command
                            .first()
                            .map(|pi| crate::pi::catalog::builtin_for(pi, env))
                            .unwrap_or_else(|| Ok(crate::pi::catalog::Builtin::default()))
                            .unwrap_or_else(|e| {
                                crate::log!("one-off run: pi's built-in hosts aren't trusted (refused instead): {e}");
                                crate::pi::catalog::Builtin::default()
                            });
                        let agent_dir = resolution.agent_dirs[1].clone();
                        let files = crate::pi::catalog::Files {
                            agent_dir,
                            mcp: mcp.clone(),
                            local: crate::pi::catalog::LocalFile::as_git_says(mcp, &config.paths.home),
                        };
                        Some(crate::pi::catalog::Catalog::new(builtin, files))
                    }
                    sandbox::Network::Open { .. } | sandbox::Network::Direct { .. } => None,
                };
                Self {
                    basis: basis(proxy.clone()),
                    runtime: SessionRuntime::Sandbox,
                    env: env.clone(),
                    policy: Some(resolution.policy.clone()),
                    catalog,
                    state_dir,
                }
            }
        })
    }

    /// The program's environment in this launch: what a session's pi gets.
    pub fn env(&self) -> &Env {
        &self.env
    }

    /// Runs `argv` in its workspace, writing `stdin` to it, and waits up to `timeout` once it started. Everything it started is
    /// stopped when the wait ends.
    pub async fn run(
        &self,
        tokens: &Arc<Tokens>,
        argv: Vec<String>,
        stdin: &str,
        timeout: Duration,
    ) -> Result<Output, RunError> {
        // Without fnox, nothing is read and no attempt stalls.
        let daemon = self.basis.proxy().map(|proxy| proxy.daemon.clone()).unwrap_or_default();
        daemon
            .read(|reading| self.attempt(tokens, argv.clone(), stdin, timeout, reading))
            .await
    }

    /// One try of a run, behind fnox with its secrets read as `reading` says.
    async fn attempt(
        &self,
        tokens: &Arc<Tokens>,
        argv: Vec<String>,
        stdin: &str,
        timeout: Duration,
        reading: Reading,
    ) -> Result<Attempt<Output>, RunError> {
        let helper = super::helper()?;
        let mut extra = Env::new();
        // Behind fnox, the helper reports fnox's proxy with a one-time token, for the gate's route.
        let mut token = match self.basis.proxy() {
            Some(_) => {
                let token = tokens
                    .issue_run(self.basis.clone())
                    .map_err(|source| LaunchError::Spawn {
                        program: "run token".into(),
                        source,
                    })?;
                extra.insert(crate::agent::LAUNCH_TOKEN_ENV.into(), token.token.clone());
                Some(token)
            }
            None => None,
        };
        let mut env = self.env.clone();
        // The helper reaches the daemon's agent socket for its report; the program never gets a session token.
        env.insert(
            crate::agent::SOCKET_ENV.into(),
            self.state_dir.join(crate::agent::FILE).to_string_lossy().into_owned(),
        );
        let mut policy = self.policy.clone();
        let gate = match (&mut policy, &self.catalog) {
            (Some(policy), Some(catalog)) => Some(self.gate(policy, catalog)?),
            (Some(_) | None, None) | (None, Some(_)) => None,
        };
        if let Some(policy) = &policy {
            let encoded = serde_json::to_string(policy).map_err(|e| LaunchError::Spawn {
                program: "launch environment".into(),
                source: std::io::Error::other(e),
            })?;
            extra.insert(sandbox::POLICY_ENV.into(), encoded);
        }
        let behind = self.basis.proxy().map(|proxy| (proxy, reading));
        let process = super::process(self.runtime, argv, &env, behind, extra, &helper, self.basis.folder())?;
        let mut command = Command::from(crate::processes::command(&process.program));
        command
            .args(&process.args)
            .env_clear()
            .envs(&process.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Another run, a provider's lookup, or fnox may have taken a while since it was prepared.
        let fresh = self.basis.look().await?;
        let mut child = fresh.start(crate::processes::own_session(&mut command), &process.folder)?;
        if let (Some(token), Some(pid)) = (&token, child.id()) {
            token.started(pid as i32);
        }
        // Everything it started goes with the run, however it ends: on its timeout, or when the caller stops waiting (fnox
        // and pi under it, which `kill_on_drop` alone wouldn't reach).
        let leader = match self.basis.proxy() {
            Some(_) => Leader::Fnox,
            None => Leader::Command,
        };
        let _processes = child.id().map(|pid| StopOnDrop::new(pid as i32, leader));
        let mut input = child.stdin.take().expect("piped stdin");
        let stdin = stdin.to_string();
        let feed = tokio::spawn(async move {
            // A program that exits without reading closes the pipe: nothing to report.
            let _ = input.write_all(stdin.as_bytes()).await;
        });
        let _feed = AbortOnDrop(feed);
        let output = |out: std::io::Result<std::process::Output>| {
            let out = out.map_err(|source| LaunchError::Spawn {
                program: process.program.clone(),
                source,
            })?;
            // Its helper ends without starting it once what it was decided from changed.
            if !out.status.success() {
                self.basis.may_start()?;
            }
            Ok(Attempt::Done(Output {
                status: out.status,
                stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            }))
        };
        let finished = child.wait_with_output();
        tokio::pin!(finished);
        // Behind fnox, the helper reports once fnox read the secrets and starts it: with fnox's proxy, which the gate
        // waits for.
        if let (Some(token), Some(proxy)) = (&mut token, self.basis.proxy()) {
            let upstream = tokio::select! {
                out = &mut finished => return output(out),
                reported = token.reported() => reported.flatten(),
                () = tokio::time::sleep(reading.wait()) => return Ok(Attempt::Stalled(proxy.stall())),
            };
            if let Some(gate) = &gate {
                match upstream.and_then(|url| gate::parse_upstream(&url)) {
                    Some(route) => gate.set_route(route),
                    None => crate::log!("one-off run: no fnox proxy reported; the gate refuses its connections"),
                }
            }
        }
        tokio::select! {
            out = &mut finished => output(out),
            () = tokio::time::sleep(timeout) => Err(RunError::TimedOut { after: timeout }),
        }
    }

    /// A gate for one run with `policy`'s filtered network: its entries and pi's hosts decide, nobody is asked. Direct,
    /// unless the launch is behind fnox, whose proxy the helper reports.
    fn gate(
        &self,
        policy: &mut sandbox::Policy,
        catalog: &crate::pi::catalog::Catalog,
    ) -> Result<gate::Gate, LaunchError> {
        let decider = policy.clone();
        // Read once: a run lasts seconds, and `models.json` edits apply to the next one.
        let trusted = catalog.trusted();
        let decide: gate::Decide = Arc::new(move |_user, to| {
            let verdict = decide(&decider, &trusted, &to);
            if let Verdict::Deny { reason } = &verdict {
                crate::log!("one-off run: {reason}");
            }
            Box::pin(async move { verdict })
        });
        let route = match self.basis.proxy() {
            Some(_) => None,
            None => Some(gate::Route::Direct),
        };
        let (refused, _) = tokio::sync::mpsc::unbounded_channel();
        let gate = gate::Gate::start(decide, route, refused).map_err(|source| LaunchError::Spawn {
            program: "the network gate".into(),
            source,
        })?;
        let (user, credential) = gate.issue("run");
        if let sandbox::Network::Filtered { gate: slot, .. } = &mut policy.network {
            *slot = sandbox::Gate::Listening {
                port: gate.port,
                user,
                credential,
                ssh: gate::ssh::ensure(&self.state_dir),
            };
        }
        Ok(gate)
    }
}

/// Stops feeding a run its input when the run ends.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A one-off run's decision for a connection: a named-host entry, then pi's own hosts, then a generic entry, as a
/// session decides before it would ask; what a session would ask about is refused.
fn decide(policy: &sandbox::Policy, trusted: &[crate::pi::catalog::TrustedHost], to: &sandbox::Destination) -> Verdict {
    use crate::config::Effect;
    let literal = to.host.parse::<std::net::IpAddr>().is_ok();
    let refused = |why: String| Verdict::Deny {
        reason: format!("Piton's sandbox refused {to}: {why}"),
    };
    let ours = trusted
        .iter()
        .any(|t| t.host == to.host && t.port.is_none_or(|p| p == to.port));
    match (policy.network_entry(to), ours) {
        (Some(entry), _) if entry.target.is_named() => match entry.effect {
            Effect::Allow => Verdict::Allow { literal },
            Effect::Deny => refused(format!(
                "`{}` = \"deny\" in [sandbox.network.connections]",
                entry.target
            )),
        },
        (_, true) => Verdict::Allow { literal: false },
        (Some(entry), false) => match entry.effect {
            Effect::Allow => Verdict::Allow { literal },
            Effect::Deny => refused(format!(
                "`{}` = \"deny\" in [sandbox.network.connections]",
                entry.target
            )),
        },
        (None, false) => refused("no entry in [sandbox.network.connections] allows it, and nobody is asked".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What it was prepared for is looked at again before each program: another checkout there by then gets nothing.
    #[tokio::test]
    async fn a_run_never_starts_in_what_took_its_folder() {
        let disk = crate::project::place::tests::Disk::new();
        let app = disk.repository("app");
        let place = CheckoutPlace::at(&app).unwrap();
        let env: Env = [("PATH".to_string(), "/usr/bin:/bin".to_string())].into();
        let prepared = Prepared::Host {
            env,
            origins: Default::default(),
            proxy: None,
            fnox_files: Vec::new(),
        };
        let trust = crate::trust::WorkspaceTrust::nothing();
        let launch = Launch::new(
            &place,
            &trust,
            &DaemonConfig::for_tests(),
            &prepared,
            &Default::default(),
        )
        .unwrap();
        let tokens = Arc::new(Tokens::default());
        let run = async || {
            let argv = vec!["/usr/bin/touch".to_string(), "ran".to_string()];
            launch.run(&tokens, argv, "", Duration::from_secs(20)).await
        };
        run().await.unwrap();
        assert!(app.join("ran").exists(), "a real program, in its folder");
        std::fs::rename(&app, disk.root.join("away")).unwrap();
        let other = disk.repository("other");
        std::os::unix::fs::symlink(&other, &app).unwrap();
        assert!(matches!(run().await, Err(RunError::Launch(LaunchError::Place(_)))));
        assert!(!other.join("ran").exists());
    }
}
