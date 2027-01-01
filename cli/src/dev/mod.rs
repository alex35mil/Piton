//! The dev instance: a branch's daemon running beside the installed one, so the branch can be tested while sessions run
//! on the installed Piton. It has a folder of its own ([`instance`]) that every start recreates, with what a seed says
//! ([`seed`], [`conversation`]). Debug builds only: a release build's daemon never moves its socket. See "The dev
//! instance" in docs/design.md.

mod conversation;
mod instance;
mod seed;

use std::{
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use tokio::net::UnixStream;

use self::{
    conversation::Conversation,
    instance::{InstanceError, UsersSettings, io},
    seed::{Checkout, Project, SeedError, State},
};
pub use self::{instance::Instance, seed::Seed};
use crate::{
    config::{ConfigError, KeptGrants, Paths, home},
    daemon::{ControlRequest, ControlResponse, DraftTargetRequest, SessionCreate},
    launch::Env,
    pi::models::{ModelChoice, ModelRef, SessionModel, ThinkingLevel},
    project::{
        self,
        depot::{CloneEnd, Origin},
        git,
        remote::CommandFailure,
        update::{Fed, GitRunner},
    },
    session::{Lifecycle, NewCheckout, Owner, Placement, Record, StartedBy, WorkerPlacement, now_ms},
};

/// How long the new daemon may take to answer: it captures the login shell's environment first.
const START_TIMEOUT: Duration = Duration::from_secs(40);
/// How long the old daemon may take to exit: it stops every pi first (`setup::service` allows the same).
const STOP_TIMEOUT: Duration = Duration::from_secs(40);
const POLL: Duration = Duration::from_millis(100);
/// The branch the scratch projects have.
const BRANCH: &str = "main";

#[derive(Debug, thiserror::Error)]
pub enum DevError {
    #[error("the dev instance runs outside any sandbox: run this on the host")]
    InsideSandbox,
    #[error(transparent)]
    Seed(#[from] SeedError),
    #[error(transparent)]
    Instance(#[from] InstanceError),
    #[error("can't read your own configuration: {0}")]
    UsersSettings(#[from] ConfigError),
    #[error("project {project}: {message}")]
    Project { project: String, message: String },
    #[error("the dev database: {0}")]
    State(#[from] crate::state::StateError),
    #[error("can't start the dev daemon: {0}")]
    Spawn(std::io::Error),
    #[error("the dev daemon {what}; its log is {}", log.display())]
    NotUp { what: String, log: PathBuf },
    #[error("can't start session {title:?}: {message}")]
    Session { title: String, message: String },
    #[error("can't tell which process listens on {}", socket.display())]
    NoPeer { socket: PathBuf },
    #[error("the dev daemon (pid {pid}) didn't exit within {}s", STOP_TIMEOUT.as_secs())]
    StillRunning { pid: i32 },
}

/// This checkout, which built this binary.
fn checkout() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// The seeds kept in the repository, by name.
pub fn committed_seeds() -> PathBuf {
    checkout().join("seeds")
}

/// The model seeded sessions run on: the end-to-end tests' scripted one, which needs no credentials.
fn scripted_model() -> SessionModel {
    SessionModel {
        model: ModelRef::new("faux", "faux-1"),
        thinking: ThinkingLevel::Off,
    }
}

/// What a started instance has.
#[derive(Debug)]
pub struct Up {
    pub socket: PathBuf,
    pub log: PathBuf,
    pub sessions: usize,
}

/// Replaces the instance with a new one that has what `seed` says, and starts this build's daemon on it.
pub async fn up(mut instance: Instance, seed: &Seed) -> Result<Up, DevError> {
    refuse_sandbox()?;
    instance.check()?;
    let global = crate::config::global(&Paths::current());
    let host = global.host?;
    let users = UsersSettings {
        presets: global.project?.sandbox?.presets,
        tailscale: host.integrations.tailscale.integration(),
    };
    stop_daemon(&instance).await?;
    instance.recreate()?;
    instance.configure(
        &checkout().join("../pi"),
        &checkout().join("tests/fixtures/faux-extension.ts"),
        &users,
    )?;
    plant(&instance, seed)?;
    let mut daemon = start_daemon(&instance).await?;
    if let Err(e) = start_live(&instance, seed).await {
        // This process's own child: reaped by waiting for it, not by polling its pid. Best effort: the reason the start
        // failed is the one to report.
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(daemon.id() as i32),
            nix::sys::signal::Signal::SIGTERM,
        );
        let _ = daemon.wait();
        return Err(e);
    }
    Ok(Up {
        socket: instance.socket(),
        log: instance.log(),
        sessions: seed.session_count(),
    })
}

/// Stops the instance's daemon and its sessions. Whether one was running.
pub async fn stop(instance: &Instance) -> Result<bool, DevError> {
    refuse_sandbox()?;
    stop_daemon(instance).await
}

fn refuse_sandbox() -> Result<(), DevError> {
    match crate::launch::sandbox::inside() {
        true => Err(DevError::InsideSandbox),
        false => Ok(()),
    }
}

/// Stops whatever listens on the instance's socket, found through the kernel: a saved pid could be another process's.
async fn stop_daemon(instance: &Instance) -> Result<bool, DevError> {
    use nix::{
        errno::Errno,
        sys::signal::{Signal, kill},
        unistd::Pid,
    };
    let socket = instance.socket();
    let Ok(stream) = UnixStream::connect(&socket).await else {
        return Ok(false);
    };
    let pid = stream
        .peer_cred()
        .ok()
        .and_then(|cred| cred.pid())
        .filter(|pid| *pid > 1);
    let Some(pid) = pid else {
        return Err(DevError::NoPeer { socket });
    };
    drop(stream);
    let process = Pid::from_raw(pid);
    let _ = kill(process, Signal::SIGTERM);
    let started = Instant::now();
    while kill(process, None) != Err(Errno::ESRCH) {
        if started.elapsed() > STOP_TIMEOUT {
            return Err(DevError::StillRunning { pid });
        }
        tokio::time::sleep(POLL).await;
    }
    Ok(true)
}

/// The variables the daemon starts with, as launchd starts the installed one: its login shell adds the user's setup.
/// Nothing else of this process's reaches it: an agent's session may have started this, with its own proxy and tokens.
const KEPT_ENV: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TMPDIR",
    "PATH",
    "LANG",
    "PI_CODING_AGENT_DIR",
];

/// How the instance's daemon is told where pi's session files go.
const SESSIONS_ENV: &str = "PITON_DEV_SESSIONS";
/// Where pi puts its session files, when it's set.
const PI_SESSIONS_ENV: &str = "PI_CODING_AGENT_SESSION_DIR";

/// Keeps an instance's session files in its folder: `env`, what sessions start with, is the login shell's, which may set
/// a folder of the user's own. `sessions` is this process's [`SESSIONS_ENV`]; without it, this isn't an instance's
/// daemon and nothing changes.
fn keep_sessions_in(env: &mut Env, sessions: Option<String>) {
    env.remove(SESSIONS_ENV);
    if let Some(sessions) = sessions {
        env.insert(PI_SESSIONS_ENV.into(), sessions);
    }
}

/// [`keep_sessions_in`] for the daemon this process is.
pub fn keep_sessions(env: &mut Env) {
    keep_sessions_in(env, std::env::var(SESSIONS_ENV).ok());
}

async fn start_daemon(instance: &Instance) -> Result<Child, DevError> {
    let binary = instance.binary();
    std::env::current_exe()
        .and_then(|exe| std::fs::copy(exe, &binary))
        .map_err(io(&binary))?;
    let mut child = Command::new(&binary)
        .arg("--config-home")
        .arg(instance.config())
        .arg("daemon")
        .env_clear()
        .envs(KEPT_ENV.iter().filter_map(|name| Some((name, std::env::var_os(name)?))))
        .env(SESSIONS_ENV, instance.sessions())
        .env("PITON_LOGS_DIR", instance.logs())
        .current_dir(home())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Outlives this command: a host run that exits by itself leaves what it started running
        // (`processes::AfterExit::Release`).
        .process_group(0)
        .spawn()
        .map_err(DevError::Spawn)?;
    let not_up = |what: String| DevError::NotUp {
        what,
        log: instance.log(),
    };
    let started = Instant::now();
    loop {
        if let Ok(ControlResponse::Sessions { .. }) =
            crate::commands::control(&instance.socket(), ControlRequest::List).await
        {
            return Ok(child);
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(not_up(format!("ended while starting ({status})")));
        }
        if started.elapsed() > START_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(not_up(format!("didn't answer within {}s", START_TIMEOUT.as_secs())));
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Git for a scratch project's worker: on the host with hooks off, since the project holds only what the seed says.
struct ScratchGit;

impl GitRunner for ScratchGit {
    fn sandboxed(&self, checkout: &Path, args: &[&str]) -> Result<String, String> {
        git::read(checkout, args)
    }

    /// Only for content a clone lacks, and a scratch project's clones are whole.
    fn fed(&self, _checkout: &Path, args: &[&str], _fed: Fed) -> Result<String, String> {
        Err(format!("git {args:?} isn't run in a scratch project"))
    }

    fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
        Ok(CloneEnd {
            command: format!("git -c core.hooksPath=/dev/null {service}"),
            env: std::env::vars().collect(),
        })
    }

    /// A scratch project's remote is a folder on this Mac: it doesn't stall.
    fn remote(&self, command: Command, _silence: Duration) -> Result<String, CommandFailure> {
        project::depot::output(command).map_err(|stderr| CommandFailure::Failed { stderr })
    }

    fn stands(&self) -> Result<(), String> {
        Ok(())
    }
}

/// Writes what doesn't need a daemon: the projects, their workers, and the stopped sessions.
fn plant(instance: &Instance, seed: &Seed) -> Result<(), DevError> {
    let state = crate::state::State::open(&instance.state().join(crate::state::FILE))?;
    let now = now_ms();
    let mut key = 0;
    for project in &seed.projects {
        let failed = |message: String| DevError::Project {
            project: project.name.clone(),
            message,
        };
        let source = plant_project(instance, project).map_err(failed)?;
        let look = |path: &Path| {
            project::repository::Repository::at(path).map_err(|e| failed(format!("{}: {e}", path.display())))
        };
        let repository = look(&source)?;
        let found = state.source_found(&repository)?.project;
        let id = found.ok_or_else(|| failed("it's the Assistant's folder".into()))?;
        state.use_project(id, now)?;
        let env: Env = std::env::vars().collect();
        let origin = Origin {
            source: &repository,
            home: &crate::daemon::depot_folder(&instance.state(), id),
            env: &env,
            writable: &|_| false,
        };
        let mut workers = std::collections::BTreeSet::new();
        for session in &project.sessions {
            let workspace = match &session.checkout {
                Checkout::Source => source.clone(),
                Checkout::Worker { name } => {
                    let request = project::CreateRequest {
                        source: source.clone(),
                        name: name.clone(),
                        label: None,
                        item_id: None,
                        update: project::update::ProtectedFilesAnswer::Ask,
                    };
                    if workers.insert(name) {
                        let made = project::clone_worker(
                            &request,
                            &repository,
                            None,
                            None,
                            &instance.paths(),
                            &KeptGrants::none(),
                        )
                        .and_then(|cloned| match origin.open() {
                            Ok(depot) => cloned.reset(&ScratchGit, &depot, &|_| {}),
                            Err(refusal) => {
                                cloned.discard();
                                Err(refusal.into())
                            }
                        })
                        .map_err(|e| failed(format!("worker {name}: {e}")))?;
                        state.worker_made(id, &made.worker, &made.repository, now)?;
                    }
                    project::workers_dir(&source)
                        .ok_or_else(|| failed("it has no parent folder".into()))?
                        .join(name)
                }
            };
            let (minutes_ago, turns) = match &session.state {
                State::Stopped { minutes_ago, turns } => (*minutes_ago, turns),
                State::Live { .. } => continue,
            };
            for copy in 0..session.repeat {
                key += 1;
                let title = numbered(&session.title, copy, session.repeat);
                // Copies end a minute apart, so the list has an order.
                let ended_at = now.saturating_sub(minutes_ago.saturating_add(copy as u64).saturating_mul(60_000));
                let written = Conversation {
                    title: &title,
                    workspace: &workspace,
                    model: &scripted_model(),
                    ended_at,
                    turns,
                }
                .write(&instance.sessions())
                .map_err(io(&instance.sessions()))?;
                let lifecycle = Lifecycle::Stopped { file: written.file };
                state.put_session(&Record {
                    key,
                    owner: Owner::Standalone,
                    project: source.clone(),
                    runtime: session.runtime,
                    reviewers: Default::default(),
                    gates: Default::default(),
                    started_by: StartedBy::User,
                    title: Some(title),
                    item: None,
                    placement: match &session.checkout {
                        Checkout::Source => Placement::Source { lifecycle },
                        Checkout::Worker { name } => Placement::Worker {
                            worker: WorkerPlacement::Active {
                                name: name.clone(),
                                lifecycle,
                            },
                        },
                    },
                    created_at: written.started_at,
                    updated_at: ended_at,
                    message_at: Some(ended_at),
                    model: Some(scripted_model()),
                })?;
            }
        }
    }
    Ok(())
}

/// `title`, numbered when the seed repeats it.
fn numbered(title: &str, copy: usize, of: usize) -> String {
    match of {
        1 => title.to_string(),
        _ => format!("{title} {}", copy + 1),
    }
}

/// What a scratch project's repository ignores: the user's own settings.
const LOCAL_SETTINGS: &str = "/.piton/*.local.*";

/// Makes a scratch project: a repository with one commit of its files (its local settings ignored), and a bare `origin` that has it, which workers
/// are created from. Returns its folder.
fn plant_project(instance: &Instance, project: &Project) -> Result<PathBuf, String> {
    let source = instance.projects().join(&project.name);
    let remote = instance.remotes().join(format!("{}.git", project.name));
    let at = |path: &Path| {
        let path = path.display().to_string();
        move |e: std::io::Error| format!("{path}: {e}")
    };
    for folder in [&source, &remote] {
        std::fs::create_dir_all(folder).map_err(at(folder))?;
    }
    // Before the files: Git never reads a seed's as its own configuration (`--template=` keeps the user's hooks out).
    git::read(&source, &["init", "-q", "--template=", "-b", BRANCH])?;
    git::read(&remote, &["init", "-q", "--bare", "--template=", "-b", BRANCH])?;
    let exclude = source.join(".git/info/exclude");
    std::fs::create_dir_all(source.join(".git/info")).map_err(at(&exclude))?;
    std::fs::write(&exclude, format!("{LOCAL_SETTINGS}\n")).map_err(at(&exclude))?;
    for (path, text) in &project.files {
        let file = source.join(path);
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder).map_err(at(folder))?;
        }
        std::fs::write(&file, text).map_err(at(&file))?;
    }
    git::read(&source, &["config", "user.name", "Piton Dev"])?;
    git::read(&source, &["config", "user.email", "dev@piton.invalid"])?;
    git::read(&source, &["config", "commit.gpgsign", "false"])?;
    // `--force` for what the user's global ignores name; it would add the local settings too.
    let but_local = format!(":(exclude,top,glob){}", LOCAL_SETTINGS.trim_start_matches('/'));
    git::read(&source, &["add", "--all", "--force", "--", ".", &but_local])?;
    git::read(&source, &["commit", "-q", "--allow-empty", "-m", "Seed"])?;
    git::read(&source, &["remote", "add", "origin", &remote.to_string_lossy()])?;
    git::read(&source, &["push", "-q", "-u", "origin", BRANCH])?;
    git::read(&source, &["remote", "set-head", "origin", BRANCH])?;
    Ok(source)
}

/// Starts the seed's live sessions as the CLI does, each with its prompt on the scripted model.
async fn start_live(instance: &Instance, seed: &Seed) -> Result<(), DevError> {
    for project in &seed.projects {
        for session in &project.sessions {
            let prompt = match &session.state {
                State::Live { prompt } => prompt,
                State::Stopped { .. } => continue,
            };
            for copy in 0..session.repeat {
                let title = numbered(&session.title, copy, session.repeat);
                let choice = ModelChoice {
                    model: Some(Box::new(crate::pi::models::ModelSelection::Exact(
                        scripted_model().model,
                    ))),
                    thinking: Some(scripted_model().thinking),
                    ..ModelChoice::default()
                };
                let request = ControlRequest::Create(SessionCreate::Direct {
                    target: Box::new(DraftTargetRequest::NewSession {
                        project: crate::session::DraftProject::at(instance.projects().join(&project.name)),
                        checkout: Some(match &session.checkout {
                            Checkout::Source => NewCheckout::Source,
                            Checkout::Worker { name } => NewCheckout::Worker { name: name.clone() },
                        }),
                        runtime: Some(session.runtime),
                        item: None,
                        choice: Some(Box::new(choice)),
                        gates: None,
                    }),
                    text: crate::session::message_text::MessageText::read(prompt),
                    title: Some(title.clone()),
                });
                let message = match crate::commands::control(&instance.socket(), request).await {
                    Ok(ControlResponse::Created { .. }) => continue,
                    Ok(ControlResponse::Error { message }) | Err(message) => message,
                    Ok(ControlResponse::TrustNeeded { needed }) => needed.to_string(),
                    Ok(other) => format!("unexpected response: {other:?}"),
                };
                return Err(DevError::Session { title, message });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::{ClaudeCodeOptions, ClaudeLogin, IntegrationTable, Preset},
        session::SessionKind,
    };

    fn instance(dir: &Path) -> Instance {
        let mut instance = Instance::at(Some(dir.join("dev")));
        instance.recreate().unwrap();
        instance
    }

    #[test]
    fn a_seed_s_projects_workers_and_stopped_sessions_are_written() {
        let dir = tempfile::tempdir().unwrap();
        let instance = instance(dir.path());
        instance
            .configure(Path::new("/c/pi"), Path::new("/c/faux.ts"), &UsersSettings::default())
            .unwrap();
        let seed: Seed = toml::from_str(
            r##"
            [[projects]]
            name = "app"
            files = { "src/main.rs" = "fn main() {}", ".gitignore" = "target" }

            [[projects.sessions]]
            title = "Thread"
            repeat = 3
            minutes_ago = 10
            turns = [{ user = "Hi", assistant = "Hello" }]

            [[projects.sessions]]
            title = "Fix login"
            worker = "fix-login"
            turns = [{ user = "Fix it", assistant = "Done" }]

            [[projects.sessions]]
            title = "Waiting"
            worker = "waiting"
            live = "ask"
            "##,
        )
        .unwrap();
        plant(&instance, &seed).unwrap();

        let source = instance.projects().join("app");
        assert_eq!(project::diff::default_branch(&source).as_deref(), Some("main"));
        let state = crate::state::State::open(&instance.state().join(crate::state::FILE)).unwrap();
        // A live session's worker is made too; the session itself needs the daemon.
        let workers = state.workers(&source).unwrap();
        assert_eq!(workers.len(), 2);
        for worker in &workers {
            assert_eq!(worker.base.as_deref(), Some("main"));
            assert!(worker.path.join("src/main.rs").is_file());
            assert_eq!(project::resolve(&worker.path).unwrap().source(), source);
        }

        let sessions = state.sessions().unwrap();
        let titles: Vec<_> = sessions.iter().map(|s| s.title.as_deref().unwrap()).collect();
        assert_eq!(titles, ["Thread 1", "Thread 2", "Thread 3", "Fix login"]);
        assert!(sessions[0].message_at > sessions[1].message_at);
        assert_eq!(sessions[0].kind(), SessionKind::Thread);
        assert_eq!(sessions[3].kind(), SessionKind::Session);
        assert_eq!(sessions[3].workspace().unwrap(), workers[0].path);
        for session in &sessions {
            let Some(Lifecycle::Stopped { file }) = session.placement.lifecycle() else {
                panic!("stopped: {session:?}")
            };
            assert!(crate::pi::sessions::is_session_file(file));
            assert_eq!(file.parent().unwrap(), instance.sessions());
        }
    }

    /// The written configuration is one the daemon loads, with everything inside the instance.
    #[test]
    fn the_instance_s_configuration_keeps_its_daemon_in_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let instance = instance(dir.path());
        // The user's presets, one with an option of its own.
        let presets = [
            Preset::Rust,
            Preset::PiClaudeCode(ClaudeCodeOptions {
                login: Some(ClaudeLogin::Keychain),
            }),
        ];
        instance
            .configure(
                Path::new("/c/pi"),
                Path::new("/c/faux.ts"),
                &UsersSettings {
                    presets: presets.to_vec(),
                    tailscale: IntegrationTable {
                        enabled: None,
                        command: Some(vec!["/opt/tailscale".into()]),
                    },
                },
            )
            .unwrap();
        let config = crate::config::daemon(Some(&instance.config())).unwrap();
        assert_eq!(config.socket, instance.socket());
        assert_eq!(config.state_dir(), instance.state());
        assert_eq!(config.log, Some(instance.log()));
        assert_eq!(
            config.app_chat_folder(&Default::default()),
            instance.state().with_file_name("chat")
        );
        assert_eq!(config.roots, [instance.projects().to_string_lossy()]);
        assert_eq!(config.pi.package.as_deref(), Some(Path::new("/c/pi")));
        assert_eq!(config.pi.args, ["-e", "/c/faux.ts"]);
        assert!(!config.keep_awake);
        let relay = crate::notifications::PushDelivery::Relay("http://127.0.0.1:7359".into());
        assert_eq!(config.push, relay);
        // Served to the phone as the user's own daemon is, on a port of its own.
        let tailscale = &config.integrations.tailscale;
        assert_eq!(tailscale.choice, crate::config::IntegrationChoice::Auto);
        assert_eq!(tailscale.command, ["/opt/tailscale"]);
        assert_ne!(
            config.integrations.tailnet.port,
            crate::config::DaemonConfig::for_tests().integrations.tailnet.port
        );

        // A sandboxed session there may write pi's session files.
        let project = instance.projects().join("app");
        std::fs::create_dir_all(&project).unwrap();
        let workspace = project::Workspace {
            path: project.clone(),
            checkout: project,
            relation: project::Relation::Source,
        };
        let launch =
            crate::config::resolve_launch(&workspace, &instance.paths(), &crate::config::GrantFilter::All.into())
                .unwrap();
        let kept: Vec<Preset> = launch.sandbox.presets.iter().map(|entry| entry.value).collect();
        assert_eq!(kept, presets);
        assert!(
            launch
                .sandbox
                .filesystem
                .iter()
                .any(|(path, _)| Path::new(path.as_str()) == instance.sessions())
        );
    }

    /// The instance's session folder wins over the one the user's shell sets; another daemon keeps the user's.
    #[test]
    fn the_login_shell_s_session_folder_doesn_t_move_the_instance_s() {
        let shell: Env = [
            (PI_SESSIONS_ENV.to_string(), "/h/pi-sessions".to_string()),
            (SESSIONS_ENV.to_string(), "/dev/sessions".to_string()),
        ]
        .into();
        let mut dev = shell.clone();
        keep_sessions_in(&mut dev, Some("/dev/sessions".into()));
        assert_eq!(dev, [(PI_SESSIONS_ENV.to_string(), "/dev/sessions".to_string())].into());
        let mut installed = shell;
        keep_sessions_in(&mut installed, None);
        assert_eq!(
            installed,
            [(PI_SESSIONS_ENV.to_string(), "/h/pi-sessions".to_string())].into()
        );
    }

    #[test]
    fn only_an_instance_s_folder_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("dev");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("mine"), "").unwrap();
        let mut other = Instance::at(Some(root.clone()));
        assert!(matches!(other.recreate(), Err(InstanceError::NotAnInstance { .. })));
        assert!(root.join("mine").exists());

        std::fs::remove_file(root.join("mine")).unwrap();
        other.recreate().unwrap();
        std::fs::write(root.join("left"), "").unwrap();
        other.recreate().unwrap();
        assert!(!root.join("left").exists());

        let long = Instance::at(Some(dir.path().join("x".repeat(100))));
        assert!(matches!(long.check(), Err(InstanceError::SocketTooLong { .. })));
    }
}
