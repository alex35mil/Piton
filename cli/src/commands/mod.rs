//! The `piton` command line: its arguments, and each command as the user runs it. `daemon` hands over to the daemon
//! (crate::daemon). `config`, `setup`, `state`, `service`, and `completion` work on files and the system directly; the
//! rest are clients of the daemon over its Unix socket.

mod agreements;
mod attach;
mod config;
mod control;
mod dev;
mod logging;
mod mcp;
mod project;
mod sandbox;
mod sessions;
mod tracker;
mod trust;
mod worker;

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

use usage_rs::Subcommands;

pub use self::{control::control, logging::logging_state};

/// Owns pi processes so sessions outlive their clients
#[derive(usage_rs::Cli)]
// Unknown flags are errors, as with clap (usage's default treats them as values).
#[usage(bin = "piton", version = crate::VERSION, unknown_flags = "error", completion)]
struct Cli {
    /// The global configuration folder (default: the session's inside one, else $XDG_CONFIG_HOME/piton, else
    /// ~/.config/piton).
    #[usage(long, global)]
    config_home: Option<PathBuf>,
    /// Daemon socket; overrides the config.
    #[usage(long, global, env = "PITON_SOCKET")]
    socket: Option<PathBuf>,
    #[usage(subcommand)]
    command: Cmd,
}

#[derive(Subcommands)]
enum Cmd {
    /// Run the daemon in the foreground.
    Daemon,
    /// Connect stdio to a running session of the current checkout (pi.nvim's connector).
    Attach,
    /// List live sessions.
    Ls {
        #[usage(long)]
        json: bool,
    },
    /// Create a session in a project's checkout (its source, or one of its workers) with its first prompt, or, with
    /// --draft, save the prompt as a draft the apps show.
    Start {
        /// The checkout (default: current directory).
        workspace: Option<PathBuf>,
        /// Run pi on the host instead of in the sandbox.
        #[usage(long)]
        host: bool,
        /// Run it in a new worker of the project.
        #[usage(long)]
        new_worker: bool,
        /// Use the sandbox regardless of the project default.
        #[usage(long)]
        sandbox: bool,
        /// Use the source checkout regardless of the project default.
        #[usage(long)]
        source: bool,
        /// The session's title (default: generated from the first prompt).
        #[usage(long)]
        title: Option<String>,
        /// The first prompt.
        #[usage(long)]
        prompt: String,
        /// Save the prompt as a draft the apps show, instead of starting the session.
        #[usage(long)]
        draft: bool,
    },
    /// Stop a session: pi session id, session file, or piton key.
    Stop {
        #[usage(long)]
        session: String,
    },
    /// Manage the launchd user agent that runs the daemon.
    Service {
        #[usage(subcommand)]
        action: ServiceAction,
    },
    /// Create, list, and delete workers: agents, each with its own copy-on-write clone of a checkout.
    Worker {
        #[usage(subcommand)]
        action: WorkerAction,
        /// Print the daemon's JSON response (for scripts and editor tooling). Refusals exit 4.
        #[usage(long, global)]
        json: bool,
    },
    /// Switch host logging (through the daemon, until it restarts) and manage the paired-iPhone log collector.
    Logging {
        #[usage(subcommand)]
        action: LoggingAction,
    },
    /// Show the resolved configuration of a workspace (reads files; the daemon needn't run).
    Config {
        #[usage(subcommand)]
        action: ConfigAction,
    },
    /// Show a workspace's sandbox, and why a path is allowed or denied in it.
    Sandbox {
        #[usage(subcommand)]
        action: SandboxAction,
    },
    /// Serve Piton's configuration and documentation over MCP on stdin and stdout, for any MCP client.
    Mcp {
        /// The workspace its tools read by default (default: current directory).
        #[usage(long)]
        workspace: Option<PathBuf>,
    },
    /// Apply the sandbox policy the daemon passes in the environment to this process, then run COMMAND (how the daemon
    /// starts a sandboxed pi).
    #[usage(name = "sandbox-exec", hide)]
    SandboxExec {
        #[usage(double_dash = "required")]
        command: Vec<String>,
    },
    /// Run COMMAND in the launch environment the daemon passes past fnox (how the daemon starts a host-mode pi behind
    /// fnox's credential proxy).
    #[usage(name = "launch-exec", hide)]
    LaunchExec {
        #[usage(double_dash = "required")]
        command: Vec<String>,
    },
    /// Tunnel stdin and stdout to HOST:PORT through the gate in `HTTPS_PROXY` (ssh's ProxyCommand in a sandbox with a
    /// filtered network).
    #[usage(name = "gate-connect", hide)]
    GateConnect { host: String, port: u16 },
    /// Build the Xcode app the daemon passes in the environment, run it, and keep it up to date with its sources (an app
    /// run's reloader).
    #[usage(name = "xcode-app", hide)]
    XcodeApp,
    /// Check what this host needs (the Mac app's onboarding runs this), and do the steps piton can do itself.
    Setup {
        #[usage(subcommand)]
        action: SetupAction,
        /// Print JSON (for the Mac app).
        #[usage(long, global)]
        json: bool,
    },
    /// Move this host's state database (its identity, and later sessions and drafts) to a replacement Mac.
    State {
        #[usage(subcommand)]
        action: StateAction,
    },
    /// What only you can allow in a project: another server for its token, another repository for its pull requests, or
    /// another way for its work to land.
    Agreements {
        #[usage(subcommand)]
        action: AgreementsAction,
    },
    /// A project Piton knows.
    Project {
        #[usage(subcommand)]
        action: ProjectAction,
    },
    /// The project's connection to its tracker (`[tracker]`): what comes in from it, and whether new items are shared.
    Tracker {
        #[usage(subcommand)]
        action: TrackerAction,
    },
    /// Whether a repository's committed grants apply, and pi loads its project files: your decision, per source
    /// checkout.
    Trust {
        #[usage(subcommand)]
        action: TrustAction,
    },
    /// Print the tools a repository can configure for itself (environment managers, agents, editors) and the
    /// repository files each reads, as JSON (for the pi package's incoming-PR review).
    Tools,
    /// Run this checkout's daemon beside the installed one, with what a seed says (debug builds; `mise run dev`).
    #[usage(hide)]
    Dev {
        #[usage(subcommand)]
        action: DevAction,
    },
    /// Print a shell completion script.
    Completion {
        #[usage(long, choices("bash", "zsh", "fish"))]
        shell: String,
    },
}

#[derive(Subcommands)]
enum DevAction {
    /// Replace the dev instance with a new one and start its daemon. Exits 2 for an invalid seed, changing nothing.
    Up {
        /// A committed seed's name (cli/seeds/), or a seed file's path. Without one: an empty project.
        #[usage(long)]
        seed: Option<String>,
        /// The instance's folder (default ~/.local/state/piton-dev; for tests).
        #[usage(long)]
        root: Option<PathBuf>,
    },
    /// Stop the dev instance's daemon and its sessions.
    Stop {
        #[usage(long)]
        root: Option<PathBuf>,
    },
    /// Check a seed, a committed one's name or a file's path. Starts nothing, so it runs in a sandbox too.
    Check {
        seed: String,
        /// Print what the seed makes as JSON.
        #[usage(long)]
        json: bool,
    },
}

#[derive(Subcommands)]
enum SetupAction {
    /// Report every step: ok, off (not used on this host, which is fine), missing (with its fix), or failed. Exits 0 when
    /// every step is ok or off, 3 otherwise.
    Check {
        /// The `piton` the CLI link points to (default: this binary; the Mac app passes the bundled one).
        #[usage(long)]
        binary: Option<PathBuf>,
        /// Where the CLI link goes (default ~/.local/bin/piton).
        #[usage(long)]
        link: Option<PathBuf>,
    },
    /// Do one step piton can do itself: configuration, cli, or state.
    Apply {
        step: String,
        #[usage(long)]
        binary: Option<PathBuf>,
        #[usage(long)]
        link: Option<PathBuf>,
    },
}

#[derive(Subcommands)]
enum StateAction {
    /// Write a copy of the state database to FILE (which must not exist). Safe while the daemon runs.
    Export { file: PathBuf },
    /// Replace the state database with FILE, keeping its host identity. Stop the daemon first
    /// (`piton service uninstall`), then install it again.
    Import {
        file: PathBuf,
        /// Replace a database that already holds state.
        #[usage(long)]
        force: bool,
    },
}

#[derive(Subcommands)]
enum TrustAction {
    /// Show the repository's trust, its committed grants, and what pi would load from it.
    Status {
        /// Workspace (default: current directory).
        workspace: Option<PathBuf>,
        /// The settings of the folder itself, for the projects below it, instead of its repository.
        #[usage(long)]
        folder: bool,
        /// The fnox files in a Git repository that fnox loads there: where your secrets go, and what fnox runs.
        #[usage(long)]
        fnox: bool,
        #[usage(long)]
        json: bool,
    },
    /// Trust the repository's committed grants, and let pi load its project files.
    Allow {
        workspace: Option<PathBuf>,
        /// The settings of the folder itself, for the projects below it, instead of its repository.
        #[usage(long)]
        folder: bool,
        /// The fnox files in a Git repository that fnox loads there: where your secrets go, and what fnox runs.
        #[usage(long)]
        fnox: bool,
        /// The grants you were shown, as a JSON list (`trust status --json`'s `grants`), with `--repository`: refused
        /// when either changed since. Default: what's there now.
        #[usage(long)]
        grants: Option<String>,
        /// The repository you were shown (`trust status --json`'s `repository`).
        #[usage(long)]
        repository: Option<u64>,
    },
    /// Don't trust it: its restrictions still apply, its grants don't, and pi loads none of its project files.
    Deny {
        workspace: Option<PathBuf>,
        /// The settings of the folder itself, for the projects below it, instead of its repository.
        #[usage(long)]
        folder: bool,
        /// The fnox files in a Git repository that fnox loads there: where your secrets go, and what fnox runs.
        #[usage(long)]
        fnox: bool,
        #[usage(long)]
        grants: Option<String>,
        #[usage(long)]
        repository: Option<u64>,
    },
    /// Forget the decision: the next launch asks again.
    Reset {
        workspace: Option<PathBuf>,
        /// The settings of the folder itself, for the projects below it, instead of its repository.
        #[usage(long)]
        folder: bool,
        /// The fnox files in a Git repository that fnox loads there: where your secrets go, and what fnox runs.
        #[usage(long)]
        fnox: bool,
        /// Instead: the project's config.local.toml and mcp.local.json are your own, though Git had them once. Refused while
        /// it has them.
        #[usage(long)]
        local_files: bool,
    },
}

#[derive(Subcommands)]
enum AgreementsAction {
    /// Show what the project's files propose that only you can allow: another server for its token, another repository
    /// for its pull requests, another way for work to land. Each has an ID.
    Status {
        /// Workspace (default: current directory).
        workspace: Option<PathBuf>,
        #[usage(long)]
        json: bool,
    },
    /// Allow what ID names, exactly as `status` shows it.
    Allow { id: String, workspace: Option<PathBuf> },
    /// Don't allow what ID names. Piton doesn't ask about it again.
    Deny { id: String, workspace: Option<PathBuf> },
    /// Forget your answers for the project: Piton asks again.
    Reset { workspace: Option<PathBuf> },
}

#[derive(Subcommands)]
enum ProjectAction {
    /// Move a project to another folder: its folder, `<folder>.workers`, and its conversations, whose old files are deleted once
    /// the new ones are in use. Also when you moved the folder yourself already. Nothing of it may be running, nothing else may
    /// be at the new place, and Piton asks again whether you trust it.
    Move {
        /// Where the project is, or was.
        from: PathBuf,
        /// The folder it gets, or has now.
        to: PathBuf,
    },
}

#[derive(Subcommands)]
enum TrackerAction {
    /// Show the tracker the project's files name, with its ID, whether the project is connected to it, and your settings for
    /// what's exchanged.
    Status {
        /// Workspace (default: current directory).
        workspace: Option<PathBuf>,
        #[usage(long)]
        json: bool,
    },
    /// Connect the project to the tracker its files name. Asks what comes in and whether new items are shared, and saves your
    /// answers in the project's config.local.toml. Nothing is read or sent yet.
    Connect {
        workspace: Option<PathBuf>,
        /// What comes in.
        #[usage(long, choices("picked", "assigned-to-me", "everything"))]
        bring_in: Option<String>,
        /// Whether new items are shared on the tracker.
        #[usage(long, choices("private", "shared"))]
        new_items: Option<String>,
        /// Where others' issues go when everything comes in. Without a terminal to ask: `inbox`.
        #[usage(long, choices("inbox", "backlog"))]
        others: Option<String>,
        /// What `status` shows, by its ID: refused when the tracker or your settings changed since.
        #[usage(long)]
        id: Option<String>,
    },
    /// End the connection. Your items stay, and so do their links, for when you connect the same tracker again.
    Disconnect { workspace: Option<PathBuf> },
}

#[derive(Subcommands)]
enum LoggingAction {
    /// Show the daemon's logging policy, its configured default, and the log directory.
    Status,
    /// Info level: no detailed traces or phone collection. Retained logs are not deleted.
    Info,
    /// Debug level (detailed traces, phone collection) for an hour, or until switched back or the daemon restarts.
    Debug {
        #[usage(long)]
        until_disabled: bool,
    },
    /// Run the paired-iPhone collector in the foreground (host only).
    Collect {
        #[usage(long)]
        device: String,
    },
    /// Install the independent collector LaunchAgent (host only).
    Install {
        #[usage(long)]
        device: String,
    },
    /// Stop and remove the collector LaunchAgent (host only).
    Uninstall,
}

#[derive(Subcommands)]
enum ConfigAction {
    /// Print everything resolved for the workspace as JSON (for the pi package).
    Resolve {
        /// Workspace (default: current directory).
        #[usage(long)]
        workspace: Option<PathBuf>,
        /// host or sandbox (default: the session's inside one, else host).
        #[usage(long)]
        runtime: Option<String>,
        /// Only the global tier's settings for the pi package that never depend on a project (`[development]` from
        /// `config.host.toml`).
        #[usage(long)]
        global: bool,
    },
    /// Print one resolved part as JSON, by its name in `config resolve`: a table (sandbox, workers, tools,
    /// tools.web_search, trust, rules, workflows, tracker, …), mcp, mcp_global, policies, or instructions.
    Get {
        part: String,
        #[usage(long)]
        workspace: Option<PathBuf>,
    },
    /// Set KEY (a TOML dotted key like `workflows.branches.format`; quote a part with dots or slashes:
    /// `'sandbox.filesystem."~/.cache"'`) in the repository's `.piton/config.toml`, the global tier's with
    /// --global, or the global `config.host.toml` / `config.client.toml` with --scope host|client; the `.local` file of
    /// the pair with --local. VALUE is JSON (an object becomes a table); text that isn't JSON is a string. With
    /// --changes, KEY is instead a JSON object of keys and values written together (`null` removes a key). With
    /// --dry-run, prints the file's new content as JSON and writes nothing (the pi package writes protected files
    /// through the daemon).
    Set {
        key: String,
        value: Option<String>,
        #[usage(long)]
        changes: bool,
        #[usage(long)]
        workspace: Option<PathBuf>,
        #[usage(long)]
        global: bool,
        /// host or client: one of the global tier's own files.
        #[usage(long)]
        scope: Option<String>,
        #[usage(long)]
        local: bool,
        /// Remove KEY instead.
        #[usage(long)]
        unset: bool,
        #[usage(long)]
        dry_run: bool,
    },
    /// Validate the workspace's configuration, list the files it reads, and warn about a path under another user's home
    /// or a secret in a file Git tracks.
    Check {
        #[usage(long)]
        workspace: Option<PathBuf>,
    },
    /// Check VALUE (JSON, keys as the file has them) as TABLE of a `config.toml` (`tracker`, `sandbox`, ...), with the
    /// same schema and checks as a file but no placement rules, and print it as JSON. Setup checks a table this way
    /// before changing anything at a provider. An invalid value prints the error naming its key, with exit code 3.
    Validate { table: String, value: String },
    /// Whether PATH is a protected file of the workspace, as JSON with `protected: true|false`. Every write to one asks
    /// the user: through the daemon in sessions it launched, in pi itself outside piton. `piton sandbox show` prints
    /// the sandbox rules that also deny the writes.
    Protected {
        path: PathBuf,
        #[usage(long)]
        workspace: Option<PathBuf>,
    },
}

#[derive(Subcommands)]
enum SandboxAction {
    /// Print the sandbox a launch in the workspace gets, as JSON: every rule in order, the last match deciding.
    Show {
        #[usage(long)]
        workspace: Option<PathBuf>,
    },
    /// Whether a sandboxed pi in the workspace may read, write, connect to, or create a socket at PATH, look up the Mach
    /// service PATH names (`--service`), or listen on TCP (`--listen`, PATH an address such as `127.0.0.1:3000`), and
    /// which rule decides.
    Why {
        path: PathBuf,
        /// The access checked: one of the flags, or reading when none is given.
        #[usage(arg_group)]
        access: Option<WhyAccess>,
        #[usage(long)]
        workspace: Option<PathBuf>,
    },
    /// For the host probe: start the network gate of the workspace's policy, print the policy with it (one JSON line),
    /// and serve until stdin closes. The policy's entries and pi's hosts decide; nothing is asked.
    #[usage(hide)]
    Gate {
        #[usage(long)]
        workspace: Option<PathBuf>,
    },
    /// Print `true` when this process runs inside a sandbox, else `false`, as the kernel says (no daemon or
    /// configuration needed). For tasks that can't nest a sandbox, or must run on the host.
    Inside,
}

/// The access `piton sandbox why` checks besides reading: one at most.
#[derive(usage_rs::ArgGroup)]
#[usage(name = "access")]
pub enum WhyAccess {
    /// Check writing (default: reading).
    Write,
    /// Check connecting: to a Unix socket (PATH), or to a host or port (`host:port`, `localhost:PORT`).
    Connect,
    /// Check creating a Unix socket.
    UnixBind,
    /// Check listening on TCP: PATH is the address (`127.0.0.1:3000`); the sandbox decides every address alike.
    Listen,
    /// Check looking up a Mach service: PATH is the service's name.
    Service,
}

#[derive(Subcommands)]
enum WorkerAction {
    /// Clone SOURCE's working tree as it is into `<parent>/<repo>.workers/<name>`, then check out the remote's default
    /// branch in the clone. SOURCE isn't changed.
    Create {
        name: String,
        /// The source checkout or any of its workers (default: current directory).
        #[usage(long)]
        source: Option<PathBuf>,
        #[usage(long)]
        label: Option<String>,
        /// The stable ID of the work item (a tracker issue or Project, an incoming pull request) the worker is for.
        #[usage(long)]
        item_id: Option<String>,
        /// Approve the new worker's protected files at this commit: Piton writes them, the rest runs in the sandbox.
        #[usage(long, value_name = "SHA")]
        approve_protected_files: Option<String>,
    },
    /// List the workers of SOURCE, with their live sessions.
    Ls {
        /// The source checkout or any of its workers (default: current directory).
        #[usage(long)]
        source: Option<PathBuf>,
    },
    /// The worker containing PATH (the worker itself or a folder inside it), or a `not_a_worker` refusal. Read here,
    /// without the daemon.
    Info {
        /// Default: current directory.
        path: Option<PathBuf>,
    },
    /// Stop the worker's sessions and delete it. The source isn't changed.
    Delete {
        path: PathBuf,
        /// Delete despite uncommitted changes, unpushed commits, or flagged sessions.
        #[usage(long)]
        force: bool,
        /// A parent's worker (an Epic's, a parent Task's): delete its children's workers with it (default: refuse and
        /// name them).
        #[usage(long)]
        with_children: bool,
        /// The `seen` of an earlier refusal (`--json`): the flags answer for what that named, and nothing else. Refused when
        /// the worker changed since (default: they answer for whatever is there).
        #[usage(long)]
        seen: Option<String>,
    },
}

#[derive(Subcommands)]
enum ServiceAction {
    /// Run this binary's daemon at login and restart it if it crashes (replaces a loaded agent).
    Install,
    /// Stop the agent and remove it.
    Uninstall,
    /// Show launchd's view of the agent.
    Status,
    /// Stop the running daemon and start the installed one (the job `install` has launchd run).
    #[usage(hide)]
    Reload,
}

/// Parses the command line and runs the command.
pub fn main() -> ExitCode {
    let cli = Cli::parse();
    // Commands that need neither the config nor the runtime.
    match &cli.command {
        Cmd::Config { action } => return config::run(action, cli.config_home.as_deref()),
        Cmd::Mcp { workspace } => return mcp::run(workspace.as_deref(), cli.config_home.as_deref()),
        Cmd::Dev { action } => return dev::run(action),
        Cmd::SandboxExec { command } => {
            let command: Vec<std::ffi::OsString> = command.iter().map(Into::into).collect();
            let error = crate::launch::sandbox::exec(&command);
            eprintln!("piton sandbox-exec: {error}");
            return ExitCode::from(126);
        }
        Cmd::LaunchExec { command } => {
            let command: Vec<std::ffi::OsString> = command.iter().map(Into::into).collect();
            let error = crate::launch::handoff::exec(&command);
            eprintln!("piton launch-exec: {error}");
            return ExitCode::from(126);
        }
        Cmd::GateConnect { host, port } => {
            return match crate::launch::sandbox::network::ssh::connect(host, *port) {
                Ok(()) => ExitCode::SUCCESS,
                Err(why) => {
                    eprintln!("piton: {host}:{port}: {why}");
                    ExitCode::from(255)
                }
            };
        }
        Cmd::XcodeApp => return crate::xcode_app::run(),
        Cmd::Tools => {
            println!(
                "{}",
                serde_json::to_string(&crate::project::tools::registry()).unwrap_or_default()
            );
            return ExitCode::SUCCESS;
        }
        Cmd::Completion { shell } => {
            let shell = match shell.as_str() {
                "bash" => usage_rs::complete::Shell::Bash,
                "zsh" => usage_rs::complete::Shell::Zsh,
                _ => usage_rs::complete::Shell::Fish,
            };
            print!("{}", Cli::completion_script(shell));
            return ExitCode::SUCCESS;
        }
        Cmd::Daemon
        | Cmd::Attach
        | Cmd::Ls { .. }
        | Cmd::Start { .. }
        | Cmd::Stop { .. }
        | Cmd::Worker { .. }
        | Cmd::State { .. }
        | Cmd::Trust { .. }
        | Cmd::Agreements { .. }
        | Cmd::Project { .. }
        | Cmd::Tracker { .. }
        | Cmd::Setup { .. }
        | Cmd::Sandbox { .. }
        | Cmd::Logging { .. }
        | Cmd::Service { .. } => {}
    }
    // Inside a session, every command that reads the daemon's configuration uses the session's global tier, and `piton
    // sandbox show|why` its kept grants too (`facts`): the workspace's environment can't move them. The daemon itself
    // uses its own; the launch helpers returned above without reading any.
    let view = match &cli.command {
        // Needs neither the daemon nor the configuration: asked where the daemon may be missing (mise tasks).
        Cmd::Sandbox {
            action: SandboxAction::Inside,
        } => {
            println!("{}", crate::launch::sandbox::inside());
            return ExitCode::SUCCESS;
        }
        Cmd::Sandbox { .. }
        | Cmd::Attach
        | Cmd::Ls { .. }
        | Cmd::Start { .. }
        | Cmd::Stop { .. }
        | Cmd::Worker { .. }
        | Cmd::State { .. }
        | Cmd::Trust { .. }
        | Cmd::Agreements { .. }
        | Cmd::Project { .. }
        | Cmd::Tracker { .. }
        | Cmd::Setup { .. }
        | Cmd::Logging { .. }
        | Cmd::Service { .. } => match crate::agent::facts::View::current() {
            Ok(view) => view,
            Err(e) => {
                eprintln!("piton: {e}");
                return ExitCode::from(3);
            }
        },
        Cmd::Daemon
        | Cmd::Config { .. }
        | Cmd::Mcp { .. }
        | Cmd::SandboxExec { .. }
        | Cmd::LaunchExec { .. }
        | Cmd::GateConnect { .. }
        | Cmd::XcodeApp
        | Cmd::Tools
        | Cmd::Dev { .. }
        | Cmd::Completion { .. } => crate::agent::facts::View::NoSession,
    };
    let config_home = match (&cli.config_home, &view) {
        (Some(dir), _) => Some(dir.clone()),
        (None, crate::agent::facts::View::Session(facts)) => Some(facts.global.clone()),
        (None, crate::agent::facts::View::NoSession) => None,
    };
    if let Cmd::Service { action } = &cli.command {
        return service(action, config_home.as_deref());
    }
    // Setup reports a broken configuration (its configuration step) instead of refusing to start over it.
    let loaded = match &cli.command {
        Cmd::Setup { .. } => Ok(crate::config::daemon_lenient(config_home.as_deref())),
        Cmd::Daemon
        | Cmd::Attach
        | Cmd::Ls { .. }
        | Cmd::Start { .. }
        | Cmd::Stop { .. }
        | Cmd::Worker { .. }
        | Cmd::State { .. }
        | Cmd::Trust { .. }
        | Cmd::Agreements { .. }
        | Cmd::Project { .. }
        | Cmd::Tracker { .. }
        | Cmd::Logging { .. }
        | Cmd::Sandbox { .. }
        | Cmd::Service { .. }
        | Cmd::Config { .. }
        | Cmd::Mcp { .. }
        | Cmd::SandboxExec { .. }
        | Cmd::LaunchExec { .. }
        | Cmd::GateConnect { .. }
        | Cmd::XcodeApp
        | Cmd::Tools
        | Cmd::Dev { .. }
        | Cmd::Completion { .. } => crate::config::daemon(config_home.as_deref()),
    };
    let config = match loaded {
        Ok(mut config) => match (cli.socket, crate::config::Build::CURRENT) {
            (Some(socket), crate::config::Build::Debug) => {
                config.socket = socket;
                config
            }
            (Some(socket), crate::config::Build::Release) => {
                eprintln!(
                    "piton: --socket / PITON_SOCKET ({}) is for tests and development: this release build always uses {}",
                    socket.display(),
                    crate::config::default_socket(&config.paths.home).display()
                );
                return ExitCode::from(2);
            }
            (None, crate::config::Build::Debug | crate::config::Build::Release) => config,
        },
        Err(e) => {
            crate::logging::startup_error("configuration_failed");
            eprintln!("piton: {e}");
            return ExitCode::from(2);
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            crate::logging::startup_error("runtime_initialization_failed");
            eprintln!("piton: {e}");
            return ExitCode::from(2);
        }
    };
    let code = runtime.block_on(run(cli.command, config, view));
    crate::logging::flush();
    // `piton attach` may still be blocked reading stdin on a blocking thread; don't wait for it.
    runtime.shutdown_background();
    code
}

async fn run(command: Cmd, config: crate::config::DaemonConfig, view: crate::agent::facts::View) -> ExitCode {
    match command {
        Cmd::Service { .. }
        | Cmd::Completion { .. }
        | Cmd::Config { .. }
        | Cmd::Mcp { .. }
        | Cmd::SandboxExec { .. }
        | Cmd::LaunchExec { .. }
        | Cmd::GateConnect { .. }
        | Cmd::XcodeApp
        | Cmd::Dev { .. }
        | Cmd::Tools => {
            unreachable!("handled before the runtime starts")
        }
        Cmd::Sandbox { action } => sandbox::run(action, &config, &view).await,
        Cmd::Daemon => match crate::daemon::run(config).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                crate::log!("daemon startup failed: {e}");
                ExitCode::from(2)
            }
        },
        Cmd::Attach => attach::run(&config.socket).await,
        Cmd::Ls { json } => sessions::ls(&config, json).await,
        Cmd::Start {
            workspace,
            host,
            new_worker,
            sandbox,
            source,
            title,
            prompt,
            draft,
        } => {
            sessions::start(
                &config,
                workspace,
                sessions::Start {
                    runtime: match (host, sandbox) {
                        (true, true) => {
                            eprintln!("piton: choose --host or --sandbox, not both");
                            return ExitCode::from(2);
                        }
                        (true, false) => Some(crate::launch::SessionRuntime::Host),
                        (false, true) => Some(crate::launch::SessionRuntime::Sandbox),
                        (false, false) => None,
                    },
                    checkout: match (new_worker, source) {
                        (true, true) => {
                            eprintln!("piton: choose --new-worker or --source, not both");
                            return ExitCode::from(2);
                        }
                        (true, false) => Some(crate::session::NewCheckout::NewWorker),
                        (false, true) => Some(crate::session::NewCheckout::Source),
                        (false, false) => None,
                    },
                    title,
                    prompt,
                    draft,
                },
            )
            .await
        }
        Cmd::Stop { session } => sessions::stop(&config, session).await,
        Cmd::Worker { action, json } => worker::run(&config, action, json).await,
        Cmd::Logging { action } => logging::run(action, &config).await,
        Cmd::State { action } => state(action, &config).await,
        Cmd::Agreements { action } => agreements::run(action, &config).await,
        Cmd::Project { action } => project::run(action, &config).await,
        Cmd::Tracker { action } => tracker::run(action, &config).await,
        Cmd::Trust { action } => trust::run(action, &config).await,
        Cmd::Setup { action, json } => setup(action, json, &config).await,
    }
}

async fn setup(action: SetupAction, json: bool, config: &crate::config::DaemonConfig) -> ExitCode {
    let (binary, link) = match &action {
        SetupAction::Check { binary, link } | SetupAction::Apply { binary, link, .. } => (binary.clone(), link.clone()),
    };
    let binary = binary
        .or_else(|| std::env::current_exe().and_then(std::fs::canonicalize).ok())
        .unwrap_or_else(|| PathBuf::from("piton"));
    let link = link.unwrap_or_else(|| config.paths.home.join(".local/bin/piton"));
    let env: crate::launch::Env = match crate::launch::login_shell_env().await {
        Some(env) => env,
        None => std::env::vars().collect(),
    };
    let tailnet = crate::setup::TailnetCheck::run(config, &env).await;
    let host = crate::setup::Host {
        config,
        env: &env,
        binary,
        link,
        daemon_running: tokio::net::UnixStream::connect(&config.socket).await.is_ok(),
        tailnet,
    };
    match action {
        SetupAction::Check { .. } => {
            let report = crate::setup::check(&host);
            match json {
                true => println!("{}", serde_json::to_string(&report).unwrap_or_default()),
                false => print!("{report}"),
            }
            let all_ok = report.steps.iter().all(|step| match step.status {
                crate::setup::Status::Ok { .. } | crate::setup::Status::Off { .. } => true,
                crate::setup::Status::Missing { .. } | crate::setup::Status::Failed { .. } => false,
            });
            if all_ok { ExitCode::SUCCESS } else { ExitCode::from(3) }
        }
        SetupAction::Apply { step, .. } => match crate::setup::apply(&host, &step) {
            Ok(report) => {
                match json {
                    true => println!("{}", serde_json::to_string(&report).unwrap_or_default()),
                    false => print!("{report}"),
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                match json {
                    true => println!(
                        "{}",
                        serde_json::json!({"format": crate::setup::FORMAT, "error": e.to_string()})
                    ),
                    false => eprintln!("piton: {e}"),
                }
                ExitCode::from(1)
            }
        },
    }
}

async fn state(action: StateAction, config: &crate::config::DaemonConfig) -> ExitCode {
    let db = config.state_db();
    let result = match action {
        StateAction::Export { file } => {
            crate::state::export(&db, &file).map(|()| format!("exported {} to {}", db.display(), file.display()))
        }
        StateAction::Import { file, force } => {
            // The daemon holds the database open; replacing it under a running daemon would lose the swap.
            if tokio::net::UnixStream::connect(&config.socket).await.is_ok() {
                eprintln!(
                    "piton: the daemon is running on {}; stop it first (`piton service uninstall`)",
                    config.socket.display()
                );
                return ExitCode::from(1);
            }
            crate::state::import(&file, &db, force)
                .map(|()| format!("imported {} into {}", file.display(), db.display()))
        }
    };
    match result {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("piton: {e}");
            ExitCode::from(1)
        }
    }
}

fn service(action: &ServiceAction, config: Option<&Path>) -> ExitCode {
    let result = match action {
        ServiceAction::Install => crate::setup::install_service(config).map(|path| {
            println!("installed {} ({})", crate::setup::SERVICE_LABEL, path.display());
        }),
        ServiceAction::Uninstall => crate::setup::uninstall_service().map(|path| {
            println!("removed {} ({})", crate::setup::SERVICE_LABEL, path.display());
        }),
        ServiceAction::Status => crate::setup::service_status().map(|text| print!("{text}")),
        ServiceAction::Reload => crate::setup::reload_service(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("piton: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn why(flags: &[&str]) -> Result<Option<WhyAccess>, String> {
        let argv: Vec<&std::ffi::OsStr> = ["piton", "sandbox", "why"]
            .iter()
            .chain(flags)
            .chain(&["/x"])
            .map(std::ffi::OsStr::new)
            .collect();
        let Cmd::Sandbox {
            action: SandboxAction::Why { access, .. },
        } = Cli::try_parse_from(&argv).map_err(|e| format!("{e:?}"))?.command
        else {
            return Err("not sandbox why".into());
        };
        Ok(access)
    }

    /// `sandbox why` checks one access: reading by default, or the one flag given; two are refused by the parser.
    #[test]
    fn sandbox_why_takes_one_access() {
        assert!(matches!(why(&[]), Ok(None)));
        assert!(matches!(why(&["--write"]), Ok(Some(WhyAccess::Write))));
        assert!(matches!(why(&["--connect"]), Ok(Some(WhyAccess::Connect))));
        assert!(matches!(why(&["--unix-bind"]), Ok(Some(WhyAccess::UnixBind))));
        assert!(matches!(why(&["--listen"]), Ok(Some(WhyAccess::Listen))));
        assert!(matches!(why(&["--service"]), Ok(Some(WhyAccess::Service))));
        assert!(why(&["--bind"]).is_err(), "renamed");
        for pair in [
            ["--write", "--unix-bind"],
            ["--connect", "--write"],
            ["--unix-bind", "--connect"],
            ["--listen", "--service"],
        ] {
            assert!(why(&pair).is_err(), "{pair:?}");
        }
    }
}
