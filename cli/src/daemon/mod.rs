//! The running daemon: startup and shutdown, the registry of live sessions, and reloading the global configuration.
//!
//! - [`socket`]: the Unix socket; a hello picks `rpc`, `control`, or the apps' `view` protocol.
//! - [`control`]: control requests.
//! - [`rpc`]: `piton attach` connections.
//! - [`protocol`]: the local socket's messages, shared with the CLI.
//! - [`awake`], [`watch`]: keep-awake, and reloading on file changes.
//! - [`backups`]: the daily backup of the state, and what the apps hear when there's none.

mod agent_conversations;
mod agreements;
mod awake;
mod backups;
mod blockers;
mod browser;
mod chats;
mod clone_members;
mod commands;
mod context;
mod control;
mod conversation;
mod credentials;
mod defaults;
mod depots;
mod project_apps;
mod project_moves;
pub(crate) use defaults::SessionDefaults;
mod drafts;
mod failed_starts;
mod feed;
mod files;
mod flags;
mod limits;
mod linked_work;
mod lookup;
mod merge_queue;
mod messages;
mod models;
mod notifications;
mod own_work;
mod own_work_changes;
mod pi_files;
mod places;
mod preview_comments;
mod previews;
mod processes;
mod projects;
mod protocol;
mod refusals;
mod relations;
mod restart;
mod route;
mod rpc;
mod search;
mod session_starts;
mod socket;
mod source_updates;
mod stages;
mod status_publishing;
mod subagents;
mod titles;
mod tracker;
mod tracker_connections;
mod usage;
mod watch;
mod work_changes;
mod work_feeds;
#[expect(dead_code, reason = "sessions of items (#1133) open the folders and wait for a save")]
mod work_files;
mod worker_deletions;
mod workers;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use tokio::{
    net::{UnixListener, UnixStream},
    sync::Notify,
};

pub use self::{
    agreements::Agreements,
    browser::Getting,
    chats::{ChatEntry, ChatRequestError, ChatState},
    conversation::Conversation,
    credentials::{Secrets as CredentialSecrets, Shown as CredentialRefresh},
    depots::folder as depot_folder,
    drafts::{Answer as DraftAnswer, Changes, SentDraft, ShownDrafts, TargetRequest as DraftTargetRequest},
    failed_starts::RetryRefusal,
    feed::Following,
    merge_queue::MergeTurn,
    messages::Sent as MessageSent,
    notifications::{Attention, UserAt},
    own_work::{More, OwnBlockedBy, OwnBlocker, OwnFound, OwnItem, OwnWork, OwnWorkRefusal},
    own_work_changes::{
        NewOwnItem, OwnChange, OwnChanged, OwnEdit, OwnStage, Setting, Words, comment_version, item_version,
    },
    places::deleted_workers_source,
    project_apps::{AlwaysOffer, Asks, ProjectAppAction, ProjectAppPlan, ProjectAppRefusal, ProjectAppStart},
    project_moves::ProjectMoved,
    projects::PROJECT_HISTORY_PAGE,
    protocol::{
        AttachControl, ControlRequest, ControlResponse, EndReason, FRAME_CONTROL, FRAME_RECORD, Hello,
        PROTOCOL_VERSION, WorkerEntry,
    },
    refusals::Refusal,
    route::{Caller, CreateRequest as SessionCreate, Created, RetryAnswers, RouteError},
    session_starts::{PlannedStart, StartRefusal, StartRequest, Started},
    source_updates::{SourceUpdateError, SourceUpdated},
    subagents::SubagentError,
    tracker_connections::{Named, Said, Stands, TrackerStatus},
    work_changes::{Side, WorkChange},
    work_feeds::WatchedWork,
    worker_deletions::{Accepted as DeletionAccepted, DeleteConsent, Deleted, NotCleared},
};
#[cfg(test)]
pub use self::{
    clone_members::ChatFate,
    conversation::Match,
    credentials::{
        Affected as CredentialSession, Failed as CredentialFailed, InUse as CredentialInUse,
        Listing as CredentialListing, Outcome as CredentialOutcome, Reply as CredentialReply,
    },
    drafts::{NewSessionDraft, Now as DraftNow, ShownDraft},
    project_apps::Holder,
    projects::{
        OpenedProject, ProjectEntry, ProjectHistory, ProjectHistoryEntry, ProjectOpen, ProjectState, ProjectWorker,
        Projects, TrackerState, WorkflowsState,
    },
    restart::Restarted,
    search::{FoundSession, ResultPlace, SearchResult, SearchResults},
    worker_deletions::{
        DeleteCheck, DeleteCheckChat, DeleteCheckChild, DeleteCheckReply, DeleteCheckSession, DeleteCheckWorker,
        SessionFate, SessionNow,
    },
};
use crate::{
    config::{DaemonConfig, ReadFrom, TrustAbout},
    launch::{self, Env, LaunchError, SessionArg, SessionRuntime},
    project::{
        Relation, Workspace,
        place::{CheckoutPlace, PlaceRefusal},
        repository::Repository,
    },
    session::{self, Hooks, LaunchSpec, SessionHandle, SessionKey, StopReason, lock},
    state::TrustRow,
};

/// One snapshot for both provider discovery and the session it will start.
struct SessionLaunch {
    /// Where it runs, looked at again right before pi starts.
    place: CheckoutPlace,
    config: Arc<DaemonConfig>,
    workspace: Workspace,
    prepared: launch::Prepared,
    launch_config: crate::config::LaunchConfig,
    package: launch::package::PackageLoad,
    trust: crate::trust::WorkspaceTrust,
}

pub struct Daemon {
    /// The configuration in effect: replaced when the global files change. Each launch, session, and request takes
    /// the current one; keys that need a restart are read once at start from `started`.
    config: std::sync::RwLock<Arc<DaemonConfig>>,
    /// The global files as the apps see them: values, where each is set, and keys waiting for a restart.
    app_settings: Mutex<crate::apps::SettingsSnapshot>,
    base_env: Env,
    /// The external programs and whether each is used, decided at start from `[integrations]` and the login shell's
    /// PATH.
    integrations: crate::integrations::Integrations,
    sessions: Mutex<BTreeMap<SessionKey, SessionHandle>>,
    /// Every Piton session's record and draft (`route`).
    records: route::Records,
    /// The pis that exited by themselves lately, which a shutdown right after keeps for the next start (`route`).
    exits: Mutex<route::Exits>,
    drafts: drafts::Drafts,
    next_key: AtomicU64,
    next_client: AtomicU64,
    status_changed: Arc<Notify>,
    /// Fires whenever the session list (membership, status, clients, identity, title) may have changed.
    list_changed: tokio::sync::broadcast::Sender<()>,
    /// What the open Mac apps show themselves while push isn't in use.
    local_notifications: tokio::sync::broadcast::Sender<Arc<crate::notifications::LocalNotification>>,
    /// This host's identity, from the state database.
    host_id: String,
    /// The state database, open for the daemon's life: trust decisions are read at every launch and written by clients.
    state: Arc<Mutex<crate::state::State>>,
    /// Fires when host logging changes, so the expiry task re-arms.
    logging_changed: Arc<Notify>,
    /// Every live token for `agent.sock`: sessions', calls', and launch helpers'.
    agent_tokens: Arc<crate::agent::Tokens>,
    /// One lock per source checkout: worker creations and source updates there run one at a time, whoever asks.
    worker_locks: workers::SourceLocks,
    /// The worker deletions that aren't over.
    deletions: Mutex<worker_deletions::Deletions>,
    /// Which model each pi model pattern names, and its provider's extension (`pi::providers`).
    providers: crate::pi::providers::Cache,
    /// The models a workspace's new sessions can use (`pi::models`).
    models: crate::pi::models::Cache,
    /// The commands a workspace's new sessions have (`pi::commands`).
    commands: crate::pi::commands::Cache,
    /// Drafts' images, as files in the state folder.
    attachments: crate::session::attachments::Store,
    /// Previews' pages, as files in the state folder (`previews`).
    preview_files: crate::previews::Files,
    /// Items' work folders: saving what agents write there.
    work_files: work_files::WorkFiles,
    /// The boards and items' pages the apps have open.
    work_feeds: work_feeds::WorkFeeds,
    /// Held while a preview's drafts go to an agent (`preview_comments`).
    comment_sends: tokio::sync::Mutex<()>,
    /// The tracker's and forge's tokens, in memory only (`tracker/tokens.rs`).
    tokens: crate::tracker::Tokens,
    /// The credential refresh (`credentials`): waiting for its sessions, restarting them, or how the last one ended.
    refresh: Mutex<credentials::Refresh>,
    /// The newest rate limits per account, and each live session's accounts (`limits`).
    limits: Mutex<limits::Store>,
    /// What each running session keeps of its project's settings ([`Daemon::kept_grants`]).
    kept: Mutex<std::collections::HashMap<SessionKey, crate::config::KeptGrants>>,
    searched: crate::trust::Searched,
    /// The sources whose first commits are being read (`places`).
    reading_commits: Arc<Mutex<std::collections::BTreeSet<crate::project::identity::FolderId>>>,
    /// Each live session's context reads: scheduled, watched, and its last tracker and forge read (`context`).
    context_reads: Mutex<context::Reads>,
    /// The sessions in their first run (`stages`): one for a tracker item is starting until its workflow starts.
    first_runs: Mutex<std::collections::BTreeSet<SessionKey>>,
    /// The projects whose Statuses are being written to their tracker (`status_publishing`).
    publishing: Mutex<status_publishing::Publishing>,
    /// What a session asks about its project's files now (`agreements`).
    asking_agreements: Mutex<agreements::Asking>,
    /// The chats the user let start sessions until the daemon restarts (`session_starts`).
    session_starts: session_starts::Grants,
    /// Messages between agents: the loop limit's counts and the child events last sent (`messages`).
    mailbox: Mutex<messages::Mailbox>,
    /// Held while a merge queue changes, so each change starts from the one before (`merge_queue`).
    merge_queue_changes: Mutex<()>,
    /// Where the user is, and the notifications they haven't dealt with (`notifications`).
    notifier: Mutex<notifications::Notifier>,
    /// The connections to the relay notifications go to.
    relay: reqwest::Client,
    /// What every session's pi and commands started (`processes`).
    processes: Arc<crate::processes::Registry>,
    /// The projects' apps the sessions run (`project_apps`).
    project_apps: crate::project_apps::ProjectApps,
    /// The browser web pages open in (`browser`).
    browser: browser::Browser,
    /// Searching every session (`search`): the files there are, and the thread that indexes them.
    search: search::Search,
    /// The chat Find last looked in: its earlier files' messages (`chats/history.rs`).
    earlier_messages: chats::EarlierMessages,
    /// What the chats' list shows of the configuration, for showing only (`chats/shown_defaults.rs`).
    shown_defaults: chats::ShownDefaults,
    /// The favorite projects the chats' list marks (`chats/list.rs`).
    favorites: Mutex<chats::Favorites>,
    backups: backups::Daily,
}

#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    #[error("another piton daemon is listening on {0}")]
    AlreadyRunning(PathBuf),
    #[error("socket {path}: {source}")]
    Socket { path: PathBuf, source: std::io::Error },
    #[error("state database: {0}")]
    State(#[from] crate::state::StateError),
}

/// What the process that becomes pi compares: `place` and where its settings and `trust` came from, and the folder a
/// resumed file names, where pi works.
fn folder_of_run(
    place: &CheckoutPlace,
    trust: &crate::trust::WorkspaceTrust,
    home: &Path,
    run: &session::Run,
) -> Result<launch::folder_check::FolderCheck, PlaceRefusal> {
    use crate::pi::sessions::{NamedFolder, named_folder};
    let check = launch::folder_check::FolderCheck::of(place, trust, home)?;
    let Some(file) = run.file() else {
        return Ok(check);
    };
    match named_folder(file) {
        NamedFolder::Folder(folder) => Ok(check.also(folder)),
        NamedFolder::Unwritten | NamedFolder::Unnamed => Ok(check),
        NamedFolder::Unreadable => Err(PlaceRefusal::Unreadable {
            path: file.clone(),
            message: "it doesn't say which folder it belongs to".into(),
        }),
    }
}

/// A decision, with the number an answer about it names: none when no answer can be kept.
#[derive(Debug)]
pub struct TrustStatus {
    pub decided: crate::trust::Decided,
    pub repository: Option<u64>,
}

/// Why a trust decision can't be recorded or read.
#[derive(Debug, thiserror::Error)]
pub enum TrustError {
    #[error("{0}")]
    Workspace(String),
    #[error(transparent)]
    Decide(crate::trust::DecideError),
}

/// What a trust request names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustTarget {
    /// The repository of a workspace.
    Repository(std::path::PathBuf),
    /// The settings of a folder above projects.
    Folder(std::path::PathBuf),
    /// The fnox files in a repository that fnox loads for a workspace.
    Fnox(std::path::PathBuf),
    /// One of a workspace's own questions, by what it was asked about: never another folder.
    Question {
        workspace: std::path::PathBuf,
        about: crate::config::TrustSubject,
        source: std::path::PathBuf,
    },
}

impl TrustTarget {
    /// As the command line names it: a path, and what it stands for.
    pub fn of(about: crate::config::TrustSubject, path: std::path::PathBuf) -> Self {
        match about {
            crate::config::TrustSubject::Repository => TrustTarget::Repository(path),
            crate::config::TrustSubject::Folder => TrustTarget::Folder(path),
            crate::config::TrustSubject::Fnox => TrustTarget::Fnox(path),
        }
    }
}

pub async fn run(config: DaemonConfig) -> Result<(), DaemonError> {
    let socket = config.socket.clone();
    crate::logging::set_policy(crate::logging::State {
        policy: config.logging.mode.policy(),
        default: config.logging.mode,
    });
    if let Some(path) = &config.log
        && let Err(e) = crate::logging::init(path)
    {
        eprintln!("piton: can't open log {}: {e}", path.display());
    }
    // First line of every start, so the log shows which build was running when.
    crate::log!("piton {} starting (pid {})", crate::VERSION, std::process::id());
    crate::log!("open files: {}", crate::processes::open_files::raise());
    if let Some(note) = config.ignored_socket_note() {
        crate::log!("warning: {note}");
    }
    if UnixStream::connect(&socket).await.is_ok() {
        return Err(DaemonError::AlreadyRunning(socket));
    }
    if let Some(dir) = socket.parent() {
        std::fs::create_dir_all(dir).map_err(|source| DaemonError::Socket {
            path: socket.clone(),
            source,
        })?;
    }
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).map_err(|source| DaemonError::Socket {
        path: socket.clone(),
        source,
    })?;
    set_owner_only(&socket);
    let agent_socket = config.agent_socket();
    let agent_listener = crate::agent::bind(&agent_socket).map_err(|source| DaemonError::Socket {
        path: agent_socket.clone(),
        source,
    })?;

    let mut base_env: Env = match config.env.login_shell {
        true => match launch::login_shell_env().await {
            Some(env) => env,
            None => {
                crate::log!("couldn't capture the login shell environment; using the daemon's own");
                std::env::vars().collect()
            }
        },
        false => std::env::vars().collect(),
    };
    // The launchd marker describes this process, not pi's: a piton run inside a session (tests, the CLI) would
    // otherwise think it's the service and stop writing to stderr.
    base_env.remove("PITON_SERVICE");
    crate::dev::keep_sessions(&mut base_env);
    // What pi will be launched with: if it's missing here, sessions fail to start.
    let pi = config.pi.command.first().map(String::as_str).unwrap_or("pi");
    let pi_found = match launch::resolve_program(pi, &base_env) {
        resolved if resolved.contains('/') => format!("{pi}={resolved}"),
        _ => format!("{pi}=NOT FOUND"),
    };
    let integrations = crate::integrations::Integrations::resolve(&config, &base_env);
    // pi's own agent dir: unset means pi's default (~/.pi/agent), not the user's usual setup.
    let agent_dir = base_env
        .get("PI_CODING_AGENT_DIR")
        .map_or("unset (pi's default)", String::as_str);
    crate::log!(
        "environment: {} variables; {pi_found}, {}; PI_CODING_AGENT_DIR={agent_dir}",
        base_env.len(),
        integrations.describe()
    );

    // Socket folders of sessions that ended without their hook running (a crash, a kill).
    launch::claude_sockets::sweep(base_env.get("TMPDIR").map(Path::new), &config.state_dir());
    // The addon pi consumes lift tokens with, matching this build; a session without it offers no live lifts.
    match crate::agent::lift::install(&config.state_dir()) {
        Ok(Some(path)) => crate::log!("lifts: addon at {}", path.display()),
        Ok(None) => crate::log!("lifts: not on this platform"),
        Err(e) => crate::log!("lifts: can't write the addon: {e}; pi's sandbox can't be widened live"),
    }
    let state = crate::state::State::open(&config.state_db())?;
    let host_id = state.host_id()?;
    let state = Arc::new(Mutex::new(state));
    crate::log!("state: {} (host {host_id})", config.state_db().display());
    let app_settings = crate::apps::SettingsSnapshot::new(&config.paths, &integrations);
    let attachments = crate::session::attachments::Store::new(&config.state_dir());
    let preview_files = crate::previews::Files::new(&config.state_dir());
    let work_files = work_files::WorkFiles::new(state.clone(), &config.state_dir());
    let versions = crate::browser::Versions::new(&config.state_dir());
    let list_changed = tokio::sync::broadcast::channel(64).0;
    let daemon = Arc::new(Daemon {
        config: std::sync::RwLock::new(Arc::new(config)),
        app_settings: Mutex::new(app_settings),
        base_env,
        integrations,
        sessions: Mutex::new(BTreeMap::new()),
        records: route::Records::default(),
        exits: Mutex::new(route::Exits::default()),
        drafts: drafts::Drafts::new(list_changed.clone()),
        next_key: AtomicU64::new(first_session_key()),
        next_client: AtomicU64::new(1),
        status_changed: Arc::new(Notify::new()),
        list_changed,
        local_notifications: tokio::sync::broadcast::channel(64).0,
        host_id,
        work_files,
        state,
        logging_changed: Arc::new(Notify::new()),
        agent_tokens: Arc::new(crate::agent::Tokens::default()),
        worker_locks: workers::SourceLocks::default(),
        deletions: Mutex::new(worker_deletions::Deletions::default()),
        providers: crate::pi::providers::Cache::default(),
        models: crate::pi::models::Cache::default(),
        commands: crate::pi::commands::Cache::default(),
        attachments,
        preview_files,
        work_feeds: Default::default(),
        comment_sends: tokio::sync::Mutex::default(),
        tokens: crate::tracker::Tokens::default(),
        refresh: Mutex::new(credentials::Refresh::default()),
        limits: Mutex::new(limits::Store::default()),
        kept: Mutex::default(),
        searched: Default::default(),
        reading_commits: Default::default(),
        context_reads: Mutex::new(context::Reads::default()),
        publishing: Mutex::default(),
        asking_agreements: Mutex::default(),
        first_runs: Mutex::default(),
        session_starts: session_starts::Grants::default(),
        mailbox: Mutex::new(messages::Mailbox::default()),
        merge_queue_changes: Mutex::default(),
        notifier: Mutex::new(notifications::Notifier::default()),
        relay: crate::notifications::relay::client(),
        processes: Arc::default(),
        project_apps: crate::project_apps::ProjectApps::default(),
        browser: browser::Browser::new(versions, crate::browser::release::Source::default()),
        search: search::Search::default(),
        earlier_messages: chats::EarlierMessages::default(),
        shown_defaults: chats::ShownDefaults::default(),
        favorites: Mutex::default(),
        backups: backups::Daily::default(),
    });
    daemon.follow_processes();
    daemon.subagents_at_start();
    daemon.load_deletions()?;
    let interrupted = daemon.load_sessions()?;
    daemon.load_deletion_sessions()?;
    daemon.sweep_previews();
    daemon.end_left_project_apps().await;
    daemon.resume_restored();
    daemon.archive_missed();
    daemon.messages_at_start();
    daemon.merge_queues_at_start();
    daemon.publish_at_start();
    daemon.check_blockers();
    daemon.ensure_listed_chats();
    daemon.failed_starts_at_start(interrupted);
    daemon.continue_deletions();
    daemon.start_indexing();
    daemon.follow_work();
    daemon.follow_work_files();
    daemon.back_up_daily();
    tokio::spawn(crate::daemon::awake::run(daemon.clone()));
    tokio::spawn(credential_refresh_watch(daemon.clone()));
    tokio::spawn(credentials::forget_unused_tokens(daemon.clone()));
    tokio::spawn(logging_expiry(daemon.clone()));
    tokio::spawn(notifications::gone_sessions_watch(daemon.clone()));
    crate::daemon::watch::spawn(daemon.clone());
    tokio::spawn(crate::agent::serve(daemon.clone(), agent_listener));
    tokio::spawn(refusals::watch(daemon.clone()));
    let tailnet = daemon.config().integrations.tailnet.clone();
    // Remote access is optional: the apps are served on the tailnet while Tailscale is used, and without it the daemon
    // still serves local clients.
    match &daemon.integrations.tailscale {
        crate::integrations::IntegrationState::Used(tailscale) => {
            tokio::spawn(crate::apps::serve_tailnet(daemon.clone(), tailscale.clone(), tailnet));
        }
        crate::integrations::IntegrationState::Off(crate::integrations::OffReason::Disabled) => {
            crate::log!("tailnet: not listening: tailscale is turned off")
        }
        crate::integrations::IntegrationState::Off(crate::integrations::OffReason::NotInstalled) => {
            crate::log!("tailnet: not listening: tailscale isn't installed")
        }
        crate::integrations::IntegrationState::Unavailable(unavailable) => {
            crate::log!("tailnet: not listening: {unavailable}")
        }
    }
    crate::log!("listening on {} (pid {})", socket.display(), std::process::id());

    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).map_err(|source| {
        DaemonError::Socket {
            path: socket.clone(),
            source,
        }
    })?;
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let daemon = daemon.clone();
                    tokio::spawn(async move { daemon.serve(stream).await });
                }
                Err(e) => crate::log!("accept failed: {e}"),
            },
            _ = tokio::signal::ctrl_c() => break,
            _ = term.recv() => break,
        }
    }
    crate::log!("shutting down");
    daemon.shutdown().await;
    crate::log!("stopped");
    let _ = std::fs::remove_file(&socket);
    let _ = std::fs::remove_file(&agent_socket);
    Ok(())
}

/// Moves a waiting credential refresh on whenever the sessions change (a status, a session ending).
async fn credential_refresh_watch(daemon: Arc<Daemon>) {
    let mut changed = daemon.list_changed.subscribe();
    loop {
        match changed.recv().await {
            Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => daemon.credential_refresh_tick(),
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        }
    }
}

/// Pushes the daemon state when a timed debug policy expires, so the apps show the return to the default.
async fn logging_expiry(daemon: Arc<Daemon>) {
    let changed = daemon.logging_changed.clone();
    loop {
        let deadline = match crate::logging::current_policy().policy {
            crate::logging::Policy::Debug {
                expiration: crate::logging::Expiration::Until { unix_ms },
            } => Some(unix_ms),
            crate::logging::Policy::Info
            | crate::logging::Policy::Debug {
                expiration: crate::logging::Expiration::Manual,
            } => None,
        };
        match deadline {
            Some(unix_ms) => {
                let wait = std::time::Duration::from_millis(unix_ms.saturating_sub(crate::logging::now_ms()));
                tokio::select! {
                    () = tokio::time::sleep(wait) => {
                        crate::log!("logging: debug expired");
                        let _ = daemon.list_changed.send(());
                    }
                    () = changed.notified() => {}
                }
            }
            None => changed.notified().await,
        }
    }
}

/// Session keys are unique across daemon restarts, so a client resuming "session N" after a restart can't land on a
/// different session that reused the number: each run starts from the current time in milliseconds. Stays exact in
/// Swift's `UInt64` and JavaScript's doubles (below 2^53) for a few hundred thousand years.
fn first_session_key() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.as_millis() as u64)
}

fn set_owner_only(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

impl Daemon {
    /// Live pi processes (working, idle, or stopping).
    pub fn session_count(&self) -> usize {
        lock(&self.sessions).len()
    }

    /// Whether keep-awake is enabled: `daemon.keep_awake` in the host file, on by default.
    pub fn keep_awake(&self) -> bool {
        self.config().keep_awake
    }

    /// Switches host logging until the policy expires or the daemon restarts. Clients see the change in the pushed
    /// daemon state; the expiry task pushes it again when a deadline passes.
    pub fn set_logging(&self, policy: crate::logging::Policy) {
        let default = self.config().logging.mode;
        crate::log!("logging: {policy:?} (default {default:?})");
        crate::logging::set_policy(crate::logging::State { policy, default });
        self.logging_changed.notify_one();
        let _ = self.list_changed.send(());
    }

    /// Daemon-wide state for the apps. `awake` is what keep-awake does with the current sessions; `awake` follows
    /// the same rule (a failed `caffeinate` is logged), so a reply never shows a stale value from before that task
    /// caught up.
    /// Client settings are resolved for `device`, the asking connection's.
    pub fn state(&self, device: crate::config::Device) -> crate::apps::DaemonState {
        let sessions = self.session_count();
        let keep_awake = self.keep_awake();
        let badge = self.connected_badge(device);
        let app_settings = lock(&self.app_settings);
        crate::apps::DaemonState {
            version: crate::VERSION.to_string(),
            host_id: self.host_id.clone(),
            keep_awake,
            push_notifications: self.config().push.turned_on(),
            badge,
            awake: keep_awake && sessions > 0,
            sessions,
            logging: crate::logging::current_policy(),
            settings: app_settings.info(device),
            settings_sections: crate::apps::settings_sections(device),
            keyboard_shortcuts: app_settings.keyboard_shortcuts.clone(),
            session_flags: self.config().flags.offered(),
            status_labels: self.config().status_labels.clone(),
            theme: app_settings.theme(device),
            settings_error: app_settings.error.clone(),
            backup_problem: self.backup_problem(),
            credential_refresh: self.credential_refresh(),
        }
    }

    /// mise for worker trust: `None` when it's off; a refusal when it's enabled but not installed.
    fn worker_mise(&self) -> Result<Option<crate::project::Mise>, crate::project::WorkerRefusal> {
        let mise = self
            .integrations
            .mise
            .optional()
            .map_err(crate::project::WorkerRefusal::integration_unavailable)?;
        Ok(mise.map(|mise| crate::project::Mise {
            program: mise.program.clone(),
            args: mise.args.clone(),
            env: self.base_env.clone(),
        }))
    }

    pub fn status_changed(&self) -> Arc<Notify> {
        self.status_changed.clone()
    }

    pub fn status_changed_broadcast(&self) -> &tokio::sync::broadcast::Sender<()> {
        &self.list_changed
    }

    /// Who may ask over `agent.sock`: every live caller's token.
    pub fn agent_tokens(&self) -> &Arc<crate::agent::Tokens> {
        &self.agent_tokens
    }

    /// The configuration in effect now.
    pub fn config(&self) -> Arc<DaemonConfig> {
        self.config
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Rereads the global files after a change (from the apps or by hand). A valid result replaces the configuration
    /// (the socket stays the running one) and is pushed to the apps; an invalid one keeps the last good values and
    /// tells the apps why.
    pub fn reload_config(self: &Arc<Self>) {
        let mut snapshot = lock(&self.app_settings);
        self.reload_locked(&mut snapshot);
    }

    /// Rereads with the app settings lock held, so a write and the reload after it never interleave with another
    /// writer or the watcher, and an older read never replaces a newer configuration.
    fn reload_locked(self: &Arc<Self>, snapshot: &mut crate::apps::SettingsSnapshot) {
        let current = self.config();
        // The daemon's options from the host file alone: a broken client file stops only the apps' list.
        match crate::config::host(&current.paths) {
            Ok(host) => {
                let mut new = crate::config::DaemonConfig::new(&host, current.paths.clone());
                // What needs a restart keeps the values the daemon started with; the apps see them as pending.
                new.socket = current.socket.clone();
                new.log = current.log.clone();
                new.env = current.env.clone();
                new.integrations = current.integrations.clone();
                let mode = new.logging.mode;
                let keep_awake = new.keep_awake;
                let zones = new.zones;
                let backup_folder = new.backup_folder();
                let verbs = (new.verbs != current.verbs).then(|| new.verbs.clone());
                *self.config.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::new(new);
                if mode != current.logging.mode {
                    let mut state = crate::logging::current_policy();
                    state.default = mode;
                    crate::logging::set_policy(state);
                    self.logging_changed.notify_one();
                }
                if keep_awake != current.keep_awake {
                    crate::log!("keep-awake turned {}", if keep_awake { "on" } else { "off" });
                    self.status_changed.notify_one();
                }
                if backup_folder != current.backup_folder() {
                    self.backup_folder_changed();
                }
                if zones != current.zones {
                    self.zones_changed(zones);
                }
                if let Some(verbs) = verbs {
                    self.verbs_changed(&verbs);
                }
                // They may say another way to read one.
                self.tokens.forget();
                // A new favorite's chat, so the list has it.
                self.ensure_listed_chats();
                crate::log!("config: reloaded the global files");
            }
            Err(e) => {
                crate::log!("config: the global files can't be used ({e}); keeping the last good values");
            }
        }
        snapshot.reload(&current.paths);
        let _ = self.list_changed.send(());
    }

    /// Applies a change from the apps to its global file, then rereads the files.
    pub fn set_app_setting(
        self: &Arc<Self>,
        change: crate::apps::SettingChange,
    ) -> Result<(), crate::apps::SettingError> {
        let mut snapshot = lock(&self.app_settings);
        crate::apps::write_setting(&self.config().paths, &change)?;
        crate::log!("config: {} ({:?}) changed from the apps", change.key, change.scope);
        self.reload_locked(&mut snapshot);
        Ok(())
    }

    /// Applies a change to one entry of a per-entry setting from the apps, in its own file, then rereads the files.
    pub fn set_app_setting_entry(
        self: &Arc<Self>,
        edit: crate::apps::SettingEntryEdit,
    ) -> Result<(), crate::apps::SettingError> {
        let mut snapshot = lock(&self.app_settings);
        crate::apps::write_setting_entry(&self.config().paths, &edit)?;
        crate::log!(
            "config: an entry of {} ({:?}) changed from the apps",
            edit.key(),
            edit.scope()
        );
        self.reload_locked(&mut snapshot);
        Ok(())
    }

    /// Changes bindings in the client file's keymap blocks, in one write, then rereads the files.
    pub fn edit_keymap(self: &Arc<Self>, edits: &[crate::config::BlockEdit]) -> Result<(), crate::config::EditError> {
        let mut snapshot = lock(&self.app_settings);
        crate::config::edit_keymap(&self.config().paths, edits)?;
        crate::log!(
            "config: keyboard shortcuts changed from the apps ({} change(s) in {} block(s))",
            edits.iter().map(|edit| edit.changes.len()).sum::<usize>(),
            edits.len()
        );
        self.reload_locked(&mut snapshot);
        Ok(())
    }

    pub fn next_client_id(&self) -> u64 {
        self.next_client.fetch_add(1, Ordering::Relaxed)
    }

    pub fn session(&self, key: SessionKey) -> Option<SessionHandle> {
        lock(&self.sessions).get(&key).cloned()
    }

    /// Shows `text` as a warning in `key`'s conversation, while it runs.
    pub fn warn_session(&self, key: SessionKey, text: String) {
        if let Some(handle) = self.session(key) {
            let _ = handle.tx.send(crate::session::SessionCmd::Notice(text));
        }
    }

    /// The live session a sandbox tag belongs to: pi's (`<key>-<random>`, set at launch) or one of its calls'
    /// (`<key>-<random>-<n>`).
    fn session_by_tag(&self, tag: &str) -> Option<SessionHandle> {
        let key = tag.split_once('-')?.0.parse().ok()?;
        self.session(key).filter(|s| {
            s.tag
                .as_deref()
                .is_some_and(|own| tag == own || tag.strip_prefix(own).is_some_and(|rest| rest.starts_with('-')))
        })
    }

    async fn shutdown(&self) {
        self.keep_shutdown_exits();
        let handles: Vec<_> = lock(&self.sessions).values().cloned().collect();
        let mut stops = tokio::task::JoinSet::new();
        for handle in handles {
            stops.spawn(async move { handle.stop(StopReason::DaemonShutdown).await });
        }
        while stops.join_next().await.is_some() {}
    }

    fn launch(
        self: &Arc<Self>,
        launch: SessionLaunch,
        fresh: launch::basis::Fresh,
        session: SessionArg,
        key: SessionKey,
        name: Option<String>,
        reading: launch::fnox_daemon::Reading,
    ) -> Result<SessionHandle, LaunchError> {
        let SessionLaunch {
            place: _,
            config,
            workspace,
            prepared,
            launch_config,
            package,
            trust,
        } = launch;
        let package = self.package_for(key, package);
        let (runtime, mut env, origins, mut policy, proxy, fnox_files, mut commands, mut warnings, agent_dirs, sockets) =
            match prepared {
                launch::Prepared::Host {
                    env,
                    origins,
                    proxy,
                    fnox_files,
                } => {
                    // pi's agent directories as the sandbox would name them: the host's (the daemon's environment) and
                    // this launch's (its environment).
                    let named = |env: &crate::launch::Env| {
                        launch::sandbox::agent_dir(
                            env.get("PI_CODING_AGENT_DIR")
                                .filter(|v| !v.is_empty())
                                .map(String::as_str),
                            &config.paths.home,
                            &workspace.path,
                        )
                    };
                    let agent_dirs = [named(&self.base_env), named(&env)];
                    (
                        SessionRuntime::Host,
                        env,
                        origins,
                        None,
                        proxy.map(|proxy| *proxy),
                        fnox_files,
                        None,
                        Vec::new(),
                        agent_dirs,
                        None,
                    )
                }
                launch::Prepared::Sandbox(sandboxed) => {
                    let launch::Sandboxed {
                        mut env,
                        origins,
                        resolution,
                        proxy,
                        fnox_files,
                        commands,
                        warnings,
                        sockets,
                    } = *sandboxed;
                    // The preset's socket folder of this session's own. Without it, `claude` uses the shared folder as
                    // before (its probes meet the block question).
                    let sockets = sockets.filter(|folder| match launch::claude_sockets::create(folder) {
                        Ok(()) => true,
                        Err(e) => {
                            crate::log!(
                                "sandbox in {}: can't create {}: {e}",
                                workspace.path.display(),
                                folder.display()
                            );
                            env.remove(launch::claude_sockets::VAR);
                            false
                        }
                    });
                    for link in &resolution.links {
                        crate::log!("sandbox in {}: {link}", workspace.path.display());
                    }
                    for warning in &warnings {
                        crate::log!("sandbox in {}: {warning}", workspace.path.display());
                    }
                    (
                        SessionRuntime::Sandbox,
                        env,
                        origins,
                        Some(resolution.policy),
                        proxy,
                        fnox_files,
                        Some(commands),
                        warnings,
                        resolution.agent_dirs,
                        sockets,
                    )
                }
            };
        warnings.extend(trust.decisions().filter_map(|decided| match &decided.state {
            // The repository's says it for both.
            crate::trust::TrustState::NotCovered { .. }
                if decided.inputs.about.subject() == crate::config::TrustSubject::Fnox =>
            {
                None
            }
            crate::trust::TrustState::NotCovered { why, .. } => Some(match why {
                crate::trust::NotCovered::UnknownClone => launch::LaunchWarning::UnknownClone {
                    path: workspace.checkout.clone(),
                },
                crate::trust::NotCovered::UnclearSettings { reason } => launch::LaunchWarning::UnclearSettings {
                    folder: decided.inputs.source.clone(),
                    reason: reason.clone(),
                },
            }),
            crate::trust::TrustState::NothingToTrust
            | crate::trust::TrustState::Trusted { .. }
            | crate::trust::TrustState::Declined { .. }
            | crate::trust::TrustState::Needed { .. } => None,
        }));
        // Which account each limits-reporting provider uses here: from where its credential comes from, never the value.
        let limits_scopes = session::scope::scopes(&session::scope::Inputs {
            home: &config.paths.home,
            workspace: &workspace.path,
            env: &env,
            origins: &origins,
            rules: proxy.as_ref().map_or(&[][..], |p| &p.rules),
            secrets: proxy.as_ref().map_or(&[][..], |p| &p.secrets),
        });
        // The launch's tag: the kernel's record of a refusal by this session's sandbox (pi's, and any command the daemon
        // runs for it) carries it, so the log watcher routes it here.
        let tag = format!("{key}-{}", crate::agent::random_hex(8));
        if let Some(policy) = &mut policy {
            policy.tag = tag.clone();
        }
        if let Some(commands) = &mut commands {
            commands.set_tag(&tag);
        }
        // How this pi reaches the daemon (`agent.sock`); set after the workspace's environment, so a repository can't
        // change it. Behind fnox, pi is fnox's child: the helper that becomes pi reports its process with a one-time
        // launch token (and fnox's proxy, for a filtered network's gate).
        let tokens = self
            .agent_tokens
            .issue_session(key, proxy.is_some())
            .map_err(|source| LaunchError::Spawn {
                program: "session token".into(),
                source,
            })?;
        env.insert(crate::agent::TOKEN_ENV.into(), tokens.session);
        env.insert(
            crate::agent::SOCKET_ENV.into(),
            config.agent_socket().to_string_lossy().into_owned(),
        );
        // What this session's protected files are, the one definition the daemon checks a write against; `piton config
        // protected` inside the session answers from it (`facts`).
        let mut excluded = launch::sandbox::never_configuration(&launch_config, &config.paths.home, &self.base_env);
        excluded.push(config.state_dir());
        let protected = crate::agent::Protected::new(&crate::agent::ProtectedFacts {
            source: &launch_config.source,
            checkout: &launch_config.checkout,
            levels: &launch_config.levels,
            agent_dirs: &agent_dirs,
            fnox_files: &fnox_files,
            global: &config.paths.global,
            home: &config.paths.home,
            excluded: &excluded,
        });
        lock(&self.kept).insert(key, trust.filter());
        // The session's view, which `piton` inside it asks for (`facts`). The grants it keeps are the launch's: a commit
        // or trust decision made during the session doesn't widen them.
        let facts = crate::agent::facts::Facts {
            reviewers: Default::default(),
            // Read live from the record or the chat when asked (`agent/socket.rs`).
            gates: Default::default(),
            runtime,
            grants: trust.filter(),
            protected,
            global: config.paths.global.clone(),
            local_config: None,
            workspace: crate::agent::facts::FactWorkspace::of(&workspace),
            owner: self.fact_owner(key),
        };
        let weak = Arc::downgrade(self);
        let basis = fresh.basis().clone();
        let hooks = Hooks {
            ending: {
                let daemon = Arc::downgrade(self);
                Box::new(move |key| {
                    let daemon = daemon.clone();
                    Box::pin(async move {
                        if let Some(daemon) = daemon.upgrade() {
                            daemon.end_project_apps(key).await;
                        }
                    })
                })
            },
            ended: Box::new(move |key, reason| {
                // The process that was to become pi ends when what its start was decided from changed: that's why the launch
                // failed. Looked at first, and only then: from here until its end is recorded, the session is neither live nor
                // stopped.
                let refusal = match reason {
                    session::PiEnd::Exited => basis.may_start().err(),
                    session::PiEnd::Stopped(_) => None,
                };
                if let Some(folder) = &sockets {
                    launch::claude_sockets::remove(folder);
                }
                if let Some(daemon) = weak.upgrade() {
                    daemon.agent_tokens.forget(key);
                    lock(&daemon.limits).ended(key);
                    daemon.context_ended(key);
                    lock(&daemon.kept).remove(&key);
                    lock(&daemon.sessions).remove(&key);
                    daemon.messages_pi_ended(key);
                    if let Some(refusal) = refusal {
                        daemon.launch_refused(key, refusal);
                    }
                    daemon.pi_ended(key, reason);
                    daemon.subagents_pi_ended(key);
                    daemon.merge_queue_pi_ended(key, reason);
                    let _ = daemon.list_changed.send(());
                }
            }),
            identity: {
                let daemon = Arc::downgrade(self);
                Box::new(move |key, identity| {
                    if let Some(daemon) = daemon.upgrade() {
                        daemon.chat_identity(key, &identity);
                        daemon.pi_identity(key, identity);
                    }
                })
            },
            status_changed: self.status_changed.clone(),
            list_changed: self.list_changed.clone(),
            network_entry_saved: {
                let daemon = Arc::downgrade(self);
                Box::new(move |target, file| {
                    let Some(daemon) = daemon.upgrade() else { return };
                    for session in lock(&daemon.sessions).values() {
                        let _ = session.tx.send(session::SessionCmd::NetworkEntrySaved {
                            target: target.clone(),
                            file: file.clone(),
                        });
                    }
                })
            },
            limits: {
                let daemon = Arc::downgrade(self);
                Box::new(move |key, report| {
                    if let Some(daemon) = daemon.upgrade() {
                        daemon.limits_reported(key, report);
                    }
                })
            },
            used: {
                let daemon = Arc::downgrade(self);
                Box::new(move |key, response| {
                    if let Some(daemon) = daemon.upgrade() {
                        daemon.response_used(key, &response);
                    }
                })
            },
            context_wanted: {
                let daemon = Arc::downgrade(self);
                Box::new(move |key, wanted| {
                    if let Some(daemon) = daemon.upgrade() {
                        daemon.context_wanted(key, wanted);
                    }
                })
            },
            settled: {
                let daemon = Arc::downgrade(self);
                Box::new(move |key, settled| {
                    if let Some(daemon) = daemon.upgrade() {
                        daemon.chat_session_settled(key, settled);
                    }
                })
            },
            status: {
                let daemon = Arc::downgrade(self);
                Box::new(move |key, status| {
                    if let Some(daemon) = daemon.upgrade() {
                        // Off the session's task: it reads the state database and the records.
                        tokio::spawn(async move {
                            daemon.messages_status(key, status);
                            daemon.stage_status(key, status);
                            daemon.merge_queue_status(key, status);
                        });
                    }
                })
            },
            attention: {
                let daemon = Arc::downgrade(self);
                Box::new(move |key, attention| {
                    if let Some(daemon) = daemon.upgrade() {
                        // Off the session's task: it reads the state database and the records.
                        tokio::spawn(async move { daemon.attention(key, attention) });
                    }
                })
            },
            messages_dropped: {
                let daemon = Arc::downgrade(self);
                Box::new(move |key, ids| {
                    if let Some(daemon) = daemon.upgrade() {
                        daemon.messages_dropped(key, ids);
                    }
                })
            },
            messages: {
                let daemon = Arc::downgrade(self);
                Box::new(move |key, hook| daemon.upgrade().and_then(|daemon| daemon.messages_hook(key, hook)))
            },
        };
        let settles = self.records.get(key).is_some_and(|record| match record.owner {
            session::Owner::Chat { .. } => true,
            session::Owner::Standalone => false,
        });
        let numbering = self.chat_numbering(key);
        let relation = match &workspace.relation {
            Relation::Source => String::new(),
            Relation::Worker { source, .. } => format!(", worker of {}", source.display()),
        };
        // A filtered network gets a gate: pi's trusted hosts, and fnox's proxy as the route once it reports it.
        let network = match policy.as_ref().map(|p| &p.network) {
            Some(launch::sandbox::Network::Filtered { .. }) => {
                let builtin = config
                    .pi
                    .command
                    .first()
                    .map(|pi| crate::pi::catalog::builtin_for(pi, &env))
                    .unwrap_or_else(|| Ok(crate::pi::catalog::Builtin::default()))
                    .unwrap_or_else(|e| {
                        crate::log!("session {key}: pi's built-in hosts aren't trusted (asked about instead): {e}");
                        crate::pi::catalog::Builtin::default()
                    });
                let files = crate::pi::catalog::Files {
                    agent_dir: agent_dirs[1].clone(),
                    mcp: launch_config.mcp_hosts.clone(),
                    local: self.local_mcp(key, &launch_config.source),
                };
                let ssh = crate::launch::sandbox::network::ssh::ensure(&config.state_dir());
                if ssh.is_none() {
                    crate::log!("session {key}: can't make the ssh wrapper: SSH won't go through the gate");
                }
                // Behind fnox, the helper reports fnox's proxy with its launch token; the gate waits for it.
                let route = match &proxy {
                    Some(_) => None,
                    None => Some(crate::launch::sandbox::network::Route::Direct),
                };
                Some(session::NetworkSpec {
                    ssh,
                    catalog: crate::pi::catalog::Catalog::new(builtin, files),
                    route,
                })
            }
            Some(launch::sandbox::Network::Open { .. } | launch::sandbox::Network::Direct { .. }) | None => None,
        };
        let spec = LaunchSpec {
            key,
            workspace,
            runtime,
            session,
            env,
            launch_token: tokens.launch,
            policy,
            facts,
            proxy,
            reading,
            commands,
            source: launch_config.source.clone(),
            checkout: launch_config.checkout.clone(),
            grants: launch_config.sandbox.commands.clone(),
            levels: launch_config.levels.clone(),
            warnings,
            network,
            project_trusted: trust.pi_trusts(),
            package,
            name,
            settles,
            numbering,
            processes: self.processes.clone(),
            context_runtime: match runtime {
                SessionRuntime::Host => session::context::RuntimeDetails::Host,
                SessionRuntime::Sandbox => session::context::RuntimeDetails::Sandbox {
                    profile: launch_config
                        .sandbox
                        .profile
                        .as_ref()
                        .map_or(crate::config::Profile::default(), |p| p.value)
                        .name()
                        .to_string(),
                    presets: launch_config
                        .sandbox
                        .presets
                        .iter()
                        .map(|p| p.value.name().to_string())
                        .collect(),
                },
            },
        };
        let resume = match &spec.session {
            SessionArg::New(_) => "new".to_string(),
            SessionArg::Resume(file, _) => format!("resume {}", file.display()),
        };
        let workspace_text = format!("{}{relation}", spec.workspace.path.display());
        let launch_token = spec.launch_token.clone();
        let handle = match session::spawn(config, spec, hooks, fresh) {
            Ok(handle) => handle,
            Err(e) => {
                self.agent_tokens.forget(key);
                crate::log!("launch failed in {workspace_text} ({runtime:?}, {resume}): {e}");
                return Err(e);
            }
        };
        // pi's process is the one started, unless the helper reports it (behind fnox, pi is fnox's child): then the
        // report is taken only from the process started, or what descends from it.
        if let Some(pid) = handle.snapshot().pid {
            match &launch_token {
                Some(token) => self.agent_tokens.launch_started(token, pid as i32),
                None => self.agent_tokens.pi_started(key, pid as i32),
            }
        }
        crate::log!(
            "session {key}: launched pid {} in {workspace_text} ({runtime:?}, {resume})",
            handle.snapshot().pid.map_or_else(|| "?".into(), |p| p.to_string())
        );
        lock(&self.limits).launched(key, limits_scopes);
        lock(&self.sessions).insert(key, handle.clone());
        self.compare_ready(key, crate::project::shipped::Compared::Launched);
        self.tell_survivors(key);
        let _ = self.list_changed.send(());
        // Keep-awake follows live sessions, not only working ones.
        self.status_changed.notify_one();
        Ok(handle)
    }

    /// A new session key: never one in use, and never a saved session's.
    pub(crate) fn next_key(&self) -> SessionKey {
        self.next_key.fetch_add(1, Ordering::Relaxed)
    }

    /// Launches the pi of session `key` in `place`, its pi session named `name` (the session's title). A repository
    /// whose trust the user hasn't decided refuses with [`LaunchError::TrustNeeded`], so the client asks. Behind fnox,
    /// its secrets are read as `reading` says, and pi starts only once they are ([`SessionHandle::pi_started`]).
    async fn launch_in(
        self: &Arc<Self>,
        place: &CheckoutPlace,
        runtime: SessionRuntime,
        run: &session::Run,
        key: SessionKey,
        name: Option<String>,
        reading: launch::fnox_daemon::Reading,
    ) -> Result<SessionHandle, LaunchError> {
        let launch = self.prepare_session(place, runtime).await?;
        // Every launch names the model, so pi never picks one: on a resume, pi restores its file's model only when that
        // provider counts as logged in at that moment, and otherwise silently takes another (docs/pi-findings.md,
        // "Resuming a session's model"). A first run launches with its choice; a resume of a chat's session with the
        // chat's models, which may have changed while it was stopped (the user's choice, or the default it follows).
        // What they leave unset is the session's own model as its pi last reported it, else (a session from before the
        // record kept it) its file's last explicit choice; a followed default leaves nothing unset it can ask pi for.
        let kept = match (self.records.get(key).and_then(|record| record.model), run) {
            (Some(model), _) => model.main(),
            (None, session::Run::Resume { file }) => crate::pi::sessions::selection(file),
            (None, session::Run::First { .. }) => crate::pi::models::MainModel::default(),
        };
        let named = async |choice: &crate::pi::models::ModelChoice| -> Result<_, LaunchError> {
            Ok(crate::pi::models::MainModel {
                model: match choice.model.as_deref() {
                    Some(selection) => Some(
                        selection
                            .resolve(async |pattern| launch.main_model(&self.agent_tokens, pattern).await)
                            .await?,
                    ),
                    None => None,
                },
                thinking: choice.thinking,
            })
        };
        let main = match run {
            session::Run::First { choice, .. } => named(choice).await?,
            session::Run::Resume { .. } => match self.resumed_models(key) {
                chats::NextModels::Default(default) => {
                    let main = named(&default).await?;
                    self.take_reviewers(key, default.reviewers);
                    match self.records.get(key) {
                        Some(record) => self.complete_or_kept(&record, main).await,
                        None => main,
                    }
                }
                chats::NextModels::Own(own) => {
                    let main = named(&own).await?;
                    self.take_reviewers(key, own.reviewers);
                    main
                }
                chats::NextModels::Kept => crate::pi::models::MainModel::default(),
            },
        }
        .or(kept);
        let session = match run.file() {
            Some(file) => SessionArg::Resume(file.clone(), main),
            None => SessionArg::New(main),
        };
        let folder = folder_of_run(place, &launch.trust, &launch.config.paths.home, run)?;
        let proxy = match &launch.prepared {
            launch::Prepared::Host { proxy, .. } => proxy.as_deref(),
            launch::Prepared::Sandbox(sandboxed) => sandboxed.proxy.as_ref(),
        };
        // Preparing it and finding its models took a while.
        let fresh = launch::basis::Basis::of(place, &launch.trust, folder, proxy.cloned())
            .look()
            .await
            .inspect_err(|e| crate::log!("launch refused: {e}"))?;
        self.launch(launch, fresh, session, key, name, reading)
    }

    /// A resumed chat session's reviewers, with the rest of its chat's models. One that can't be saved stays as it was.
    fn take_reviewers(&self, key: SessionKey, reviewers: crate::pi::models::Reviewers) {
        if let Err(e) = self.keep_reviewers(key, reviewers) {
            crate::log!("session {key}: can't keep its chat's reviewers: {e}");
        }
    }

    /// Everything a launch in `place` is decided by, its trust, settings, and sandbox, comes from that one look at it.
    async fn prepare_session(
        &self,
        place: &CheckoutPlace,
        runtime: SessionRuntime,
    ) -> Result<SessionLaunch, LaunchError> {
        match runtime {
            SessionRuntime::Sandbox => {
                launch::check_workspace_links(place.checkout()).inspect_err(|e| crate::log!("launch refused: {e}"))?;
            }
            SessionRuntime::Host => {}
        }
        let workspace = place.workspace();
        let config = self.config();
        let state = self
            .place_trust(place)
            .inspect_err(|e| crate::log!("launch refused: {e}"))?;
        if let Some(needed) = self.trust_question_of(&state)? {
            crate::log!("launch refused: {needed}");
            return Err(LaunchError::TrustNeeded(Box::new(needed)));
        }
        let launch_config = launch::resolve_config(&config, &workspace, &state.filter())
            .inspect_err(|e| crate::log!("launch refused: {e}"))?;
        let package = launch::package_load(&config, &workspace).inspect_err(|e| crate::log!("launch refused: {e}"))?;
        let prepared = launch::prepare(
            &config,
            &self.integrations,
            &launch_config,
            &self.base_env,
            &workspace.path,
            runtime,
            &launch::basis::Basis::before_fnox(place, &state, &config.paths.home)?,
        )
        .await
        .inspect_err(|e| crate::log!("launch refused: {e}"))?;
        Ok(SessionLaunch {
            place: place.clone(),
            config,
            workspace,
            prepared,
            launch_config,
            package,
            trust: state,
        })
    }

    /// A workspace's trust, from its configuration and what's recorded: what a launch there follows. It runs fnox in the
    /// workspace, to ask about a repository's fnox files.
    fn trust_state(&self, workspace: &Workspace) -> Result<crate::trust::WorkspaceTrust, LaunchError> {
        self.with_fnox(workspace, self.files_trust(workspace)?)
    }

    fn with_fnox(
        &self,
        workspace: &Workspace,
        files: crate::trust::WorkspaceTrust,
    ) -> Result<crate::trust::WorkspaceTrust, LaunchError> {
        let paths = &self.config().paths;
        launch::with_fnox_question(
            files,
            &self.integrations,
            &self.base_env,
            workspace,
            paths,
            &*self.state,
        )
    }

    /// The trust in the workspace's settings files alone: enough to read them. No program of the project and no fnox runs for
    /// it, only Git for whose a local file is. One seen in the repository for the first time is recorded, so it stays the
    /// repository's.
    fn files_trust(&self, workspace: &Workspace) -> Result<crate::trust::WorkspaceTrust, LaunchError> {
        let trust =
            crate::trust::WorkspaceTrust::read(workspace, &self.config().paths, &*self.state).map_err(|e| match e {
                crate::trust::ReadError::Config(e) => LaunchError::from(e),
                crate::trust::ReadError::State(e) => LaunchError::State(e),
            })?;
        self.keep_sighted(&trust.sighted).map_err(LaunchError::State)?;
        Ok(trust.asked_of(crate::trust::Answers(self.state.clone())))
    }

    /// `place`'s trust, for the very repositories it was looked at with.
    pub(crate) fn place_trust(&self, place: &CheckoutPlace) -> Result<crate::trust::WorkspaceTrust, LaunchError> {
        self.trust_in(place, &place.workspace())
    }

    /// The trust in `place`'s settings files alone ([`Daemon::files_trust`]), for the very repositories it was looked at
    /// with: what comes before the user agreed to anything.
    pub(crate) fn place_files_trust(&self, place: &CheckoutPlace) -> Result<crate::trust::WorkspaceTrust, LaunchError> {
        Self::held_to(place, self.files_trust(&place.workspace())?)
    }

    /// [`Daemon::place_trust`], from `files`, which [`Daemon::place_files_trust`] read for `place`.
    pub(crate) fn launch_trust(
        &self,
        place: &CheckoutPlace,
        files: crate::trust::WorkspaceTrust,
    ) -> Result<crate::trust::WorkspaceTrust, LaunchError> {
        Self::held_to(place, self.with_fnox(&place.workspace(), files)?)
    }

    /// [`Daemon::place_trust`], as seen from the folder `workspace` in `place`.
    fn trust_in(
        &self,
        place: &CheckoutPlace,
        workspace: &Workspace,
    ) -> Result<crate::trust::WorkspaceTrust, LaunchError> {
        Self::held_to(place, self.trust_state(workspace)?)
    }

    /// `trust`, unless it was read from other repositories than `place`'s.
    fn held_to(
        place: &CheckoutPlace,
        trust: crate::trust::WorkspaceTrust,
    ) -> Result<crate::trust::WorkspaceTrust, LaunchError> {
        let clone = match place.relation() {
            Relation::Source => None,
            Relation::Worker { .. } => Some(place.repository()),
        };
        let read_from = &trust.repository.inputs.read_from;
        match read_from.continues(place.source_repository()?, clone) {
            true => Ok(trust),
            false => Err(PlaceRefusal::Replaced {
                path: place.checkout().into(),
            }
            .into()),
        }
    }

    fn keep_sighted(&self, files: &[std::path::PathBuf]) -> Result<(), crate::state::StateError> {
        for file in files {
            lock(&self.state).saw_local_file(file)?;
            crate::log!("trust: {} comes with its repository", file.display());
        }
        Ok(())
    }

    /// What running session `key` keeps: its launch's, less any local file of its project that Git has, or had since. What it
    /// lost once it doesn't get back before it launches again, whatever the user says about the file meanwhile.
    pub(crate) fn kept_grants(&self, key: SessionKey, source: &Path) -> crate::config::KeptGrants {
        let Some(mut kept) = lock(&self.kept).get(&key).cloned() else {
            return crate::config::KeptGrants::none();
        };
        let looked = Repository::at(source).ok();
        let known = |file: &Path| self.known(file, looked.as_ref());
        let sighted = |file: &Path| known(file) == crate::config::Known::CameWithGit;
        let searches = std::cell::RefCell::new(Vec::new());
        let reach = |file: &Path| {
            if known(file) == crate::config::Known::Claimed {
                return crate::config::Reach::Now;
            }
            match self.searched.search(file) {
                Some(search) => {
                    searches.borrow_mut().push(search);
                    crate::config::Reach::History
                }
                None => crate::config::Reach::Now,
            }
        };
        let looked = crate::trust::look_again(&mut kept, source, &self.config().paths.home, &sighted, &reach);
        for search in searches.take() {
            if !looked.unsure.contains(&search.file) {
                self.searched.done(search);
            }
        }
        let new: Vec<_> = looked.sighted.iter().filter(|file| !sighted(file)).cloned().collect();
        if let Err(e) = self.keep_sighted(&new) {
            crate::log!("trust: can't record what comes with {}: {e}", source.display());
        }
        // What was seen stays taken; what Git couldn't say about is asked again next time.
        match lock(&self.kept).get_mut(&key) {
            Some(own) => {
                for file in looked.sighted {
                    own.narrow(file, crate::config::Owner::Repository(crate::config::GrantFilter::None));
                }
                kept
            }
            None => crate::config::KeptGrants::none(),
        }
    }

    /// What's recorded about a local file of the repository `source`. One whose record or repository can't be read came with
    /// it.
    fn known(&self, file: &Path, source: Option<&Repository>) -> crate::config::Known {
        source
            .and_then(|source| lock(&self.state).local_file(file, source).ok())
            .unwrap_or(crate::config::Known::CameWithGit)
    }

    /// Where `source`'s `config.local.toml` came from, or will have once it's written.
    pub(crate) fn local_config(&self, source: &Path) -> crate::config::LocalOrigin {
        let name = crate::trust::LOCAL_CONFIG;
        let file = source.join(crate::config::PITON_DIR).join(name);
        let known = self.known(&file, Repository::at(source).ok().as_ref());
        crate::trust::local_origin(known, source, name, &self.config().paths.home)
    }

    /// Whether `source`'s `mcp.local.json` is still the user's for session `key`.
    fn local_mcp(self: &Arc<Self>, key: SessionKey, source: &Path) -> crate::pi::catalog::LocalFile {
        let (daemon, source) = (Arc::downgrade(self), source.to_path_buf());
        let file = source.join(crate::config::PITON_DIR).join(crate::config::LOCAL_MCP);
        // What the answer depends on, and each one's time when it was last yes: a burst of connections asks Git once.
        let watched = std::sync::OnceLock::new();
        let yes: Mutex<Option<Vec<Option<std::time::SystemTime>>>> = Mutex::new(None);
        crate::pi::catalog::LocalFile::new(move || {
            let Some(daemon) = daemon.upgrade() else { return false };
            let watched = watched.get_or_init(|| crate::config::git_state(&source, &daemon.config().paths.home));
            let times = || -> Vec<_> {
                std::iter::once(&file)
                    .chain(watched)
                    .map(|path| std::fs::metadata(path).and_then(|m| m.modified()).ok())
                    .collect()
            };
            let now = times();
            if !watched.is_empty() && lock(&yes).as_ref() == Some(&now) {
                return true;
            }
            let own = match daemon.kept_grants(key, &source).local(&file) {
                crate::config::Owner::User | crate::config::Owner::Unverified => true,
                crate::config::Owner::Folder(_) | crate::config::Owner::Repository(_) => false,
            };
            *lock(&yes) = own.then_some(now);
            own
        })
    }

    /// What one of the user's decisions is about, as it stands now.
    fn trust_decision(&self, target: &TrustTarget) -> Result<crate::trust::Decided, TrustError> {
        let refused = |e: PlaceRefusal| TrustError::Workspace(e.to_string());
        let read = |place: Result<CheckoutPlace, PlaceRefusal>| {
            let place = place
                .and_then(CheckoutPlace::of_its_project)
                .map_err(|e| TrustError::Workspace(e.to_string()))?;
            self.place_trust(&place)
                .map_err(|e| TrustError::Workspace(e.to_string()))
        };
        match target {
            TrustTarget::Repository(path) => Ok(read(CheckoutPlace::containing(path))?.repository),
            TrustTarget::Folder(path) => {
                let folder = std::fs::canonicalize(path)
                    .map_err(|e| TrustError::Workspace(format!("{}: {e}", path.display())))?;
                crate::trust::WorkspaceTrust::folder(&folder, &self.config().paths, &*self.state)
                    .map_err(|e| TrustError::Workspace(e.to_string()))?
                    .ok_or_else(|| {
                        TrustError::Workspace(format!(
                            "{}: its settings are in no Git repository below your home folder: nothing to decide",
                            folder.display()
                        ))
                    })
            }
            TrustTarget::Fnox(path) => {
                // Exactly this folder: fnox finds its files from there, and one in a checkout can have its own.
                let place = CheckoutPlace::containing(path)
                    .and_then(CheckoutPlace::of_its_project)
                    .map_err(refused)?;
                let workspace = place.workspace_at(path).map_err(refused)?;
                let trust = self
                    .trust_in(&place, &workspace)
                    .map_err(|e| TrustError::Workspace(e.to_string()))?;
                trust.fnox.ok_or_else(|| {
                    TrustError::Workspace(format!(
                        "{}: fnox isn't used there, or loads no file in a Git repository: nothing to decide",
                        path.display()
                    ))
                })
            }
            TrustTarget::Question {
                workspace,
                about,
                source,
            } => {
                // It may be asked before any session exists, so it goes by the checkout it was asked for.
                let trust = read(CheckoutPlace::at(workspace))?;
                let decided = trust
                    .decisions()
                    .find(|decided| decided.inputs.about.subject() == *about && decided.inputs.source == *source)
                    .cloned();
                decided.ok_or_else(|| {
                    TrustError::Workspace(format!(
                        "{} isn't what {} asks about",
                        source.display(),
                        workspace.display()
                    ))
                })
            }
        }
    }

    /// The row an answer about `decided` is kept in, which there is from now on. None when no answer there counts: a clone
    /// Piton didn't make has no say about its source, and nobody can tell where unclear settings come from.
    fn trust_row(&self, decided: &crate::trust::Decided) -> Result<Option<TrustRow>, PlaceRefusal> {
        use crate::trust::TrustState;
        match &decided.state {
            TrustState::NotCovered { .. } => return Ok(None),
            TrustState::NothingToTrust
            | TrustState::Trusted { .. }
            | TrustState::Declined { .. }
            | TrustState::Needed { .. } => {}
        }
        let inputs = &decided.inputs;
        match &inputs.read_from {
            ReadFrom::Checkout { source, .. } => {
                let found = self.project_of_repository(source)?;
                match &inputs.about {
                    TrustAbout::Repository | TrustAbout::Folder => Ok(Some(TrustRow::Source(found))),
                    TrustAbout::Fnox { contents } => {
                        lock(&self.state)
                            .ask_fnox(found, contents)
                            .map(Some)
                            .map_err(|e| PlaceRefusal::Unreadable {
                                path: inputs.source.clone(),
                                message: e.to_string(),
                            })
                    }
                }
            }
            ReadFrom::Settings(Ok(settings)) => lock(&self.state)
                .ask_folder(&inputs.source, settings)
                .map(Some)
                .map_err(|e| PlaceRefusal::Unreadable {
                    path: inputs.source.clone(),
                    message: e.to_string(),
                }),
            ReadFrom::Settings(Err(_)) | ReadFrom::NoProject => Ok(None),
        }
    }

    /// [`Daemon::trust_row`], for an answer to keep or forget.
    fn answered_row(&self, decided: &crate::trust::Decided) -> Result<TrustRow, TrustError> {
        use crate::trust::{NotCovered, TrustState};
        let row = self
            .trust_row(decided)
            .map_err(|e| TrustError::Workspace(e.to_string()))?;
        let inputs = &decided.inputs;
        row.ok_or_else(|| {
            TrustError::Workspace(match &decided.state {
                TrustState::NotCovered {
                    why: NotCovered::UnknownClone,
                    ..
                } => format!(
                    "{} isn't a worker Piton made, so no answer about its project is taken there: give it in the \
                     project's own checkout",
                    inputs.checkout.display()
                ),
                TrustState::NotCovered {
                    why: NotCovered::UnclearSettings { reason },
                    ..
                } => format!(
                    "nobody can tell which repository the settings of {} come from, so no answer is kept: {reason}",
                    inputs.source.display()
                ),
                TrustState::NothingToTrust
                | TrustState::Trusted { .. }
                | TrustState::Declined { .. }
                | TrustState::Needed { .. } => {
                    format!("nothing is at {}, so no answer is kept", inputs.source.display())
                }
            })
        })
    }

    /// What the user has to answer about next before a launch under `trust`.
    pub(crate) fn trust_question_of(
        &self,
        trust: &crate::trust::WorkspaceTrust,
    ) -> Result<Option<crate::trust::TrustNeeded>, PlaceRefusal> {
        let Some(open) = trust.open() else { return Ok(None) };
        Ok(self.trust_row(open)?.and_then(|row| open.needed(row)))
    }

    fn status_of(&self, decided: crate::trust::Decided) -> Result<TrustStatus, TrustError> {
        let row = self
            .trust_row(&decided)
            .map_err(|e| TrustError::Workspace(e.to_string()))?;
        Ok(TrustStatus {
            repository: row.map(TrustRow::number),
            decided,
        })
    }

    /// The user's decision for `target` as it stands.
    pub fn trust_status(&self, target: &TrustTarget) -> Result<TrustStatus, TrustError> {
        self.status_of(self.trust_decision(target)?)
    }

    /// Records the user's decision for `target`, checked against what they were shown. Every app's list hears it, as it
    /// does of a reset and a claim: what it shows of the settings may be another now.
    pub fn decide_trust(
        &self,
        target: &TrustTarget,
        decision: crate::state::Decision,
        shown: &crate::trust::Shown,
    ) -> Result<TrustStatus, TrustError> {
        let decided = self.trust_decision(target)?;
        match (target, &decided.state) {
            // An app's answer where nobody was asked would trust what comes later. An answered question takes another
            // answer, from a session that kept it: for what it showed, as every answer is.
            (TrustTarget::Question { .. }, crate::trust::TrustState::NothingToTrust) => return self.status_of(decided),
            (
                TrustTarget::Question { .. }
                | TrustTarget::Repository(_)
                | TrustTarget::Folder(_)
                | TrustTarget::Fnox(_),
                _,
            ) => {}
        }
        let row = self.answered_row(&decided)?;
        let inputs = decided.inputs;
        let state = crate::trust::record(&lock(&self.state), &inputs, row, decision, shown);
        match &state {
            Err(crate::trust::DecideError::Changed { .. }) => {}
            // This error can come after the answer was saved.
            Ok(_) | Err(crate::trust::DecideError::State(_)) => self.trust_answered(row, Some(decision)),
        }
        let state = state.map_err(TrustError::Decide)?;
        let _ = self.list_changed.send(());
        self.status_of(crate::trust::Decided { inputs, state })
    }

    /// The user says the local files of `workspace`'s project are theirs, whatever Git had before; refused while Git has one.
    /// Refused, nothing changes.
    pub fn claim_local_files(&self, workspace: &Path) -> Result<TrustStatus, TrustError> {
        let place = CheckoutPlace::containing(workspace)
            .and_then(CheckoutPlace::of_its_project)
            .map_err(|e| TrustError::Workspace(e.to_string()))?;
        let claim = crate::trust::LocalClaim::read(&place.workspace(), &self.config().paths, &*self.state)
            .map_err(|e| TrustError::Workspace(e.to_string()))?;
        lock(&self.state)
            .claim_local_files(&claim.files, &claim.source)
            .map_err(|e| TrustError::Decide(e.into()))?;
        self.tokens.forget();
        crate::log!("trust: the local files of {} are the user's", place.source().display());
        let _ = self.list_changed.send(());
        self.status_of(claim.trust.repository)
    }

    /// Forgets the decision for `target`, a repository's with what the user always allows its agents on the host. What was
    /// seen in it stays.
    pub fn reset_trust(&self, target: &TrustTarget) -> Result<TrustStatus, TrustError> {
        let failed = |e: crate::state::StateError| TrustError::Decide(e.into());
        let decided = self.trust_decision(target)?;
        let row = self.answered_row(&decided)?;
        let source = &decided.inputs.source;
        let forgotten = lock(&self.state).reset_trust(row).map_err(failed)?;
        if forgotten {
            crate::log!("trust: {} reset", source.display());
        }
        self.trust_answered(row, None);
        let _ = self.list_changed.send(());
        self.trust_status(target)
    }

    /// What goes with the earlier answer once `row` has another one, or none (no `decision`): apps that run on the host by
    /// it, the tokens read under it, and what open boards show of the settings. Neither can fail and keep the others from
    /// happening.
    fn trust_answered(&self, row: TrustRow, decision: Option<crate::state::Decision>) {
        self.end_always_allowed(row, decision);
        self.tokens.forget();
        self.reread_rules();
    }

    /// The live session that has `file` open, other than `except`.
    pub(crate) fn live_with_file(&self, file: &str, except: SessionKey) -> Option<SessionHandle> {
        lock(&self.sessions)
            .values()
            .find(|s| s.key != except && s.snapshot().file.as_deref() == Some(file))
            .cloned()
    }

    fn find(&self, query: &str) -> Option<SessionHandle> {
        let sessions = lock(&self.sessions);
        if let Ok(key) = query.parse::<SessionKey>()
            && let Some(s) = sessions.get(&key)
        {
            return Some(s.clone());
        }
        sessions
            .values()
            .find(|s| {
                let shared = s.snapshot();
                shared.id.as_deref() == Some(query) || shared.file.as_deref() == Some(query)
            })
            .cloned()
    }
}
