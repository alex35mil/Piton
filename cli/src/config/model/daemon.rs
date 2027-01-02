//! The daemon's options: the host file (`config.host[.local].toml`) with the daemon's defaults applied. Only the host
//! file can stop the daemon from starting.

use std::path::{Path, PathBuf};

use super::{
    duration::{ConfigDuration, Timeout},
    host::HostFile,
    paths::{Paths, expand_home},
};

/// How the daemon runs: the host file with defaults applied.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    /// Unix socket of the daemon. Its folder is the state folder the sandbox closes. Moving it is for tests and
    /// development, in debug builds only ([`Build`]): the Mac app connects only to the default, and Piton Dev only to
    /// the dev instance's (`Instance` in PitonKit), so a daemon on any other socket runs without an app.
    pub socket: PathBuf,
    /// A `development.socket` the host file sets that this build ignores: release builds always use the default.
    pub ignored_socket: Option<PathBuf>,
    /// Daemon log file (appended). Lines also go to stderr.
    pub log: Option<PathBuf>,
    /// Hold the Mac awake while sessions are live.
    pub keep_awake: bool,
    /// Where the user wants the daily backups (`[backups] folder`); none: [`DaemonConfig::backup_folder`] says where.
    pub chosen_backup_folder: Option<PathBuf>,
    pub pi: PiConfig,
    pub env: EnvConfig,
    pub stop: StopConfig,
    /// How much of the Mac's memory one command's processes may use together, in percent.
    pub bash_memory_percent: u8,
    /// How long an approval (the block question about a command, the network question about a held connection) waits
    /// for the user before the action doesn't happen (`agent/block.rs`).
    pub approval_timeout: Timeout,
    /// The external programs piton runs; whether each is used depends on what's installed (`crate::integrations`).
    pub integrations: IntegrationsConfig,
    pub logging: LoggingConfig,
    /// Folders whose workspaces the native apps may browse and start sessions in. None by default: the apps can't
    /// start sessions until the owner lists some. `piton attach` and the CLI aren't limited. A leading `~/` is
    /// expanded.
    pub roots: Vec<String>,
    /// Projects the apps offer first when creating a session, in order, as written (`~/` expanded where they're read).
    pub favorites: Vec<String>,
    /// Where the widgets' bars turn yellow and red.
    pub zones: ZonesConfig,
    /// The pairs runs' verbs are picked from (`[workspace.runs.verbs]`).
    pub verbs: crate::session::runs::Verbs,
    /// The kinds of flags a session can have (`[sessions.flags]`), in order (`flag_order`).
    pub flags: crate::session::flag::FlagKinds,
    /// The words sessions show for their status (`[sessions.status_labels]`).
    pub status_labels: crate::session::status_labels::StatusLabels,
    /// Whether notifications are pushed, and through which relay (`[notifications.push]`).
    pub push: crate::notifications::PushDelivery,
    /// How long one is held while the user seems to be at its session.
    pub notification_hold: std::time::Duration,
    /// Where configuration lives: home and the global tier.
    pub paths: Paths,
}

/// The widgets' `zones` with their defaults: each bar's thresholds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZonesConfig {
    /// The context window. Tuned for 1M-token windows, where pi compacts at about 98% (its 16k reserve): 80% is 800k
    /// tokens, time to wrap up; 90% leaves about 84k before compaction.
    pub context: Zones,
    /// The account's 5-hour and weekly limits.
    pub limits: Zones,
}

impl Default for ZonesConfig {
    fn default() -> Self {
        Self::new(&super::host::WidgetsTable::default())
    }
}

impl ZonesConfig {
    pub fn new(table: &super::host::WidgetsTable) -> Self {
        Self {
            context: Zones {
                warning: table.context.zones.warning.unwrap_or(80),
                danger: table.context.zones.danger.unwrap_or(90),
            },
            limits: Zones {
                warning: table.limits.zones.warning.unwrap_or(70),
                danger: table.limits.zones.danger.unwrap_or(90),
            },
        }
    }
}

/// One bar's thresholds in percent: yellow from `warning`, red from `danger` (`HostFile::check`: `warning < danger`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Zones {
    pub warning: u8,
    pub danger: u8,
}

/// The `view` protocol over WebSocket on this Mac's tailnet addresses, for the owner's other devices: served while
/// Tailscale is used.
#[derive(Debug, Clone)]
pub struct TailnetConfig {
    pub port: u16,
    /// How often to ping each client; one that answers none of three pings in a row is dropped.
    pub heartbeat: ConfigDuration,
    /// While Tailscale isn't up (not started yet at login, logged out), how often to try again to listen.
    pub retry: ConfigDuration,
}

/// Host logging: the daemon, the Mac app, and the phone-log collector. The apps and `piton logging` switch it at runtime
/// until the daemon restarts; this is what it starts with and returns to when a timed switch expires.
#[derive(Debug, Clone, Default)]
pub struct LoggingConfig {
    pub mode: crate::logging::Mode,
}

#[derive(Debug, Clone)]
pub struct PiConfig {
    /// pi executable and leading arguments; piton adds `--mode rpc`, then `args`, then session arguments.
    pub command: Vec<String>,
    pub args: Vec<String>,
    /// `[pi] package`, `~` expanded: the pi package's folder instead of the bundled one.
    pub package: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct EnvConfig {
    /// Start from the login shell's environment (captured once at daemon start) instead of the daemon's own.
    pub login_shell: bool,
}

/// `[integrations]`: one setting per external program, and how the apps are served on the tailnet.
#[derive(Debug, Clone)]
pub struct IntegrationsConfig {
    pub mise: IntegrationConfig,
    pub fnox: IntegrationConfig,
    pub tailscale: IntegrationConfig,
    /// The rest of `[integrations.tailscale]`.
    pub tailnet: TailnetConfig,
}

#[derive(Debug, Clone)]
pub struct IntegrationConfig {
    pub choice: IntegrationChoice,
    /// The executable and leading arguments, found through the login shell's PATH.
    pub command: Vec<String>,
}

/// Whether to use an integration: `enabled` in the file, or unset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntegrationChoice {
    /// Unset: used when it's installed, off otherwise.
    Auto,
    /// `enabled = true`: used, and an error when it isn't installed.
    On,
    /// `enabled = false`.
    Off,
}

impl IntegrationConfig {
    fn new(table: super::host::IntegrationTable, name: &str) -> Self {
        Self {
            choice: match table.enabled {
                None => IntegrationChoice::Auto,
                Some(true) => IntegrationChoice::On,
                Some(false) => IntegrationChoice::Off,
            },
            command: table.command.unwrap_or_else(|| vec![name.into()]),
        }
    }
}

#[derive(Debug, Clone)]
pub struct StopConfig {
    /// After closing pi's stdin, how long pi may take before SIGTERM.
    pub terminate_after: ConfigDuration,
    /// After SIGTERM, how long before SIGKILL.
    pub kill_after: ConfigDuration,
}

/// The kind of build running: whether the daemon's socket may be moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Build {
    /// `cargo build`, as the tests run it: the socket may be moved (`socket`, `--socket`, `PITON_SOCKET`).
    Debug,
    /// `cargo install`, the installed `piton`: the socket, and so the state folder the sandbox closes, is always the
    /// default. A moved socket would close its whole folder to every sandboxed session (`/tmp`, or the home folder).
    Release,
}

impl Build {
    pub const CURRENT: Build = match cfg!(debug_assertions) {
        true => Build::Debug,
        false => Build::Release,
    };
}

/// Where the daemon's socket is when nothing moves it.
pub fn default_socket(home: &Path) -> PathBuf {
    home.join(".local/state/piton/piton.sock")
}

/// The dev instance's folder (`crate::dev`): a branch's daemon beside the installed one.
pub fn dev_root(home: &Path) -> PathBuf {
    home.join(".local/state/piton-dev")
}

/// The dev instance's state folder, inside its folder `root`.
pub fn dev_state_dir(root: &Path) -> PathBuf {
    root.join("state")
}

/// Every instance's state folder on this host, the installed daemon's and the dev one's. Each holds a control socket
/// that starts host sessions, so every sandbox closes them all, whichever daemon starts it.
pub fn instance_state_dirs(home: &Path) -> [PathBuf; 2] {
    [home.join(".local/state/piton"), dev_state_dir(&dev_root(home))]
}

impl DaemonConfig {
    /// The defaults, overridden by the host file, for this build.
    pub fn new(host: &HostFile, paths: Paths) -> Self {
        Self::for_build(host, paths, Build::CURRENT)
    }

    /// The defaults, overridden by the host file, as `build` reads it.
    pub fn for_build(host: &HostFile, paths: Paths, build: Build) -> Self {
        let home = paths.home.clone();
        let host = host.clone();
        let configured = host.development.socket.map(|s| expand_home(&s, &home));
        let (socket, ignored_socket) = match (build, configured) {
            (Build::Debug, Some(socket)) => (socket, None),
            (Build::Release, Some(socket)) => (default_socket(&home), Some(socket)),
            (Build::Debug | Build::Release, None) => (default_socket(&home), None),
        };
        Self {
            socket,
            ignored_socket,
            push: host.notifications.push(),
            notification_hold: match (build, host.development.notification_hold) {
                (Build::Debug, Some(hold)) => hold.get(),
                (Build::Debug, None) | (Build::Release, _) => crate::notifications::held::HOLD,
            },
            log: Some(
                host.logging
                    .file
                    .map(|l| expand_home(&l, &home))
                    .unwrap_or_else(|| crate::logging::root().join("daemon/current.log")),
            ),
            keep_awake: host.daemon.keep_awake.unwrap_or(true),
            chosen_backup_folder: host.backups.folder.map(|f| expand_home(&f, &home)),
            pi: PiConfig {
                command: host.pi.command.unwrap_or_else(|| vec!["pi".into()]),
                args: host.pi.args.unwrap_or_default(),
                package: host.pi.package.map(|p| expand_home(&p, &home)),
            },
            env: EnvConfig {
                login_shell: host.daemon.login_shell.unwrap_or(true),
            },
            stop: StopConfig {
                terminate_after: host
                    .pi
                    .stop
                    .terminate_after
                    .unwrap_or(ConfigDuration::from_millis(15_000)),
                kill_after: host.pi.stop.kill_after.unwrap_or(ConfigDuration::from_millis(3_000)),
            },
            bash_memory_percent: host.tools.bash.memory_percent.unwrap_or(50),
            approval_timeout: host
                .approvals
                .timeout
                .unwrap_or(Timeout::After(ConfigDuration::from_millis(600_000))),
            integrations: IntegrationsConfig {
                tailscale: IntegrationConfig::new(host.integrations.tailscale.integration(), "tailscale"),
                tailnet: TailnetConfig {
                    port: host.integrations.tailscale.port.unwrap_or(7357),
                    heartbeat: host
                        .integrations
                        .tailscale
                        .heartbeat
                        .unwrap_or(ConfigDuration::from_millis(10_000)),
                    retry: host
                        .integrations
                        .tailscale
                        .retry
                        .unwrap_or(ConfigDuration::from_millis(10_000)),
                },
                mise: IntegrationConfig::new(host.integrations.mise, "mise"),
                fnox: IntegrationConfig::new(host.integrations.fnox, "fnox"),
            },
            logging: LoggingConfig {
                mode: host.logging.default_level.unwrap_or_default(),
            },
            roots: host.projects.folders.unwrap_or_default(),
            favorites: host.projects.favorites.unwrap_or_default(),
            zones: ZonesConfig::new(&host.workspace.widgets),
            verbs: crate::session::runs::Verbs::new(
                host.workspace.runs.verbs.built_in.unwrap_or(true),
                host.workspace.runs.verbs.custom.as_deref().unwrap_or_default(),
            ),
            flags: crate::session::flag::FlagKinds::new(host.sessions.flags)
                .ordered(&host.sessions.flag_order.unwrap_or_default()),
            status_labels: crate::session::status_labels::StatusLabels::new(host.sessions.status_labels),
            paths,
        }
    }

    /// Only defaults: no host file sets anything.
    pub fn defaults(paths: Paths) -> Self {
        Self::new(&HostFile::default(), paths)
    }

    /// Only defaults, for this user's home and its default global tier.
    #[cfg(test)]
    pub fn for_tests() -> Self {
        let home = super::paths::home();
        Self::defaults(Paths {
            global: home.join(".config/piton"),
            home,
        })
    }

    /// A host file's text with the defaults applied, for a fixed home.
    #[cfg(test)]
    pub fn from_host_toml(text: &str) -> Self {
        let host: HostFile = toml::from_str(text).expect("a valid host file");
        Self::new(
            &host,
            Paths {
                home: "/h".into(),
                global: "/h/.config/piton".into(),
            },
        )
    }

    /// The daemon's state folder: next to its socket, closed to every sandbox. Always `~/.local/state/piton` in a
    /// release build; a debug build's moved socket moves it too.
    pub fn state_dir(&self) -> PathBuf {
        self.socket
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.paths.home.join(".local/state/piton"))
    }

    /// The folder the daily backups go to: the state folder unless the user chose one.
    pub fn backup_folder(&self) -> PathBuf {
        self.chosen_backup_folder.clone().unwrap_or_else(|| self.state_dir())
    }

    /// The host's state database.
    pub fn state_db(&self) -> PathBuf {
        self.state_dir().join(crate::state::FILE)
    }

    /// The socket sandboxed pis reach the daemon on (see `agent/`).
    pub fn agent_socket(&self) -> PathBuf {
        self.state_dir().join(crate::agent::FILE)
    }

    /// The folder the Assistant runs in: Piton's own, outside the state folder the sandbox closes. With the default
    /// socket, `$XDG_DATA_HOME/piton/chat` of the daemon's environment `env`, else `~/.local/share/piton/chat`. A moved
    /// socket (debug builds only) takes it along, as `chat` beside the state folder, so another daemon never works in
    /// the installed one's.
    pub fn app_chat_folder(&self, env: &crate::launch::Env) -> PathBuf {
        if self.socket != default_socket(&self.paths.home) {
            return self.state_dir().with_file_name("chat");
        }
        env.get("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .unwrap_or_else(|| self.paths.home.join(".local/share"))
            .join("piton/chat")
    }

    /// What the daemon log and `piton config check` say when this build ignores the host file's `socket`.
    pub fn ignored_socket_note(&self) -> Option<String> {
        self.ignored_socket.as_ref().map(|ignored| {
            format!(
                "`development.socket` = {} in config.host.toml is for tests and development: this release build uses {}",
                ignored.display(),
                self.socket.display()
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_chat_runs_in_piton_s_data_folder_or_beside_a_moved_state_folder() {
        let config = |text: &str| {
            let paths = Paths {
                home: "/h".into(),
                global: "/h/.config/piton".into(),
            };
            DaemonConfig::for_build(&toml::from_str(text).unwrap(), paths, Build::Debug)
        };
        let env = |vars: &[(&str, &str)]| -> crate::launch::Env {
            vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
        };
        let default = config("");
        let shared = PathBuf::from("/h/.local/share/piton/chat");
        assert_eq!(default.app_chat_folder(&env(&[])), shared);
        assert_eq!(default.app_chat_folder(&env(&[("XDG_DATA_HOME", "relative")])), shared);
        let data = env(&[("XDG_DATA_HOME", "/d")]);
        assert_eq!(default.app_chat_folder(&data), PathBuf::from("/d/piton/chat"));
        let moved = config("[development]\nsocket = \"/x/state/piton.sock\"\n");
        assert_eq!(moved.app_chat_folder(&data), PathBuf::from("/x/chat"));
    }

    /// A moved socket moves the state folder the sandbox closes: only a debug build (the tests') may do it.
    #[test]
    fn only_debug_builds_move_the_socket() {
        let host: HostFile = toml::from_str("[development]\nsocket = \"/tmp/x.sock\"\n").unwrap();
        let paths = || Paths {
            home: "/h".into(),
            global: "/h/.config/piton".into(),
        };
        let debug = DaemonConfig::for_build(&host, paths(), Build::Debug);
        assert_eq!(debug.socket, PathBuf::from("/tmp/x.sock"));
        assert_eq!(debug.ignored_socket, None);
        assert_eq!(debug.ignored_socket_note(), None);

        let release = DaemonConfig::for_build(&host, paths(), Build::Release);
        assert_eq!(release.socket, PathBuf::from("/h/.local/state/piton/piton.sock"));
        assert_eq!(release.state_dir(), PathBuf::from("/h/.local/state/piton"));
        assert_eq!(release.ignored_socket, Some(PathBuf::from("/tmp/x.sock")));
        assert!(release.ignored_socket_note().unwrap().contains("/tmp/x.sock"));

        let unset = DaemonConfig::for_build(&HostFile::default(), paths(), Build::Release);
        assert_eq!(unset.socket, PathBuf::from("/h/.local/state/piton/piton.sock"));
        assert_eq!(unset.ignored_socket, None);
    }
}
