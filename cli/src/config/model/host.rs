//! `config.host.toml` and `config.host.local.toml` in the global tier: how the daemon runs on this host, and this
//! host's preferences the apps change. `config.host.local.toml` wins per key. The pi package reads `[development]` on
//! whichever machine pi runs.

use serde::{Deserialize, Serialize};

use super::{
    duration::{ConfigDuration, Timeout},
    tables::{nearer, notifications::NotificationsTable},
};
use crate::session::flag::{FlagKey, FlagKinds, FlagSetting};

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HostFile {
    /// The projects the apps offer.
    #[serde(default, skip_serializing_if = "ProjectsTable::is_empty")]
    pub projects: ProjectsTable,
    /// How the daemon itself runs.
    #[serde(default, skip_serializing_if = "DaemonTable::is_empty")]
    pub daemon: DaemonTable,
    /// The copy of Piton's own data that the daemon makes every day.
    #[serde(default, skip_serializing_if = "BackupsTable::is_empty")]
    pub backups: BackupsTable,
    /// What Piton logs on this host.
    #[serde(default, skip_serializing_if = "LoggingTable::is_empty")]
    pub logging: LoggingTable,
    /// The questions Piton asks you before something happens.
    #[serde(default, skip_serializing_if = "ApprovalsTable::is_empty")]
    pub approvals: ApprovalsTable,
    /// How the daemon runs pi.
    #[serde(default, skip_serializing_if = "PiTable::is_empty")]
    pub pi: PiTable,
    /// The limits this Mac sets on the agent's tools; how they behave in a project is `config.toml`'s.
    #[serde(default, skip_serializing_if = "ToolsTable::is_empty")]
    pub tools: ToolsTable,
    /// What you can do with your sessions, the same in every project; how a project's sessions start is `config.toml`'s.
    #[serde(default, skip_serializing_if = "SessionsTable::is_empty")]
    pub sessions: SessionsTable,
    /// What a session's view shows that the daemon decides, the same on every device; the rest is the client file's.
    #[serde(default, skip_serializing_if = "WorkspaceTable::is_empty")]
    pub workspace: WorkspaceTable,
    /// The external programs piton runs, each used only when enabled and available.
    #[serde(default, skip_serializing_if = "IntegrationsTable::is_empty")]
    pub integrations: IntegrationsTable,
    /// How Piton tells your devices, Macs included, that a session needs you.
    #[serde(default, skip_serializing_if = "NotificationsTable::is_empty")]
    pub notifications: NotificationsTable,
    /// What Piton's MCP server (`piton mcp`) may do outside a Piton session.
    #[serde(default, skip_serializing_if = "McpServerTable::is_empty")]
    pub mcp_server: McpServerTable,
    /// Switches for developing Piton itself.
    #[serde(default, skip_serializing_if = "DevelopmentTable::is_empty")]
    pub development: DevelopmentTable,
}

/// `[projects]`: the projects the apps offer.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectsTable {
    /// Where the apps may browse and start sessions (`["~/Projects"]`); none until you list some. `piton attach` and
    /// the CLI aren't limited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folders: Option<Vec<String>>,
    /// Projects the apps' new-session picker offers first (`["~/Projects/app"]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favorites: Option<Vec<String>>,
}

/// `[daemon]`: how the daemon itself runs.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DaemonTable {
    /// Hold the Mac awake while sessions are live. Default: true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_awake: Option<bool>,
    /// Start each session's environment from `$SHELL -l`, whose PATH the integrations' commands are found through too.
    /// Default: true. Applies when the daemon restarts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_shell: Option<bool>,
}

/// `[backups]`: the copy of Piton's own data (its database, items' files, chats' memory) that the daemon makes every day.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BackupsTable {
    /// The folder that gets them, in `piton-backups`, which every sandboxed session is closed to
    /// (`"/Volumes/Backup"`). It has to exist. Default: Piton's own folder, `~/.local/state/piton`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

/// `[logging]`: what Piton logs on this host.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LoggingTable {
    /// Host logging's level, `info` or `debug`, when nothing overrides it: `piton logging` and the apps switch it until the
    /// switch expires or the daemon restarts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_level: Option<crate::logging::Mode>,
    /// The daemon's log file (five files, 2 MiB each). Default: `~/.local/state/piton/logs/daemon/current.log`.
    /// Applies when the daemon restarts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// `[approvals]`: the questions Piton asks before something happens (a blocked command, a held connection).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApprovalsTable {
    /// How long an approval waits for an answer before the action doesn't happen; `"never"` waits. Default: `"10m"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<Timeout>,
}

/// `[sessions]`: what the user can do with their sessions, whatever the project:
///
/// ```toml
/// [sessions]
/// flag_order = ["needs_review", "blocked"]
///
/// [sessions.flags]
/// blocked = { name = "Blocked by Someone", short = "Blocked", color = "red", priority = "low" }
/// monitoring = false
/// ```
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionsTable {
    /// The flags' keys in the order you're offered them, which ⌘1 to ⌘9 follow. One you leave out comes after the ones
    /// you name: the default flags first, then yours as the file has them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flag_order: Option<Vec<FlagKey>>,
    /// Your kinds of flags by key, over the default ones (`needs_decision`, `needs_review`,
    /// `monitoring`, `on_hold`): each entry adds a
    /// flag, or changes the one that has its key; `false` removes it. Sessions and shortcuts
    /// (`app.flag_session_as.on_hold`) name a flag by its key, so its name and color change without them. A session
    /// whose flag is gone keeps its note under a gray flag.
    #[serde(default, skip_serializing_if = "indexmap::IndexMap::is_empty")]
    pub flags: indexmap::IndexMap<FlagKey, FlagSetting>,
    /// The words your sessions show for how they're doing, on every device, in place of Piton's.
    #[serde(default)]
    pub status_labels: crate::session::status_labels::StatusLabelsTable,
}

/// `[workspace]`: what the daemon decides about a session's view. The client file's `[workspace]` has what each device
/// decides.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceTable {
    /// A run's line in the conversation.
    #[serde(default, skip_serializing_if = "RunsTable::is_empty")]
    pub runs: RunsTable,
    /// The session's widgets.
    #[serde(default, skip_serializing_if = "WidgetsTable::is_empty")]
    pub widgets: WidgetsTable,
}

/// `[workspace.runs]`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunsTable {
    /// The verbs a run's line shows (`Brewing coffee`, then `Brewed coffee`), picked per run.
    #[serde(default, skip_serializing_if = "VerbsTable::is_empty")]
    pub verbs: VerbsTable,
}

/// `[workspace.runs.verbs]`: the pairs a run's verbs are picked from (`session/runs.rs`):
///
/// ```toml
/// [workspace.runs.verbs]
/// built_in = true                                 # pick from Piton's own too; unset: true
/// custom = [["Brewing coffee", "Brewed coffee"]]  # [active, done]
/// ```
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerbsTable {
    /// `true` (the default): Piton's own verbs are picked from too; `false`: only yours.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub built_in: Option<bool>,
    /// Your pairs of `[active, done]` verbs (`["Brewing coffee", "Brewed coffee"]`); one is picked per run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<Vec<[String; 2]>>,
}

/// `[workspace.widgets]`: where the widgets' bars turn yellow and red, in percent of what they measure:
///
/// ```toml
/// [workspace.widgets.context.zones]  # the context window; unset: 80 and 90
/// warning = 80
/// danger = 90
/// [workspace.widgets.limits.zones]   # the account's 5-hour and weekly limits; unset: 70 and 90
/// warning = 70
/// danger = 90
/// ```
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WidgetsTable {
    /// The Context widget.
    #[serde(default, skip_serializing_if = "WidgetTable::is_empty")]
    pub context: WidgetTable,
    /// The Limits widget.
    #[serde(default, skip_serializing_if = "WidgetTable::is_empty")]
    pub limits: WidgetTable,
}

/// One widget's settings.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WidgetTable {
    /// Where its bars turn yellow and red, in percent. Default: 80 and 90 for the context window, 70 and 90 for the limits.
    #[serde(default, skip_serializing_if = "ZoneTable::is_empty")]
    pub zones: ZoneTable,
}

/// A bar's thresholds: from `warning` percent it's yellow, from `danger` red.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ZoneTable {
    /// From this percent the bar is yellow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<u8>,
    /// From this percent the bar is red.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub danger: Option<u8>,
}

/// `[mcp_server]`: what `piton mcp`, Piton's MCP server, may do when it runs outside a Piton session (in an editor or
/// another tool). Inside a session every change is asked of the user instead.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct McpServerTable {
    /// Whether the server may change settings outside a session. `false` (the default): it only reads. `true`: it may also
    /// change settings that don't decide what an agent may do (`[chats]`, `[workflows.branches]`, `[workflows]`, `[rules]`,
    /// `[tools.web_search]`, the client file); never `[sandbox]`, `[tools.permissions]`, `[workers]`, `[trust]`,
    /// `[sessions]`, `[models]`, `[tracker]`, `[forge]`, or this file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_configuration_changes: Option<bool>,
}

/// `[development]`: switches for developing Piton itself, documented in docs/development.md.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DevelopmentTable {
    /// The daemon's socket: a test override, read by debug builds only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket: Option<String>,
    /// How long a notification is held while you seem to be at its session: a test override, read by debug builds only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notification_hold: Option<ConfigDuration>,
    /// In a development install (the pi package running from a git checkout of piton), a shipped Deliverable ends with an
    /// analysis of the session for workflow problems. Default: true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_analysis: Option<bool>,
}

/// How the daemon runs pi.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PiTable {
    /// pi's executable, and arguments for its every run: sessions, and one-off runs such as writing a title. Default:
    /// `["pi"]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    /// Arguments added only when pi runs a session, after `--mode rpc`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    /// The pi package's folder, instead of the one bundled with Piton: a development install's checkout `pi/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// How a session's pi is stopped.
    #[serde(default, skip_serializing_if = "StopTable::is_empty")]
    pub stop: StopTable,
}

/// `[pi.stop]`: how a session's pi is stopped.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StopTable {
    /// After closing pi's stdin, how long before SIGTERM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminate_after: Option<ConfigDuration>,
    /// After SIGTERM, how long before SIGKILL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kill_after: Option<ConfigDuration>,
}

/// `[tools]`: the limits this Mac sets on the agent's tools.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolsTable {
    /// The bash tool.
    #[serde(default, skip_serializing_if = "BashTable::is_empty")]
    pub bash: BashTable,
}

/// `[tools.bash]`: the bash tool's memory limit. Its time limit is `config.toml`'s, which a project may set.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BashTable {
    /// How much of this Mac's memory the processes of one command may use together, in percent: a bash command of the
    /// agent's, or your own `!` command. A command over it is stopped with everything it started, and its result says
    /// so. Default: 50.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_percent: Option<u8>,
}

/// `[integrations.<name>]` for each external program.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IntegrationsTable {
    #[serde(default, skip_serializing_if = "IntegrationTable::is_empty")]
    pub mise: IntegrationTable,
    #[serde(default, skip_serializing_if = "IntegrationTable::is_empty")]
    pub fnox: IntegrationTable,
    #[serde(default, skip_serializing_if = "TailscaleTable::is_empty")]
    pub tailscale: TailscaleTable,
}

/// One integration: whether to use it (unset: when it's available) and how to run it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IntegrationTable {
    /// Whether to use it. Unset: used when installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// The executable and leading arguments, found through the login shell's PATH.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
}

impl IntegrationTable {
    fn merge(&mut self, n: Self) {
        nearer(&mut self.enabled, n.enabled);
        nearer(&mut self.command, n.command);
    }
}

/// `[integrations.tailscale]`: the integration, and how the apps are served on the tailnet while it's used.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TailscaleTable {
    /// Whether Tailscale is used, and so whether the apps are served on the tailnet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// The executable and leading arguments, found through the login shell's PATH. Default: `["tailscale"]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    /// The port the apps are served on, on this Mac's tailnet addresses. Default: 7357.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// How often to ping each app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat: Option<ConfigDuration>,
    /// While Tailscale isn't up, how often to try again to listen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<ConfigDuration>,
}

impl TailscaleTable {
    /// The keys every integration has.
    pub fn integration(&self) -> IntegrationTable {
        IntegrationTable {
            enabled: self.enabled,
            command: self.command.clone(),
        }
    }

    fn merge(&mut self, n: Self) {
        nearer(&mut self.enabled, n.enabled);
        nearer(&mut self.command, n.command);
        nearer(&mut self.port, n.port);
        nearer(&mut self.heartbeat, n.heartbeat);
        nearer(&mut self.retry, n.retry);
    }
}

macro_rules! is_empty {
    ($($ty:ty),*) => {$(
        impl $ty {
            pub fn is_empty(&self) -> bool {
                *self == Self::default()
            }
        }
    )*};
}
is_empty!(
    ProjectsTable,
    DaemonTable,
    BackupsTable,
    LoggingTable,
    ApprovalsTable,
    PiTable,
    StopTable,
    ToolsTable,
    BashTable,
    SessionsTable,
    WorkspaceTable,
    RunsTable,
    VerbsTable,
    WidgetsTable,
    WidgetTable,
    ZoneTable,
    IntegrationsTable,
    IntegrationTable,
    TailscaleTable,
    McpServerTable,
    DevelopmentTable
);

impl WidgetsTable {
    /// Each widget's zones, by the widget's name.
    fn zones(&self) -> [(&'static str, &ZoneTable); 2] {
        [("context", &self.context.zones), ("limits", &self.limits.zones)]
    }
}

impl WorkspaceTable {
    fn merge(&mut self, n: Self) {
        nearer(&mut self.runs.verbs.built_in, n.runs.verbs.built_in);
        nearer(&mut self.runs.verbs.custom, n.runs.verbs.custom);
        self.widgets.context.zones.merge(n.widgets.context.zones);
        self.widgets.limits.zones.merge(n.widgets.limits.zones);
    }
}

impl ZoneTable {
    fn merge(&mut self, n: Self) {
        nearer(&mut self.warning, n.warning);
        nearer(&mut self.danger, n.danger);
    }
}

impl HostFile {
    /// Values the schema accepts but piton can't use.
    pub fn check(&self) -> Result<(), String> {
        if self.pi.command.as_ref().is_some_and(Vec::is_empty) {
            return Err("pi.command must not be empty".into());
        }
        if self.tools.bash.memory_percent.is_some_and(|p| !(1..=100).contains(&p)) {
            return Err("tools.bash.memory_percent is a percentage from 1 to 100".into());
        }
        self.notifications.check()?;
        FlagKinds::check(&self.sessions.flags)?;
        self.sessions.status_labels.check()?;
        for (name, integration) in [
            ("mise", &self.integrations.mise),
            ("fnox", &self.integrations.fnox),
            ("tailscale", &self.integrations.tailscale.integration()),
        ] {
            if integration.command.as_ref().is_some_and(Vec::is_empty) {
                return Err(format!("integrations.{name}.command must not be empty"));
            }
        }
        // Each value alone; how warning and danger relate is the merged files' (`check_merged`): a local file may set
        // one of the pair.
        for (name, zone) in self.workspace.widgets.zones() {
            if [zone.warning, zone.danger]
                .into_iter()
                .flatten()
                .any(|p| !(1..=100).contains(&p))
            {
                return Err(format!(
                    "workspace.widgets.{name}.zones: warning and danger are percentages from 1 to 100"
                ));
            }
        }
        if self
            .workspace
            .runs
            .verbs
            .custom
            .iter()
            .flatten()
            .flatten()
            .any(|verb| verb.trim().is_empty())
        {
            return Err("workspace.runs.verbs.custom: every verb needs text".into());
        }
        Ok(())
    }

    /// Values that are only wrong together, checked once the local file is folded in: each bar's warning must be
    /// below its danger (the defaults filling what neither file sets).
    pub fn check_merged(&self) -> Result<(), String> {
        let zones = super::daemon::ZonesConfig::new(&self.workspace.widgets);
        for (name, zones) in [("context", zones.context), ("limits", zones.limits)] {
            if zones.warning >= zones.danger {
                return Err(format!(
                    "workspace.widgets.{name}.zones: warning ({}) must be below danger ({})",
                    zones.warning, zones.danger
                ));
            }
        }
        Ok(())
    }

    /// Folds the local file in: per key, its value wins.
    pub fn merge(&mut self, n: Self) {
        nearer(&mut self.projects.folders, n.projects.folders);
        nearer(&mut self.projects.favorites, n.projects.favorites);
        nearer(&mut self.daemon.keep_awake, n.daemon.keep_awake);
        nearer(&mut self.daemon.login_shell, n.daemon.login_shell);
        nearer(&mut self.backups.folder, n.backups.folder);
        nearer(&mut self.logging.default_level, n.logging.default_level);
        nearer(&mut self.logging.file, n.logging.file);
        nearer(&mut self.approvals.timeout, n.approvals.timeout);
        nearer(&mut self.pi.command, n.pi.command);
        nearer(&mut self.pi.args, n.pi.args);
        nearer(&mut self.pi.package, n.pi.package);
        nearer(&mut self.pi.stop.terminate_after, n.pi.stop.terminate_after);
        nearer(&mut self.pi.stop.kill_after, n.pi.stop.kill_after);
        nearer(&mut self.tools.bash.memory_percent, n.tools.bash.memory_percent);
        nearer(&mut self.sessions.flag_order, n.sessions.flag_order);
        self.sessions.flags.extend(n.sessions.flags);
        self.sessions.status_labels.merge(n.sessions.status_labels);
        self.workspace.merge(n.workspace);
        self.integrations.mise.merge(n.integrations.mise);
        self.integrations.fnox.merge(n.integrations.fnox);
        self.integrations.tailscale.merge(n.integrations.tailscale);
        nearer(
            &mut self.mcp_server.allow_configuration_changes,
            n.mcp_server.allow_configuration_changes,
        );
        nearer(&mut self.development.socket, n.development.socket);
        nearer(&mut self.development.notification_hold, n.development.notification_hold);
        nearer(&mut self.development.session_analysis, n.development.session_analysis);
        self.notifications.merge(n.notifications);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_local_file_wins_per_key() {
        let mut base: HostFile = toml::from_str(
            "[projects]\nfolders = [\"~/a\"]\n[pi.stop]\nterminate_after = \"1s\"\nkill_after = \"2s\"\n",
        )
        .unwrap();
        base.merge(toml::from_str("[daemon]\nkeep_awake = false\n[pi.stop]\nterminate_after = \"9s\"\n").unwrap());
        assert_eq!(
            (base.pi.stop.terminate_after, base.pi.stop.kill_after),
            (
                Some(ConfigDuration::from_millis(9_000)),
                Some(ConfigDuration::from_millis(2_000))
            )
        );
        assert_eq!(base.projects.folders.as_deref(), Some(&["~/a".to_string()][..]));
        assert_eq!(base.daemon.keep_awake, Some(false));
    }

    #[test]
    fn verbs_parse_merge_and_refuse_empty_ones() {
        let mut file: HostFile =
            toml::from_str("[workspace.runs.verbs]\ncustom = [[\"Brewing\", \"Brewed\"]]\n").unwrap();
        assert_eq!(file.check(), Ok(()));
        file.merge(toml::from_str("[workspace.runs.verbs]\nbuilt_in = false\n").unwrap());
        assert_eq!(file.workspace.runs.verbs.built_in, Some(false));
        assert_eq!(
            file.workspace.runs.verbs.custom,
            Some(vec![["Brewing".to_string(), "Brewed".to_string()]])
        );
        let empty: HostFile = toml::from_str("[workspace.runs.verbs]\ncustom = [[\"Brewing\", \" \"]]\n").unwrap();
        assert!(empty.check().unwrap_err().contains("workspace.runs.verbs.custom"));
        assert!(toml::from_str::<HostFile>("[workspace.runs.verbs]\ncustom = [[\"one\"]]\n").is_err());
    }

    #[test]
    fn flags_merge_by_key_and_are_checked() {
        let parse = |text: &str| toml::from_str::<HostFile>(&format!("[sessions.flags]\n{text}\n"));
        let mut file = parse("a = { name = \"A\", color = \"red\" }\nb = { name = \"B\", color = \"red\" }").unwrap();
        file.merge(parse("b = { name = \"Mine\", color = \"blue\" }").unwrap());
        file.merge(parse("on_hold = false").unwrap());
        let offered = FlagKinds::new(file.sessions.flags.clone()).offered();
        let names: Vec<&str> = offered.iter().map(|offered| offered.kind.name.as_str()).collect();
        assert_eq!(
            (names, file.check()),
            (
                vec!["Needs Decision", "Needs Review", "Monitoring", "A", "Mine"],
                Ok(())
            )
        );
        for (bad, says) in [
            ("a = { name = \"A\", color = \"pink\" }", "pink"),
            ("a = { name = \"A\" }", "color"),
            ("\"On Hold\" = { name = \"A\", color = \"red\" }", "On Hold"),
        ] {
            assert!(parse(bad).unwrap_err().to_string().contains(says), "{bad}");
        }
        let unnamed = parse("a = { name = \" \", color = \"red\" }").unwrap();
        assert!(unnamed.check().unwrap_err().contains("sessions.flags.a"));
    }

    #[test]
    fn empty_commands_are_refused() {
        let file: HostFile = toml::from_str("[pi]\ncommand = []\n").unwrap();
        assert!(file.check().is_err());
        let file: HostFile = toml::from_str("[integrations.mise]\ncommand = []\n").unwrap();
        assert!(file.check().unwrap_err().contains("integrations.mise.command"));
        let file: HostFile = toml::from_str("[integrations.tailscale]\ncommand = []\n").unwrap();
        assert!(file.check().unwrap_err().contains("integrations.tailscale.command"));
    }

    #[test]
    fn zones_are_checked_alone_then_together() {
        let file: HostFile = toml::from_str("[workspace.widgets.context.zones]\nwarning = 60\n").unwrap();
        assert_eq!((file.check(), file.check_merged()), (Ok(()), Ok(())));
        // Alone, against the defaults: warning 95 over the default danger 90.
        let file: HostFile = toml::from_str("[workspace.widgets.context.zones]\nwarning = 95\n").unwrap();
        assert_eq!(file.check(), Ok(()), "one of the pair is fine in one file");
        assert!(
            file.check_merged()
                .unwrap_err()
                .contains("workspace.widgets.context.zones: warning (95) must be below danger (90)")
        );
        // The local file sets one of the pair: the merged pair is what's checked.
        let mut shared: HostFile =
            toml::from_str("[workspace.widgets.context.zones]\nwarning = 95\ndanger = 99\n").unwrap();
        shared.merge(toml::from_str("[workspace.widgets.context.zones]\ndanger = 90\n").unwrap());
        assert!(shared.check_merged().is_err(), "95 over the local 90");
        let mut shared: HostFile = toml::from_str("[workspace.widgets.context.zones]\nwarning = 60\n").unwrap();
        shared.merge(toml::from_str("[workspace.widgets.context.zones]\ndanger = 75\n").unwrap());
        assert_eq!(
            shared.check_merged(),
            Ok(()),
            "75 over the shared 60, not the default 80"
        );
        let file: HostFile = toml::from_str("[workspace.widgets.limits.zones]\ndanger = 0\n").unwrap();
        assert!(file.check().unwrap_err().contains("workspace.widgets.limits.zones"));
        let file: HostFile = toml::from_str("[workspace.widgets.limits.zones]\ndanger = 101\n").unwrap();
        assert!(file.check().is_err());
        assert!(
            toml::from_str::<HostFile>("[workspace.widgets.context.zones]\nwarning = 300\n").is_err(),
            "not a percentage"
        );
    }

    #[test]
    fn integrations_merge_per_key() {
        let mut base: HostFile = toml::from_str(
            "[integrations.mise]\nenabled = true\ncommand = [\"/a/mise\"]\n[integrations.tailscale]\nport = 1\nretry = \"1s\"\n",
        )
        .unwrap();
        base.merge(
            toml::from_str("[integrations.mise]\nenabled = false\n[integrations.tailscale]\nport = 2\n").unwrap(),
        );
        assert_eq!(base.integrations.mise.enabled, Some(false));
        assert_eq!(base.integrations.mise.command, Some(vec!["/a/mise".to_string()]));
        assert_eq!(base.integrations.tailscale.port, Some(2));
        assert_eq!(
            base.integrations.tailscale.retry,
            Some(ConfigDuration::from_millis(1_000))
        );
    }

    /// The keys this file had before are plain unknown keys.
    #[test]
    fn earlier_keys_are_unknown() {
        for text in [
            "roots = []\n",
            "favorites = []\n",
            "keep_awake = true\n",
            "log = \"/l\"\n",
            "socket = \"/s\"\n",
            "approval_timeout = \"1m\"\n",
            "[env]\nlogin_shell = true\n",
            "[stop]\nkill_after = \"1s\"\n",
            "[verbs]\nuse_defaults = true\n",
            "[zones.window]\nwarning = 1\n",
            "[mcp]\nwrites = \"allow\"\n",
            "[debugging]\nlog_level = \"debug\"\n",
            "[projects]\nroots = []\n",
            "[logging]\nlevel = \"debug\"\n",
            "[integrations.mise]\nport = 1\n",
            "[pi.commands]\nmemory_percent = 50\n",
        ] {
            assert!(toml::from_str::<HostFile>(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn durations_are_strings_and_only_the_question_may_never_time_out() {
        let file: HostFile =
            toml::from_str("[approvals]\ntimeout = \"never\"\n[pi.stop]\nkill_after = \"30s\"\n").unwrap();
        assert_eq!(file.approvals.timeout, Some(Timeout::Never));
        assert!(toml::from_str::<HostFile>("[pi.stop]\nkill_after = \"never\"\n").is_err());
        assert!(toml::from_str::<HostFile>("[approvals]\ntimeout = 600000\n").is_err());
        assert!(toml::from_str::<HostFile>("[approvals]\ntimeout = \"0s\"\n").is_err());
        assert!(toml::from_str::<HostFile>("[integrations.tailscale]\nretry = \"never\"\n").is_err());
    }
}
