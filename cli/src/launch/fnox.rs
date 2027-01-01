//! Launching pi behind fnox's credential proxy (experimental): `fnox --non-interactive proxy run --no-sandbox -- <the
//! usual command>`. pi's environment holds placeholders; fnox, outside the sandbox, puts the real secrets into the
//! requests its rules allow.
//!
//! - fnox finds its own config files from the folder it runs in: the workspace once the user said yes to the ones in a
//!   repository, else a folder where it finds only the user's own (`fnox_files`). A workspace uses the proxy when one of
//!   them has a `[proxy]` table; otherwise its launches run without it, as if fnox were off. Every command of one launch
//!   runs in the same folder; pi starts in the workspace (`handoff`).
//! - `fnox proxy rules` validates the config without resolving secrets: a broken config refuses the launch.
//! - A sandboxed launch closes every file fnox loads (`fnox config-files`) to writes, at its real path, with each folder
//!   on that path fixed in place (`launch/sandbox/resolve.rs`): an agent that changed one could redirect secrets.
//! - A sandboxed launch is refused when the sandbox could read the keychain (where the credentials of fnox's secret
//!   sources live): an agent could run `fnox get` itself.
//! - A sandboxed launch closes fnox's daemon socket ([`DaemonSocket`]): the folders it may be in under the base
//!   environment, and its file name anywhere. The daemon answers anyone running as the user, and resolves misses itself.
//! - A secret fnox can't resolve doesn't stop the launch (fnox starts pi anyway and refuses the requests that need it):
//!   [`StartupLog`] reads fnox's warnings into the session's notice.
//! - fnox reads the secrets before it starts pi, and may never finish: every wait for it has a limit (`fnox_daemon`).
//!
//! fnox's messages read here aren't a documented interface; the tests pin the forms fnox 1.48 prints. fnox 1.50's daemon
//! (checked on the host): the socket is `<dir>/<16 hex>-fnoxd.sock`; with no daemon running, `daemon status --json`
//! prints `{"running": false}` and exits 0, and `daemon clear` exits 1 ("Failed to connect to fnox daemon") and starts
//! nothing.

use std::{
    path::{Path, PathBuf},
    process::Output,
    sync::Arc,
    time::Duration,
};

use tokio::process::{Child, Command};

use super::{
    Env, LaunchError,
    basis::Basis,
    fnox_daemon::{Attempt, Cache, FnoxDaemon, Reading, Stall},
    fnox_files::{Fnox, FnoxFiles, Folder, Place},
    sandbox::{Access, Policy, Provenance, Source},
};
use crate::{
    agent::canonical_target,
    config::Approval,
    integrations::Program,
    processes::{Leader, StopOnDrop, command, open_files::explain, own_session},
};

/// What fnox prints when no config with a `[proxy]` table applies to the folder.
const NO_PROXY_TABLE: &str = "No [proxy] configuration found";

/// How long fnox's daemon may take to clear secrets: it does nothing else meanwhile, but first ends the read it's at.
const CLEAR_WAIT: Duration = Duration::from_secs(10);

/// A name no secret has, for asking the daemon something that changes nothing.
const NO_SECRET: &str = "PITON_NO_SUCH_SECRET";

/// A launch behind the proxy: fnox's command, the config files it loads for this workspace, and the environment it
/// runs with (the daemon's base environment: what those files were found with).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proxy {
    pub program: Program,
    /// The folder fnox runs in.
    pub folder: PathBuf,
    pub env: Env,
    /// The proxy's rules (`fnox proxy rules`): each sets a placeholder variable in pi's environment.
    pub rules: Vec<ProxyRule>,
    /// Where each secret of the active profile is defined (`fnox list --sources --full`): what a limits scope keys on
    /// (`session/scope.rs`). Never a value.
    pub secrets: Vec<SecretDefinition>,
    /// Whether fnox's daemon answers: shared by every launch.
    pub daemon: FnoxDaemon,
    /// What `folder` was decided from.
    pub decided: Decided,
}

/// What the folder fnox runs in was decided from, for deciding it again before each run: one can wait long for the one before
/// it, and a file of the user's own can lead into a repository by then, as a repository's can change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decided {
    pub workspace: PathBuf,
    pub checkout: PathBuf,
    pub home: PathBuf,
    pub approval: Approval,
}

#[cfg(test)]
impl Decided {
    pub fn for_tests(workspace: &Path) -> Self {
        Self {
            workspace: workspace.into(),
            checkout: workspace.into(),
            home: "/h".into(),
            approval: Approval::Own,
        }
    }
}

/// Where one fnox secret is defined, without its value: its name, how it's stored (`fnox list`'s type: `provider (op)`,
/// `default value`), and the config file. fnox's provider-key column isn't kept: for a `plain` provider it holds the
/// value itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretDefinition {
    pub name: String,
    pub kind: String,
    pub file: PathBuf,
}

impl SecretDefinition {
    /// The limits scope's source for a credential behind this secret.
    pub fn source(&self) -> crate::session::scope::Source {
        crate::session::scope::Source::Fnox {
            secret: self.name.clone(),
            kind: self.kind.clone(),
            file: self.file.clone(),
        }
    }
}

/// One `[[proxy.rules]]` entry: what fnox puts in the requests to `domain`, and the variable that holds its placeholder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyRule {
    pub source: RuleSource,
    /// The TLS server name, or a `*.` pattern.
    pub domain: String,
    pub variable: String,
}

/// Where a rule's value comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleSource {
    /// A secret of the active profile: `fnox get <name>` resolves it.
    Secret { name: String },
    /// A lease fnox mints when a request needs it; nothing outside the proxy can read its value.
    Lease { name: String },
}

/// Where fnox's daemon listens, as a sandbox closes it: every folder fnox may put its socket in under the environment it
/// runs with, and the socket's file name, wherever it is (a daemon started from a terminal with other variables).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonSocket {
    pub folders: Vec<PathBuf>,
}

impl DaemonSocket {
    /// The socket's file name, as a Seatbelt regex over a whole path: `<hex>-fnoxd.sock` in any case (APFS compares
    /// names without case).
    pub const NAME_REGEX: &'static str = r"/[0-9a-fA-F]+-[fF][nN][oO][xX][dD]\.[sS][oO][cC][kK]$";

    /// The folders fnox's daemon guide names, with `env` (the base environment fnox runs with), `uid`, and macOS's
    /// per-user temp folder (`confstr(_CS_DARWIN_USER_TEMP_DIR)`, which fnox uses instead of `TMPDIR`):
    /// `FNOX_DAEMON_SOCKET_DIR` when absolute, `$XDG_RUNTIME_DIR/fnox`, `<user temp>/fnox-<uid>`, and `/tmp/fnox-<uid>`
    /// (which also holds the hashed fallback for a long path). Each is listed whether it exists or not: a folder the
    /// sandbox created first would take the socket fnox later puts there.
    pub fn new(env: &Env, uid: u32, user_temp: Option<&Path>) -> Self {
        let absolute = |var: &str| {
            env.get(var)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute() && p.parent().is_some())
        };
        let own = format!("fnox-{uid}");
        let folders = absolute("FNOX_DAEMON_SOCKET_DIR")
            .into_iter()
            .chain(absolute("XDG_RUNTIME_DIR").map(|d| d.join("fnox")))
            .chain(user_temp.map(|t| t.join(&own)))
            .chain([Path::new("/tmp").join(&own), Path::new("/private/tmp").join(&own)])
            .fold(Vec::new(), |mut out: Vec<PathBuf>, folder| {
                if !out.contains(&folder) {
                    out.push(folder);
                }
                out
            });
        DaemonSocket { folders }
    }

    /// This user's: the current uid and macOS's per-user temp folder.
    pub fn for_user(env: &Env) -> Self {
        DaemonSocket::new(env, nix::unistd::getuid().as_raw(), user_temp().as_deref())
    }
}

/// fnox as a proxy runs it (its program and the base environment), for the daemon's own commands. Two proxies with the
/// same runner reach the same fnox daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Runner {
    pub program: Program,
    pub env: Env,
}

/// Which secrets to clear from fnox's daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Clear {
    /// The whole cache.
    All,
    /// Only these.
    Secrets(Vec<String>),
}

/// What clearing fnox's daemon came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cleared {
    /// The daemon wasn't running: nothing was cached.
    NotRunning,
    /// The daemon cleared them.
    Cleared,
}

impl Runner {
    async fn run(&self, args: &[&str]) -> Result<std::process::Output, FnoxError> {
        Command::from(command(&self.program.program))
            .args(&self.program.args)
            .args(args)
            .env_clear()
            .envs(&self.env)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(FnoxError::Spawn)
    }

    /// Clears `which` from fnox's daemon: first `fnox daemon status --json`, so a daemon that isn't running is left alone
    /// (`daemon clear` fails then, and starts nothing); then `fnox daemon clear [KEYS]`. The daemon clears only between
    /// reads, so one that's stuck is an error.
    pub async fn clear(&self, which: &Clear) -> Result<Cleared, FnoxError> {
        tokio::time::timeout(CLEAR_WAIT, self.clear_now(which))
            .await
            .unwrap_or_else(|_| {
                Err(FnoxError::Daemon {
                    message: format!(
                        "it didn't answer within {}s; it's probably stuck reading a secret from its store (such as \
                         1Password)",
                        CLEAR_WAIT.as_secs()
                    ),
                })
            })
    }

    /// Waits until fnox's daemon answers, however long it takes, or isn't running: clearing a secret that doesn't exist
    /// changes nothing, and waits for the read the daemon is at.
    pub(super) async fn wait_for_daemon(&self) {
        if let Err(e) = self.run(&["daemon", "clear", NO_SECRET]).await {
            crate::log!("fnox: can't ask its daemon whether it answers: {e}");
        }
    }

    async fn clear_now(&self, which: &Clear) -> Result<Cleared, FnoxError> {
        let status = self.run(&["daemon", "status", "--json"]).await?;
        let failed = |out: &std::process::Output| FnoxError::Daemon {
            message: first_error(&strip_ansi(&String::from_utf8_lossy(&out.stderr))),
        };
        if !status.status.success() {
            return Err(failed(&status));
        }
        let running = serde_json::from_slice::<serde_json::Value>(&status.stdout)
            .ok()
            .and_then(|v| v.get("running").and_then(serde_json::Value::as_bool));
        match running {
            Some(false) => return Ok(Cleared::NotRunning),
            Some(true) => {}
            None => {
                return Err(FnoxError::Daemon {
                    message: "`fnox daemon status --json` printed no `running`".into(),
                });
            }
        }
        let mut args = vec!["daemon", "clear"];
        match which {
            Clear::All => {}
            Clear::Secrets(names) => args.extend(names.iter().map(String::as_str)),
        }
        let out = self.run(&args).await?;
        match out.status.success() {
            true => Ok(Cleared::Cleared),
            false => Err(failed(&out)),
        }
    }
}

/// macOS's per-user temp folder (`confstr(_CS_DARWIN_USER_TEMP_DIR)`), through `getconf`, which prints it.
fn user_temp() -> Option<PathBuf> {
    let out = command("/usr/bin/getconf")
        .arg("DARWIN_USER_TEMP_DIR")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
    match out.status.success() && Path::new(&dir).is_absolute() {
        true => Some(PathBuf::from(dir)),
        false => None,
    }
}

impl Proxy {
    /// Where fnox's daemon listens for this proxy's environment.
    pub fn daemon_socket(&self) -> DaemonSocket {
        DaemonSocket::for_user(&self.env)
    }

    /// The secrets the proxy read when it started, each once: what a restart reads again. Leases are minted per request,
    /// so they're never stale.
    pub fn secrets(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for rule in &self.rules {
            match &rule.source {
                RuleSource::Secret { name } if !out.contains(&name.as_str()) => out.push(name),
                RuleSource::Secret { .. } | RuleSource::Lease { .. } => {}
            }
        }
        out
    }

    /// The fnox that runs this proxy's commands, as one value: its program and environment. Proxies with the same one
    /// share fnox's daemon.
    pub fn runner(&self) -> Runner {
        Runner {
            program: self.program.clone(),
            env: self.env.clone(),
        }
    }

    /// The variables fnox sets to a placeholder in pi's environment, each once.
    pub fn variables(&self) -> impl Iterator<Item = &str> {
        let mut seen: Vec<&str> = Vec::new();
        self.rules.iter().filter_map(move |rule| {
            let var = rule.variable.as_str();
            match seen.contains(&var) {
                true => None,
                false => {
                    seen.push(var);
                    Some(var)
                }
            }
        })
    }

    /// The value of `secret`, as fnox resolves it for this launch with the environment its checks ran with:
    /// `fnox --non-interactive get <secret>`. An unresolved secret is an error with fnox's message, never an empty
    /// value. `basis`, with this proxy, says what it's for: each try looks again.
    pub async fn get(&self, secret: &str, basis: &Arc<Basis>, cache: Cache) -> Result<String, LaunchError> {
        let attempt = async |reading| {
            let mut command = self.get_command(secret, reading);
            let fresh = basis.look().await?;
            let child = fresh.start(own_session(&mut command), &self.folder)?;
            Ok::<_, LaunchError>(self.read_secret(secret, reading, child).await?)
        };
        Ok(Self::secret_value(
            secret,
            self.daemon.read_past(cache, attempt).await?,
        )?)
    }

    /// The value of `secret` from the user's own setup alone, which [`prepare`] found for their home folder: for a server they
    /// agreed to (`tracker/credential.rs`). It's for no checkout, so there's no [`Basis`]: each try decides again that only
    /// their own files count.
    pub async fn get_own(&self, secret: &str, cache: Cache) -> Result<String, FnoxError> {
        let (workspace, home) = (&self.decided.workspace, &self.decided.home);
        match &self.decided.approval {
            Approval::Own if workspace == home => {}
            Approval::Own | Approval::Approved { .. } => {
                return Err(FnoxError::Changed {
                    workspace: workspace.clone(),
                });
            }
        }
        let attempt = async |reading| {
            self.check_files().await?;
            let mut command = self.get_command(secret, reading);
            let child = own_session(&mut command)
                .current_dir(&self.folder)
                .spawn()
                .map_err(FnoxError::Spawn)?;
            self.read_secret(secret, reading, child).await
        };
        Self::secret_value(secret, self.daemon.read_past(cache, attempt).await?)
    }

    fn secret_value(secret: &str, out: Output) -> Result<String, FnoxError> {
        let value = String::from_utf8_lossy(&out.stdout)
            .trim_end_matches(['\r', '\n'])
            .to_string();
        match (out.status.success(), value.is_empty()) {
            (true, false) => Ok(value),
            (true, true) | (false, _) => Err(FnoxError::Get {
                secret: secret.to_string(),
                message: first_error(&strip_ansi(&String::from_utf8_lossy(&out.stderr))),
            }),
        }
    }

    /// Refuses when fnox would run elsewhere by now: a repository's files aren't the approved ones any more, or the user's
    /// own don't stand alone.
    pub async fn check_files(&self) -> Result<(), FnoxError> {
        let (program, env) = (self.program.clone(), self.env.clone());
        let (folder, decided) = (self.folder.clone(), self.decided.clone());
        let checked = tokio::task::spawn_blocking(move || {
            let fnox = Fnox {
                program: &program,
                env: &env,
            };
            let place = Place {
                workspace: &decided.workspace,
                checkout: &decided.checkout,
                home: &decided.home,
            };
            let found = FnoxFiles::find(fnox, place)?;
            let contents = found.contents(place)?;
            match found.folder(fnox, place, &decided.approval, contents.as_ref())?.folder == folder {
                true => Ok(()),
                false => Err(FnoxError::Changed {
                    workspace: decided.workspace.clone(),
                }),
            }
        });
        checked
            .await
            .unwrap_or_else(|e| Err(FnoxError::Spawn(std::io::Error::other(e))))
    }

    /// One run of `fnox get`, which reads as `reading` says.
    fn get_command(&self, secret: &str, reading: Reading) -> Command {
        let mut command = Command::from(command(&self.program.program));
        command
            .args(&self.program.args)
            .arg("--non-interactive")
            .args(reading.args())
            .args(["--if-missing", "error", "get", secret])
            .env_clear()
            .envs(&self.env)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        command
    }

    /// What `child`, started from [`Proxy::get_command`], printed.
    async fn read_secret(&self, secret: &str, reading: Reading, child: Child) -> Result<Attempt<Output>, FnoxError> {
        // The secret store's program goes with a read that's given up.
        let _processes = child.id().map(|pid| StopOnDrop::new(pid as i32, Leader::Fnox));
        match tokio::time::timeout(reading.wait(), child.wait_with_output()).await {
            Ok(out) => Ok(Attempt::Done(out.map_err(FnoxError::Spawn)?)),
            Err(_) => Ok(Attempt::Stalled(Stall {
                runner: self.runner(),
                secrets: vec![secret.to_string()],
            })),
        }
    }
}

/// The line of fnox's error report that says what went wrong: the first `×` line, else the first non-empty one.
pub(super) fn first_error(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    lines
        .iter()
        .find_map(|l| l.strip_prefix('×').map(str::trim))
        .or(lines.first().copied())
        .unwrap_or("it printed nothing")
        .to_string()
}

impl Proxy {
    /// What a start behind this proxy that waited too long for fnox was waiting for.
    pub fn stall(&self) -> Stall {
        Stall {
            runner: self.runner(),
            secrets: self.secrets().into_iter().map(str::to_string).collect(),
        }
    }

    /// The command line that starts `argv` behind the proxy, its secrets read as `reading` says. `--no-sandbox`: Piton's sandbox applies (sandboxes don't
    /// nest), whatever `[proxy] sandbox` says. `argv` starts with this binary (`sandbox-exec` or `launch-exec`), which
    /// takes pi's environment from the handoff.
    pub fn wrap(&self, argv: Vec<String>, reading: Reading) -> Vec<String> {
        let mut out = vec![self.program.program.clone()];
        out.extend(self.program.args.iter().cloned());
        out.push("--non-interactive".into());
        out.extend(reading.args().iter().map(|arg| arg.to_string()));
        out.extend(["proxy", "run", "--no-sandbox", "--"].map(String::from));
        out.extend(argv);
        out
    }

    /// fnox's environment for starting pi with `pi_env`: the base environment fnox's checks ran with, plus `extra`
    /// (the sandbox policy) and the handoff carrying `pi_env` and `cwd`, the folder pi starts in. The workspace's
    /// environment never reaches fnox itself.
    pub fn environment(&self, pi_env: &Env, extra: &Env, cwd: &Path) -> Result<Env, serde_json::Error> {
        let mut env = self.env.clone();
        env.extend(extra.iter().map(|(k, v)| (k.clone(), v.clone())));
        // Measured against everything fnox starts with, so only fnox's own changes carry over to pi.
        let handoff = super::handoff::encode(pi_env, &env, Some(cwd))?;
        env.insert(super::handoff::HANDOFF_ENV.into(), handoff);
        Ok(env)
    }

    /// Refuses a sandboxed launch whose sandbox could read the keychain. The files fnox loads are closed by the policy
    /// itself, so this never refuses one.
    pub fn check_sandbox(&self, policy: &Policy, home: &Path) -> Result<(), FnoxError> {
        let keychains = canonical_target(&home.join("Library/Keychains"));
        let read = policy.decide(&keychains, Access::Read);
        if policy.keychain || read.allowed {
            // A `"read"` entry inside the keychains folder reopens the services without deciding the folder itself.
            let opened_by = match read.source {
                Source::Preset { preset, from } => KeychainOpener::Preset { preset, from },
                Source::Config { from, .. } => KeychainOpener::Read { from: Some(from) },
                Source::Workspace
                | Source::BuiltIn { .. }
                | Source::NonoGroup { .. }
                | Source::Piton { .. }
                | Source::FnoxConfig
                | Source::FnoxDaemon
                | Source::AgentDir => KeychainOpener::Read { from: None },
            };
            return Err(FnoxError::Keychain { opened_by });
        }
        Ok(())
    }
}

/// What opened the keychain to a sandbox fnox refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeychainOpener {
    /// A preset's keychain login (`pi-claude-code` with `login = "keychain"`).
    Preset { preset: String, from: Provenance },
    /// A `[sandbox.filesystem]` `"read"` entry covering `~/Library/Keychains` or inside it, and where it came from when
    /// it decides the folder itself.
    Read { from: Option<Provenance> },
}

impl std::fmt::Display for KeychainOpener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeychainOpener::Preset { preset, from } => write!(
                f,
                "the {preset} preset's `login = \"keychain\"` ({from}); sign `claude` in with a setup token instead: \
                 remove the login option, or set `login = \"token\"`"
            ),
            KeychainOpener::Read { from } => {
                let from = from.as_ref().map(|from| format!(" ({from})")).unwrap_or_default();
                write!(
                    f,
                    "a `\"read\"` entry for ~/Library/Keychains{from}; remove the `\"read\"` entries in \
                     [sandbox.filesystem] for ~/Library/Keychains, any folder containing it, and anything inside it \
                     (`piton config check` lists the files)"
                )
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FnoxError {
    #[error("can't run fnox: {}", explain(.0))]
    Spawn(std::io::Error),
    #[error("fnox's configuration for {folder} is invalid: {message}")]
    Config { folder: PathBuf, message: String },
    #[error("can't read {file}, which fnox's configuration uses: {}", explain(.source))]
    Read { file: PathBuf, source: std::io::Error },
    #[error("{folder}, a plugin's folder, has too many files to tell whether it changes")]
    PluginFolder { folder: PathBuf },
    #[error("fnox's files for {workspace} changed while they were read; try again")]
    Changed { workspace: PathBuf },
    /// The user didn't say yes to a repository's file, and fnox would load it beside their own.
    #[error(
        "fnox can't start with only your own files: {file} is in a Git repository, or leads into one. Take it out of your \
         fnox configuration, or say yes to it with `piton trust allow --fnox {workspace}`"
    )]
    NotAlone { file: PathBuf, workspace: PathBuf },
    #[error("the sandbox can read your keychain, where fnox's secret-source credentials live, because of {opened_by}")]
    Keychain { opened_by: KeychainOpener },
    #[error("fnox couldn't resolve {secret}: {message}")]
    Get { secret: String, message: String },
    #[error("fnox's daemon: {message}")]
    Daemon { message: String },
    /// fnox didn't finish reading them, not even without its daemon.
    #[error(
        "fnox couldn't read the secrets in time ({}): their store, such as 1Password, didn't answer. Try again in a \
         moment",
        secrets.join(", ")
    )]
    Stalled { secrets: Vec<String> },
}

impl FnoxError {
    /// fnox refused its configuration in `folder`: its message.
    pub(super) fn config(folder: &Path, out: &Output) -> Self {
        FnoxError::Config {
            folder: folder.to_path_buf(),
            message: strip_ansi(&String::from_utf8_lossy(&out.stderr)).trim().to_string(),
        }
    }
}

/// What `fnox proxy rules` says in a folder: it validates the config without resolving a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Rules {
    Listed(Vec<ProxyRule>),
    /// No `[proxy]` applies, or no config at all, which `fnox proxy rules` calls an error.
    NoProxy,
    /// fnox can't use the config, with its message.
    Invalid {
        message: String,
    },
}

impl Rules {
    pub(super) fn read(fnox: Fnox<'_>, folder: &Path) -> Result<Self, FnoxError> {
        if fnox.files(folder)?.is_empty() {
            return Ok(Rules::NoProxy);
        }
        let out = fnox.run(folder, &["proxy", "rules"])?;
        if out.status.success() {
            return Ok(Rules::Listed(parse_rules(&strip_ansi(&String::from_utf8_lossy(
                &out.stdout,
            )))));
        }
        let message = strip_ansi(&String::from_utf8_lossy(&out.stderr)).trim().to_string();
        Ok(match message.contains(NO_PROXY_TABLE) {
            true => Rules::NoProxy,
            false => Rules::Invalid { message },
        })
    }
}

/// What fnox is for a launch.
#[derive(Debug, Clone, Default)]
pub struct Found {
    /// `None` when no `[proxy]` applies: the launch goes without fnox.
    pub proxy: Option<Proxy>,
    /// The files fnox loads for the proxy: what says which value a secret's name stands for.
    pub loads: Vec<PathBuf>,
    /// What a sandbox closes, with or without the proxy: another session's fnox, started with the user's yes, may use the
    /// files a repository's name.
    pub closed: Vec<PathBuf>,
}

/// Whether launches in `place` go behind the proxy, and what they close for fnox. A repository's fnox files
/// count only when `approval` is for them as they are now. `env` is the daemon's base environment, so a workspace's
/// environment can't change which config fnox reads. `daemon` is what's known of fnox's daemon.
pub async fn prepare(
    program: &Program,
    daemon: &FnoxDaemon,
    env: &Env,
    place: Place<'_>,
    approval: &Approval,
) -> Result<Found, FnoxError> {
    let (program, daemon, env, approval) = (program.clone(), daemon.clone(), env.clone(), approval.clone());
    let [workspace, checkout, home] = [place.workspace, place.checkout, place.home].map(Path::to_path_buf);
    let prepared = tokio::task::spawn_blocking(move || {
        let place = Place {
            workspace: &workspace,
            checkout: &checkout,
            home: &home,
        };
        prepare_now(program, daemon, env, place, &approval)
    });
    prepared
        .await
        .unwrap_or_else(|e| Err(FnoxError::Spawn(std::io::Error::other(e))))
}

fn prepare_now(
    program: Program,
    daemon: FnoxDaemon,
    env: Env,
    place: Place<'_>,
    approval: &Approval,
) -> Result<Found, FnoxError> {
    let fnox = Fnox {
        program: &program,
        env: &env,
    };
    let found = FnoxFiles::find(fnox, place)?;
    let contents = found.contents(place)?;
    let Folder { folder, files } = found.folder(fnox, place, approval, contents.as_ref())?;
    // In the workspace itself it loads every file there is.
    let loads = match folder == place.workspace {
        true => found.all.clone(),
        false => files.clone(),
    };
    let named = contents.map(|contents| contents.named).unwrap_or_default();
    let mut closed = [files, found.all, named].concat();
    closed.sort();
    closed.dedup();
    let rules = match Rules::read(fnox, &folder)? {
        Rules::Listed(rules) => rules,
        Rules::NoProxy => {
            // Nobody is asked about files that bring no proxy either: no session's fnox uses them.
            let used = folder != place.workspace && Rules::read(fnox, place.workspace)? != Rules::NoProxy;
            return Ok(Found {
                proxy: None,
                loads,
                closed: if used { closed } else { Vec::new() },
            });
        }
        Rules::Invalid { message } => return Err(FnoxError::Config { folder, message }),
    };
    // Only for telling accounts' limits apart: a failure leaves the secrets unknown (login directories decide), never
    // the launch.
    let secrets = match fnox.run(&folder, &["list", "--sources", "--no-color"]) {
        Ok(out) if out.status.success() => parse_secrets(&strip_ansi(&String::from_utf8_lossy(&out.stdout))),
        Ok(out) => {
            crate::log!(
                "fnox list in {}: {}",
                folder.display(),
                strip_ansi(&String::from_utf8_lossy(&out.stderr)).trim()
            );
            Vec::new()
        }
        Err(e) => {
            crate::log!("fnox list in {}: {e}", folder.display());
            Vec::new()
        }
    };
    Ok(Found {
        proxy: Some(Proxy {
            folder,
            rules,
            secrets,
            daemon,
            program,
            env,
            decided: Decided {
                workspace: place.workspace.to_path_buf(),
                checkout: place.checkout.to_path_buf(),
                home: place.home.to_path_buf(),
                approval: approval.clone(),
            },
        }),
        loads,
        closed,
    })
}

/// The secrets `fnox list --sources` prints (fnox 1.50), a table with a header row: `Key`, `Type`, `Source File`, then
/// `Provider Key` and `Description`, each column starting where its header does. Only the first three columns are read:
/// the provider key can be the value itself (a `plain` provider). A row without a key or file is skipped; output
/// without that header is nothing.
fn parse_secrets(output: &str) -> Vec<SecretDefinition> {
    let mut lines = output.lines();
    let Some(header) = lines.find(|line| line.trim_start().starts_with("Key ")) else {
        return Vec::new();
    };
    let (Some(key), Some(kind), Some(file), Some(after)) = (
        header.find("Key"),
        header.find("Type"),
        header.find("Source File"),
        header.find("Provider Key"),
    ) else {
        return Vec::new();
    };
    let cell = |line: &str, from: usize, to: usize| -> String {
        let end = to.min(line.len());
        line.get(from.min(end)..end).unwrap_or_default().trim().to_string()
    };
    lines
        .filter_map(|line| {
            let name = cell(line, key, kind);
            let path = cell(line, file, after);
            if name.is_empty() || path.is_empty() {
                return None;
            }
            Some(SecretDefinition {
                name,
                kind: cell(line, kind, file),
                file: PathBuf::from(path),
            })
        })
        .collect()
}

/// The rules `fnox proxy rules` prints (fnox 1.48 to 1.50), one line each after the `egress:` and `audit:` lines:
/// `<secret> -> https://<domain> methods=.. paths=.. header=.. env=<VAR>`, a lease as `lease:<name> -> ..`. A rule's
/// `env` can rename the variable, so the secret is read from the line, never taken from the variable's name. A line
/// of another form is skipped.
fn parse_rules(output: &str) -> Vec<ProxyRule> {
    output
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let source = words.next()?;
            if words.next()? != "->" {
                return None;
            }
            let target = words.next()?;
            let domain = target.strip_prefix("https://").unwrap_or(target).trim_end_matches('/');
            let variable = words.find_map(|word| word.strip_prefix("env="))?;
            if domain.is_empty() || variable.is_empty() {
                return None;
            }
            let source = match source.strip_prefix("lease:") {
                Some(name) => RuleSource::Lease { name: name.into() },
                None => RuleSource::Secret { name: source.into() },
            };
            Some(ProxyRule {
                source,
                domain: domain.to_string(),
                variable: variable.to_string(),
            })
        })
        .collect()
}

/// pi's environment behind the proxy: `FNOX_*` variables only as the daemon's base environment has them, so a
/// repository's `mise.toml` can't pick fnox's profile or config.
pub fn strip_workspace_variables(env: &mut Env, base: &Env) {
    env.retain(|key, _| !key.starts_with("FNOX_"));
    env.extend(
        base.iter()
            .filter(|(key, _)| key.starts_with("FNOX_"))
            .map(|(k, v)| (k.clone(), v.clone())),
    );
}

/// A secret a proxy rule names that fnox couldn't resolve when it started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unresolved {
    pub secret: String,
    /// fnox's reason, when it printed one.
    pub reason: Option<String>,
}

/// fnox's startup warnings, read from the session's stderr line by line. Reasons come before the line naming the
/// secret as unset:
///
/// ```text
/// WARN fnox_core::secret_resolver: Error resolving secret 'BAD': Provider 'nope' not configured in profile 'default'
/// Warning: Secret 'MISSING' not found and no default provided
/// WARN fnox::commands::proxy: fnox proxy: 'MISSING' is not set; requests that need it are refused until it is (...)
/// ```
#[derive(Debug, Default)]
pub struct StartupLog {
    reasons: Vec<(String, String)>,
    pub unresolved: Vec<Unresolved>,
}

impl StartupLog {
    /// Reads one stderr line; true when it named another unresolved secret.
    pub fn read(&mut self, line: &str) -> bool {
        let line = strip_ansi(line);
        if let Some((secret, reason)) = after(&line, "Error resolving secret '").and_then(|r| r.split_once("': ")) {
            self.reasons.push((secret.to_string(), reason.trim().to_string()));
            return false;
        }
        if let Some((secret, reason)) = after(&line, "Warning: Secret '").and_then(|r| r.split_once("' ")) {
            self.reasons.push((secret.to_string(), reason.trim().to_string()));
            return false;
        }
        let Some(secret) = after(&line, "fnox proxy: '")
            .and_then(|r| r.split_once("' is not set;"))
            .map(|(secret, _)| secret.to_string())
        else {
            return false;
        };
        if self.unresolved.iter().any(|u| u.secret == secret) {
            return false;
        }
        let reason = self
            .reasons
            .iter()
            .rev()
            .find(|(name, _)| *name == secret)
            .map(|(_, reason)| shorten(reason));
        self.unresolved.push(Unresolved { secret, reason });
        true
    }

    /// The conversation's notice: which secrets are missing and what that means.
    pub fn notice(&self) -> Option<String> {
        if self.unresolved.is_empty() {
            return None;
        }
        let list = self
            .unresolved
            .iter()
            .map(|u| match &u.reason {
                Some(reason) => format!("{} ({reason})", u.secret),
                None => u.secret.clone(),
            })
            .collect::<Vec<_>>()
            .join("; ");
        Some(format!(
            "fnox couldn't read these secrets when this session started: {list}. Requests that need them are refused \
             until fnox can read them."
        ))
    }

    /// The status line entry: short, for an editor's status area.
    pub fn status(&self) -> Option<String> {
        match self.unresolved.len() {
            0 => None,
            1 => Some("fnox: 1 secret unavailable".into()),
            n => Some(format!("fnox: {n} secrets unavailable")),
        }
    }
}

fn after<'a>(line: &'a str, marker: &str) -> Option<&'a str> {
    line.find(marker).map(|at| &line[at + marker.len()..])
}

fn shorten(reason: &str) -> String {
    const MAX: usize = 200;
    match reason.char_indices().nth(MAX) {
        Some((at, _)) => format!("{}…", &reason[..at]),
        None => reason.to_string(),
    }
}

/// Text without terminal color codes: fnox colors its log lines even when stderr isn't a terminal.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::sandbox::{Rule, Source, Target};

    /// fnox 1.48's startup output with a missing secret and a provider error, colors included.
    #[test]
    fn reads_fnox_startup_warnings() {
        let mut log = StartupLog::default();
        let lines = [
            "\u{1b}[2m2026-11-18T18:45:38.441779Z\u{1b}[0m \u{1b}[33m WARN\u{1b}[0m \u{1b}[2mfnox_core::secret_resolver\u{1b}[0m\u{1b}[2m:\u{1b}[0m Error resolving secret 'BAD': Provider 'nope' not configured in profile 'default'",
            "  (provider not defined in any config file)",
            "Warning: Secret 'MISSING_ONE' not found and no default provided",
            "\u{1b}[2m2026-11-18T18:45:38.442312Z\u{1b}[0m \u{1b}[33m WARN\u{1b}[0m \u{1b}[2mfnox::commands::proxy\u{1b}[0m\u{1b}[2m:\u{1b}[0m fnox proxy: 'MISSING_ONE' is not set; requests that need it are refused until it is (for example, run `fnox set MISSING_ONE`)",
            "2026-11-18T18:45:38.442321Z  WARN fnox::commands::proxy: fnox proxy: 'BAD' is not set; requests that need it are refused until it is (for example, run `fnox set BAD`)",
            "2026-11-18T18:45:38.550131Z  WARN fnox::commands::proxy: fnox proxy is not sandboxing the command; same-user code may bypass the proxy (see --sandbox)",
            "proxied request method=POST domain=\"api.example.com\" path=/ injected=[]",
        ];
        let named: Vec<bool> = lines.iter().map(|l| log.read(l)).collect();
        assert_eq!(named, [false, false, false, true, true, false, false]);
        assert_eq!(
            log.unresolved,
            [
                Unresolved {
                    secret: "MISSING_ONE".into(),
                    reason: Some("not found and no default provided".into()),
                },
                Unresolved {
                    secret: "BAD".into(),
                    reason: Some("Provider 'nope' not configured in profile 'default'".into()),
                },
            ]
        );
        assert!(!log.read(lines[4]), "a repeated warning isn't new");
        assert_eq!(log.status().as_deref(), Some("fnox: 2 secrets unavailable"));
        let notice = log.notice().unwrap();
        assert!(
            notice.contains("MISSING_ONE (not found and no default provided); BAD (Provider"),
            "{notice}"
        );
        assert_eq!(StartupLog::default().notice(), None);
    }

    /// fnox's daemon guide: `FNOX_DAEMON_SOCKET_DIR` when absolute, `$XDG_RUNTIME_DIR/fnox`, the per-user temp folder's
    /// `fnox-<uid>`, and `/tmp/fnox-<uid>` at both its names; a relative pin is ignored, as fnox ignores it.
    #[test]
    fn daemon_socket_folders() {
        let env: Env = [
            ("FNOX_DAEMON_SOCKET_DIR".to_string(), "/pinned/fnox".to_string()),
            ("XDG_RUNTIME_DIR".to_string(), "/run/user/501".to_string()),
            ("TMPDIR".to_string(), "/ignored".to_string()),
        ]
        .into();
        let socket = DaemonSocket::new(&env, 501, Some(Path::new("/var/folders/x/T")));
        assert_eq!(
            socket.folders,
            [
                PathBuf::from("/pinned/fnox"),
                "/run/user/501/fnox".into(),
                "/var/folders/x/T/fnox-501".into(),
                "/tmp/fnox-501".into(),
                "/private/tmp/fnox-501".into(),
            ]
        );
        let relative: Env = [("FNOX_DAEMON_SOCKET_DIR".to_string(), "run/fnox".to_string())].into();
        assert_eq!(
            DaemonSocket::new(&relative, 7, None).folders,
            [PathBuf::from("/tmp/fnox-7"), "/private/tmp/fnox-7".into()]
        );
    }

    #[test]
    fn wraps_the_command() {
        let proxy = Proxy {
            program: Program {
                program: "/bin/fnox".into(),
                args: vec!["-P".into(), "agent".into()],
            },
            decided: Decided::for_tests(Path::new("/w")),
            folder: PathBuf::new(),
            env: Env::new(),
            rules: vec![],
            secrets: vec![],
            daemon: Default::default(),
        };
        let argv = || vec!["pi".into(), "--mode".into(), "rpc".into()];
        assert_eq!(
            proxy.wrap(argv(), Reading::Direct)[3..6],
            ["--non-interactive", "--no-daemon", "proxy"]
        );
        assert_eq!(
            proxy.wrap(argv(), Reading::AsConfigured),
            [
                "/bin/fnox",
                "-P",
                "agent",
                "--non-interactive",
                "proxy",
                "run",
                "--no-sandbox",
                "--",
                "pi",
                "--mode",
                "rpc"
            ]
        );
    }

    /// A `fnox get` with the user's own file, above the project `app`, whose daemon is stuck; `meanwhile` happens while the
    /// first try waits. What it came to, and the process that waited.
    async fn stalled_get(
        meanwhile: impl FnOnce(&crate::project::place::tests::Disk),
    ) -> (Result<String, LaunchError>, nix::unistd::Pid) {
        let disk = crate::project::place::tests::Disk::new();
        let app = disk.repository("app");
        let own = disk.root.join("own");
        std::fs::create_dir(&own).unwrap();
        std::fs::write(own.join("fnox.toml"), "").unwrap();
        let script = "case \"$*\" in config-files) [ \"$PWD\" = / ] || echo \"$OWN\" ;; *--no-daemon*) echo value ;; \
                      *clear*) ;; *) sleep 300 & echo $! > waiting; wait ;; esac";
        let env = [
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ("OWN".to_string(), own.join("fnox.toml").to_string_lossy().into_owned()),
        ];
        let proxy = Proxy {
            program: Program {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), script.into(), "fnox".into()],
            },
            folder: disk.root.clone(),
            env: env.into(),
            rules: vec![],
            secrets: vec![],
            daemon: Default::default(),
            decided: Decided {
                home: disk.root.clone(),
                ..Decided::for_tests(&app)
            },
        };
        let basis = crate::launch::basis::tests::basis(&app, Some(proxy.clone()));
        let waiting = || {
            std::fs::read_to_string(disk.root.join("waiting"))
                .ok()?
                .trim()
                .parse()
                .ok()
        };
        let replaced = async {
            while waiting().is_none() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            meanwhile(&disk);
        };
        let (got, ()) = tokio::join!(proxy.get("TOKEN", &basis, Cache::Use), replaced);
        (got, nix::unistd::Pid::from_raw(waiting().unwrap()))
    }

    /// The user's own secret, for no checkout: each try decides again that only their own files count.
    #[tokio::test]
    async fn an_own_get_reads_only_the_users_own_files_each_time() {
        let get = async |meanwhile: fn(&Path)| {
            let dir = tempfile::tempdir().unwrap();
            let home = std::fs::canonicalize(dir.path()).unwrap();
            let own = home.join("own");
            std::fs::create_dir(&own).unwrap();
            std::fs::write(own.join("fnox.toml"), "").unwrap();
            let script = "case \"$*\" in config-files) [ \"$PWD\" = / ] || echo \"$OWN\" ;; *--no-daemon*) echo value ;; \
                          *clear*) ;; *) touch waiting; exec sleep 300 ;; esac";
            let env = [
                ("PATH".to_string(), "/usr/bin:/bin".to_string()),
                ("OWN".to_string(), own.join("fnox.toml").to_string_lossy().into_owned()),
            ];
            let proxy = Proxy {
                program: Program {
                    program: "/bin/sh".into(),
                    args: vec!["-c".into(), script.into(), "fnox".into()],
                },
                folder: home.clone(),
                env: env.into(),
                rules: vec![],
                secrets: vec![],
                daemon: Default::default(),
                decided: Decided {
                    home: home.clone(),
                    ..Decided::for_tests(&home)
                },
            };
            let changed = async {
                while !home.join("waiting").exists() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                meanwhile(&own);
            };
            tokio::join!(proxy.get_own("TOKEN", Cache::Use), changed).0
        };
        let (same, theirs) = tokio::join!(
            get(|_| {}),
            get(|own| crate::project::place::tests::Disk::git(own, &["init", "-q"]))
        );
        assert_eq!(same.unwrap(), "value");
        assert!(matches!(theirs, Err(FnoxError::NotAlone { .. })), "{theirs:?}");
        // One that was found for a checkout isn't for this.
        let checkout = Proxy {
            program: Program {
                program: "/usr/bin/true".into(),
                args: vec![],
            },
            folder: "/h/app".into(),
            env: Env::new(),
            rules: vec![],
            secrets: vec![],
            daemon: Default::default(),
            decided: Decided::for_tests(Path::new("/h/app")),
        };
        assert!(matches!(
            checkout.get_own("TOKEN", Cache::Use).await,
            Err(FnoxError::Changed { .. })
        ));
    }

    /// `fnox get` waiting for a daemon that's stuck is given up with what it started, and read without the daemon, unless
    /// what it's for, or whose files it reads, is another by then. Takes as long as the wait does.
    #[tokio::test]
    async fn a_get_goes_around_a_stuck_daemon() {
        let (same, replaced, theirs) = tokio::join!(
            stalled_get(|_| {}),
            stalled_get(|disk| {
                std::fs::rename(disk.root.join("app"), disk.root.join("away")).unwrap();
                disk.repository("app");
            }),
            stalled_get(|disk| {
                disk.repository("own");
            }),
        );
        assert_eq!(same.0.unwrap(), "value");
        assert!(matches!(replaced.0, Err(LaunchError::Place(_))), "{:?}", replaced.0);
        assert!(
            matches!(theirs.0, Err(LaunchError::Fnox(FnoxError::NotAlone { .. }))),
            "{:?}",
            theirs.0
        );
        for waiting in [same.1, replaced.1, theirs.1] {
            assert!(
                nix::sys::signal::kill(waiting, None).is_err(),
                "what the first try started is gone"
            );
        }
    }

    /// `fnox list --sources` as fnox 1.50 prints it (captured, paths shortened): each secret's name, type, and file.
    /// A `plain` provider prints its value in the provider-key column; that column is never read.
    #[test]
    fn reads_the_secrets_definitions_never_a_value() {
        let output = " Key                      Type                 Source File                   Provider Key                Description    \n \
             CLAUDE_CODE_OAUTH_TOKEN  provider (op)        /h/.config/fnox/config.toml   op://Agent/personal-claude  \n \
             LINEAR_API_KEY           default value        /h/.config/fnox/config.toml                               Linear API key \n \
             B                        provider (plain)     /p/fnox.toml                  SENTINEL-secret-value       \n";
        let secrets = parse_secrets(output);
        assert_eq!(
            secrets,
            [
                SecretDefinition {
                    name: "CLAUDE_CODE_OAUTH_TOKEN".into(),
                    kind: "provider (op)".into(),
                    file: "/h/.config/fnox/config.toml".into()
                },
                SecretDefinition {
                    name: "LINEAR_API_KEY".into(),
                    kind: "default value".into(),
                    file: "/h/.config/fnox/config.toml".into()
                },
                SecretDefinition {
                    name: "B".into(),
                    kind: "provider (plain)".into(),
                    file: "/p/fnox.toml".into()
                },
            ]
        );
        assert!(!format!("{secrets:?}").contains("SENTINEL"));
        assert!(parse_secrets("No secrets defined\n").is_empty());
    }

    /// `fnox proxy rules` as fnox 1.50 prints it (captured): a secret rule, one whose `env` renames the variable, and
    /// a lease rule. Each rule's source, domain, and placeholder variable are read; the variables are listed once.
    #[test]
    fn reads_the_rules() {
        let output = "egress: Strict\naudit: true\n\
            CLAUDE_CODE_OAUTH_TOKEN -> https://api.anthropic.com methods=* paths=* header=authorization env=CLAUDE_CODE_OAUTH_TOKEN\n\
            A -> https://api.example.com methods=* paths=* header=authorization env=B\n\
            GH -> https://api.githubcopilot.com methods=* paths=* header=authorization env=GITHUB_PERSONAL_ACCESS_TOKEN\n\
            GH -> https://api.github.com methods=* paths=* header=authorization env=GITHUB_PERSONAL_ACCESS_TOKEN\n\
            lease:forge -> https://forge.example.com methods=* paths=* header=private-token env=GITLAB_TOKEN credential=GITLAB_TOKEN\n";
        let rules = parse_rules(output);
        let secret = |name: &str| RuleSource::Secret { name: name.into() };
        let rule = |source: RuleSource, domain: &str, variable: &str| ProxyRule {
            source,
            domain: domain.into(),
            variable: variable.into(),
        };
        assert_eq!(
            rules,
            [
                rule(
                    secret("CLAUDE_CODE_OAUTH_TOKEN"),
                    "api.anthropic.com",
                    "CLAUDE_CODE_OAUTH_TOKEN"
                ),
                rule(secret("A"), "api.example.com", "B"),
                rule(secret("GH"), "api.githubcopilot.com", "GITHUB_PERSONAL_ACCESS_TOKEN"),
                rule(secret("GH"), "api.github.com", "GITHUB_PERSONAL_ACCESS_TOKEN"),
                rule(
                    RuleSource::Lease { name: "forge".into() },
                    "forge.example.com",
                    "GITLAB_TOKEN"
                ),
            ]
        );
        let proxy = Proxy {
            program: Program {
                program: "fnox".into(),
                args: vec![],
            },
            folder: PathBuf::new(),
            env: Env::new(),
            rules,
            secrets: vec![],
            daemon: Default::default(),
            decided: Decided::for_tests(Path::new("/w")),
        };
        assert_eq!(
            proxy.variables().collect::<Vec<_>>(),
            [
                "CLAUDE_CODE_OAUTH_TOKEN",
                "B",
                "GITHUB_PERSONAL_ACCESS_TOKEN",
                "GITLAB_TOKEN"
            ]
        );
        assert!(parse_rules("egress: Permissive\naudit: true\n").is_empty());
    }

    #[test]
    fn reports_fnox_s_own_error_line() {
        let stderr = "Error: fnox::secret::not_found (https://fnox.jdx.dev)\n\n  \u{d7} Secret 'X' not found in profile 'default'\n  help: ...\n";
        assert_eq!(first_error(stderr), "Secret 'X' not found in profile 'default'");
        assert_eq!(first_error("boom\n"), "boom");
        assert_eq!(first_error(""), "it printed nothing");
    }

    #[test]
    fn workspace_fnox_variables_are_replaced_by_the_base_ones() {
        let base: Env = [("FNOX_PROFILE".to_string(), "agent".to_string())].into();
        let mut env: Env = [
            ("FNOX_PROFILE".to_string(), "repo".to_string()),
            ("FNOX_CONFIG".to_string(), "/repo/fnox.toml".to_string()),
            ("PATH".to_string(), "/bin".to_string()),
        ]
        .into();
        strip_workspace_variables(&mut env, &base);
        assert_eq!(
            env,
            [
                ("FNOX_PROFILE".to_string(), "agent".to_string()),
                ("PATH".to_string(), "/bin".to_string())
            ]
            .into()
        );
    }

    fn policy(rules: Vec<Rule>, keychain: bool) -> Policy {
        Policy {
            rules,
            keychain,
            services: crate::launch::sandbox::Services::Every {
                source: crate::launch::sandbox::Source::Workspace,
            },
            apps: crate::launch::sandbox::Apps::Closed,
            network: crate::launch::sandbox::Network::Open {
                source: crate::launch::sandbox::Source::Workspace,
            },
            listen: crate::launch::sandbox::Listen::Closed,
            tag: String::new(),
            own_services: Vec::new(),
            lifts: Default::default(),
        }
    }

    fn allow(access: Access, path: &str) -> Rule {
        Rule {
            effect: crate::launch::sandbox::Effect::Allow,
            access: vec![access],
            target: Target::Subpath { path: path.into() },
            source: Source::Workspace,
        }
    }

    #[test]
    fn refuses_a_sandbox_that_can_read_the_keychain() {
        let proxy = Proxy {
            program: Program {
                program: "fnox".into(),
                args: vec![],
            },
            folder: PathBuf::new(),
            env: Env::new(),
            rules: vec![],
            secrets: vec![],
            daemon: Default::default(),
            decided: Decided::for_tests(Path::new("/w")),
        };
        let home = Path::new("/h");
        // Reads are open by default; deny the keychain as the built-in policy does.
        let closed_keychain = Rule {
            effect: crate::launch::sandbox::Effect::Deny,
            access: vec![Access::Read],
            target: Target::Subpath {
                path: "/h/Library/Keychains".into(),
            },
            source: Source::Workspace,
        };
        let ok = policy(vec![allow(Access::Write, "/w/src"), closed_keychain.clone()], false);
        assert!(proxy.check_sandbox(&ok, home).is_ok());
        // A writable fnox file isn't refused: the launch's policy closes it (`launch/sandbox/resolve.rs`).
        let writable = policy(vec![allow(Access::Write, "/w"), closed_keychain.clone()], false);
        assert!(proxy.check_sandbox(&writable, home).is_ok());
        let exposed = policy(
            vec![closed_keychain.clone(), allow(Access::Read, "/h/Library/Keychains")],
            false,
        );
        assert!(matches!(
            proxy.check_sandbox(&exposed, home),
            Err(FnoxError::Keychain {
                opened_by: KeychainOpener::Read { from: None }
            })
        ));
        let services = policy(vec![closed_keychain.clone()], true);
        assert!(matches!(
            proxy.check_sandbox(&services, home),
            Err(FnoxError::Keychain { .. })
        ));
        // The rule that opened it is named: the preset's keychain login, with the file that set it.
        let preset_login = Rule {
            source: Source::Preset {
                preset: "pi-claude-code".into(),
                from: Provenance::File {
                    path: "/h/.config/piton/config.local.toml".into(),
                },
            },
            ..allow(Access::Read, "/h/Library/Keychains")
        };
        let by_preset = policy(vec![closed_keychain, preset_login], true);
        let refusal = proxy.check_sandbox(&by_preset, home).unwrap_err();
        assert!(matches!(
            &refusal,
            FnoxError::Keychain { opened_by: KeychainOpener::Preset { preset, .. } } if preset == "pi-claude-code"
        ));
        let message = refusal.to_string();
        assert!(
            message.contains("login = \"keychain\"") && message.contains("config.local.toml"),
            "{message}"
        );
    }
}
