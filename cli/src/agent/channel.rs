//! The channel's contract: who may ask the daemon what, over `agent.sock`.
//!
//! Every request names its caller with a token, and the daemon also checks the process on the other end of the
//! connection ([`Peer`]): a token is accepted only from the process it was given to, while that process runs. Each [`Caller`] has its own
//! token, so a bash call never holds pi's, and [`authorize`] says which callers may send each [`Request`], matched
//! exhaustively.
//!
//! | Caller | Token | Accepted from |
//! | --- | --- | --- |
//! | pi's process | the session token, issued at launch | pi's process |
//! | a process pi started | pi's session token | a descendant of pi's process (`facts` only) |
//! | a bash call | a call token, issued when the daemon starts the call | the call's process group |
//! | the launch helper | the one-time launch token | the process the daemon started for the launch, or a descendant (spent once) |

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::answer::Asks;
use crate::{
    launch::basis::Basis,
    session::{SessionKey, lock},
};

/// The variable a sandboxed process reads its own token from: pi's session token, or a bash call's.
pub const TOKEN_ENV: &str = "PITON_AGENT_TOKEN";
/// The variable a sandboxed process reads the socket path from.
pub const SOCKET_ENV: &str = "PITON_AGENT_SOCKET";
/// The variable that carries a launch's one-time token to the helper (removed before pi starts).
pub const LAUNCH_TOKEN_ENV: &str = "PITON_LAUNCH_TOKEN";

/// Who sent a request, resolved from its token and checked against the connecting process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    /// pi's own process for a session: its extensions, workflow tools, MCP servers' requests through them.
    Pi { session: SessionKey },
    /// A process pi started (a `piton config` call, an MCP server, the reviewer pi, a host session's bash), with pi's
    /// token: it may read facts, never act as pi.
    PiChild { session: SessionKey },
    /// A bash call the daemon runs for a session.
    Call { session: SessionKey, call: CallId },
    /// The launch helper, before it becomes the program it starts: a session's pi, or a one-off run's.
    Launcher { launch: Launch },
}

/// What a launch helper starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launch {
    /// A session's pi.
    Session(SessionKey),
    /// A one-off run the daemon waits on (a title): no session, so nothing but the launch report reaches it.
    Run(RunId),
}

/// One one-off run: what its launch token names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RunId(pub u64);

impl Caller {
    /// The session the caller acts for; `None` for a one-off run's launcher, which has none.
    pub fn session(self) -> Option<SessionKey> {
        match self {
            Caller::Pi { session }
            | Caller::PiChild { session }
            | Caller::Call { session, .. }
            | Caller::Launcher {
                launch: Launch::Session(session),
            } => Some(session),
            Caller::Launcher { launch: Launch::Run(_) } => None,
        }
    }

    /// How a refusal names it.
    pub fn kind(self) -> CallerKind {
        match self {
            Caller::Pi { .. } => CallerKind::Pi,
            Caller::PiChild { .. } => CallerKind::PiChild,
            Caller::Call { .. } => CallerKind::Call,
            Caller::Launcher { .. } => CallerKind::Launcher,
        }
    }
}

/// A caller's kind, as a refusal reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CallerKind {
    Pi,
    PiChild,
    Call,
    Launcher,
}

/// One run the daemon started for a session: what a call token names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CallId(pub u64);

/// The process on the other end of a connection, read once when it's accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Peer {
    pub pid: i32,
    /// The process's group: a bash call's processes share the group the daemon made for the call.
    pub group: Option<i32>,
    /// The process's audit token (macOS): what lifts bind their tokens to.
    #[cfg(target_os = "macos")]
    pub audit: AuditToken,
}

/// A macOS audit token: identifies one process for its whole life (a pid can be reused, the token can't).
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditToken(pub [u32; 8]);

#[cfg(target_os = "macos")]
impl AuditToken {
    /// The pid it names (`audit_token_to_pid`: the sixth word).
    pub fn pid(self) -> i32 {
        self.0[5] as i32
    }

    /// The pid's version (`audit_token_to_pidversion`: the last word): another process with the same pid has another.
    fn version(self) -> u32 {
        self.0[7]
    }
}

/// Why the connecting process couldn't be identified.
#[derive(Debug, thiserror::Error)]
#[error("can't identify the connecting process: {0}")]
pub struct PeerError(#[from] std::io::Error);

impl Peer {
    /// The process on the other end of `stream`: on macOS from its audit token (so the pid and the token name the same
    /// process), elsewhere from its credentials.
    pub fn of(stream: &tokio::net::UnixStream) -> Result<Self, PeerError> {
        #[cfg(target_os = "macos")]
        {
            use nix::sys::socket::{getsockopt, sockopt::LocalPeerToken};
            let token = getsockopt(stream, LocalPeerToken).map_err(std::io::Error::from)?;
            let audit = AuditToken(token.val);
            let pid = audit.pid();
            Ok(Self {
                pid,
                group: group_of(pid),
                audit,
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let pid = stream
                .peer_cred()?
                .pid()
                .ok_or_else(|| std::io::Error::other("the system didn't report the peer's pid"))?;
            Ok(Self {
                pid,
                group: group_of(pid),
            })
        }
    }
}

impl Peer {
    /// Whether the process that connected still runs, and is what it was then: a connection can outlive it in a child's
    /// hands, and its pid can be another process's by the time a request comes. False when the system doesn't say.
    pub fn current(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            crate::processes::pid_version(self.pid) == Some(self.audit.version())
        }
        #[cfg(not(target_os = "macos"))]
        {
            group_of(self.pid).is_some()
        }
    }
}

/// `pid`'s process group, when it still runs.
fn group_of(pid: i32) -> Option<i32> {
    nix::unistd::getpgid(Some(nix::unistd::Pid::from_raw(pid)))
        .ok()
        .map(nix::unistd::Pid::as_raw)
}

/// Where pi's process is, for a session: what a session token is checked against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PiProcess {
    /// Behind fnox, pi is fnox's child: the helper reports it (`launched`) before it becomes pi.
    Awaited,
    Known {
        pid: i32,
    },
}

/// A session's live credential.
#[derive(Debug, Clone, Copy)]
enum Credential {
    Session {
        session: SessionKey,
    },
    Call {
        session: SessionKey,
        call: CallId,
        group: CallGroup,
    },
    Launch {
        launch: Launch,
        starter: Starter,
    },
}

/// The process the daemon started for a launch, which the helper is or descends from: unknown from when the token is put
/// in its environment until the daemon started it.
#[derive(Debug, Clone, Copy)]
enum Starter {
    Starting,
    Started { pid: i32 },
}

/// A call's process group: unknown from when the token is put in the call's environment until the daemon started it.
#[derive(Debug, Clone, Copy)]
enum CallGroup {
    Starting,
    Started(i32),
}

/// Why a token wasn't accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum Unaccepted {
    /// No live token: a guess, or one whose session or call ended.
    UnknownToken,
    /// The token belongs to another process.
    WrongProcess,
    /// The process the token belongs to isn't known yet: pi's before the daemon recorded its start, a call's or a
    /// launch's before the daemon started it. Only for a moment; the socket asks again before refusing.
    NotYet,
}

/// Every live token, pi's process per session, and where each one-off run's launch report goes.
#[derive(Debug, Default)]
pub struct Tokens {
    tokens: std::sync::Mutex<HashMap<String, Credential>>,
    pi: std::sync::Mutex<HashMap<SessionKey, PiProcess>>,
    runs: std::sync::Mutex<HashMap<RunId, AwaitedRun>>,
    next_call: std::sync::atomic::AtomicU64,
    next_run: std::sync::atomic::AtomicU64,
}

/// A one-off run whose helper hasn't reported yet.
#[derive(Debug)]
struct AwaitedRun {
    report: tokio::sync::oneshot::Sender<Option<String>>,
    basis: std::sync::Arc<Basis>,
}

impl Tokens {
    /// A session token for `session`, and its launch token when the helper reports (behind fnox). pi's process is the
    /// launched process `pid` unless the helper reports it.
    pub fn issue_session(&self, session: SessionKey, launch: bool) -> std::io::Result<SessionTokens> {
        let token = random_bytes_hex(32)?;
        lock(&self.tokens).insert(token.clone(), Credential::Session { session });
        lock(&self.pi).insert(session, PiProcess::Awaited);
        let launch = match launch {
            true => {
                let launch = random_bytes_hex(32)?;
                lock(&self.tokens).insert(
                    launch.clone(),
                    Credential::Launch {
                        launch: Launch::Session(session),
                        starter: Starter::Starting,
                    },
                );
                Some(launch)
            }
            false => None,
        };
        Ok(SessionTokens { session: token, launch })
    }

    /// pi's process for `session`: the process the daemon started, or the one the helper reported.
    pub fn pi_started(&self, session: SessionKey, pid: i32) {
        if let Some(entry) = lock(&self.pi).get_mut(&session) {
            *entry = PiProcess::Known { pid };
        }
    }

    /// The launch `token` was made for started as process `pid`: only it and what descends from it may use the token.
    pub fn launch_started(&self, token: &str, pid: i32) {
        if let Some(Credential::Launch { starter, .. }) = lock(&self.tokens).get_mut(token) {
            *starter = Starter::Started { pid };
        }
    }

    /// A call token for a run the daemon is about to start for `session`: put in the call's environment, then bound to
    /// the call's process group with [`CallToken::started`]. Forgotten when the returned guard drops.
    pub fn issue_call(self: &std::sync::Arc<Self>, session: SessionKey) -> std::io::Result<CallToken> {
        let token = random_bytes_hex(32)?;
        let call = CallId(self.next_call.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        lock(&self.tokens).insert(
            token.clone(),
            Credential::Call {
                session,
                call,
                group: CallGroup::Starting,
            },
        );
        Ok(CallToken {
            token,
            tokens: std::sync::Arc::downgrade(self),
        })
    }

    /// A launch token for a one-off run behind fnox: its helper reports fnox's proxy with it (`launched`), which the
    /// returned guard receives. Its program starts only while `basis` stands. Forgotten when the guard drops.
    pub fn issue_run(self: &std::sync::Arc<Self>, basis: std::sync::Arc<Basis>) -> std::io::Result<RunToken> {
        let token = random_bytes_hex(32)?;
        let run = RunId(self.next_run.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let (report, reported) = tokio::sync::oneshot::channel();
        lock(&self.tokens).insert(
            token.clone(),
            Credential::Launch {
                launch: Launch::Run(run),
                starter: Starter::Starting,
            },
        );
        lock(&self.runs).insert(run, AwaitedRun { report, basis });
        Ok(RunToken {
            token,
            run,
            reported: Some(reported),
            tokens: std::sync::Arc::downgrade(self),
        })
    }

    /// A one-off run's helper reported its start, with fnox's proxy URL when it has one. False when the run ended, or what it
    /// was decided from changed while fnox read its secrets: the helper doesn't start it then.
    pub fn run_launched(&self, run: RunId, upstream: Option<String>) -> bool {
        let awaited = lock(&self.runs).remove(&run);
        awaited.is_some_and(|awaited| awaited.basis.may_start().is_ok() && awaited.report.send(upstream).is_ok())
    }

    fn forget_run(&self, token: &str, run: RunId) {
        lock(&self.tokens).remove(token);
        lock(&self.runs).remove(&run);
    }

    fn call_started(&self, token: &str, group: i32) {
        if let Some(Credential::Call { group: slot, .. }) = lock(&self.tokens).get_mut(token) {
            *slot = CallGroup::Started(group);
        }
    }

    /// The caller `token` names, checked against `peer`. A launch token is spent once it's accepted: another process's
    /// try leaves it to its launch.
    pub fn accept(&self, token: &str, peer: &Peer) -> Result<Caller, Unaccepted> {
        let mut tokens = lock(&self.tokens);
        let credential = *tokens.get(token).ok_or(Unaccepted::UnknownToken)?;
        match credential {
            Credential::Session { session } => match lock(&self.pi).get(&session) {
                Some(PiProcess::Known { pid }) if *pid == peer.pid => Ok(Caller::Pi { session }),
                Some(PiProcess::Known { pid }) if crate::processes::descends_from(peer.pid, *pid) => {
                    Ok(Caller::PiChild { session })
                }
                Some(PiProcess::Known { .. }) | None => Err(Unaccepted::WrongProcess),
                Some(PiProcess::Awaited) => Err(Unaccepted::NotYet),
            },
            Credential::Call { session, call, group } => match group {
                CallGroup::Started(group) if peer.group == Some(group) => Ok(Caller::Call { session, call }),
                CallGroup::Started(_) => Err(Unaccepted::WrongProcess),
                CallGroup::Starting => Err(Unaccepted::NotYet),
            },
            Credential::Launch { launch, starter } => match starter {
                Starter::Started { pid } if pid == peer.pid || crate::processes::descends_from(peer.pid, pid) => {
                    tokens.remove(token);
                    Ok(Caller::Launcher { launch })
                }
                Starter::Started { .. } => Err(Unaccepted::WrongProcess),
                Starter::Starting => Err(Unaccepted::NotYet),
            },
        }
    }

    /// Whether `session`'s tokens are still live: it's launching or running.
    pub fn live(&self, session: SessionKey) -> bool {
        lock(&self.pi).contains_key(&session)
    }

    /// Forgets every token of `session`.
    pub fn forget(&self, session: SessionKey) {
        lock(&self.tokens).retain(|_, c| match c {
            Credential::Session { session: s }
            | Credential::Call { session: s, .. }
            | Credential::Launch {
                launch: Launch::Session(s),
                ..
            } => *s != session,
            Credential::Launch {
                launch: Launch::Run(_), ..
            } => true,
        });
        lock(&self.pi).remove(&session);
    }

    fn forget_token(&self, token: &str) {
        lock(&self.tokens).remove(token);
    }
}

/// A one-off run's launch token: forgotten when dropped (the run ended).
#[derive(Debug)]
pub struct RunToken {
    pub token: String,
    pub run: RunId,
    reported: Option<tokio::sync::oneshot::Receiver<Option<String>>>,
    tokens: std::sync::Weak<Tokens>,
}

impl RunToken {
    /// The run started as process `pid`: only it and what descends from it may use the token.
    pub fn started(&self, pid: i32) {
        if let Some(tokens) = self.tokens.upgrade() {
            tokens.launch_started(&self.token, pid);
        }
    }

    /// The helper's report: fnox's proxy URL, or `None` when it has none. Resolves once; `None` after that, or when the
    /// token was forgotten.
    pub async fn reported(&mut self) -> Option<Option<String>> {
        match self.reported.take() {
            Some(reported) => reported.await.ok(),
            None => None,
        }
    }
}

impl Drop for RunToken {
    fn drop(&mut self) {
        if let Some(tokens) = self.tokens.upgrade() {
            tokens.forget_run(&self.token, self.run);
        }
    }
}

/// A session's tokens at launch.
#[derive(Debug, Clone)]
pub struct SessionTokens {
    pub session: String,
    /// The helper's one-time token, when it reports pi's process.
    pub launch: Option<String>,
}

/// A live call token: forgotten when dropped (the run ended).
#[derive(Debug)]
pub struct CallToken {
    pub token: String,
    tokens: std::sync::Weak<Tokens>,
}

impl CallToken {
    /// The call started in process group `group`: only its processes may use the token.
    pub fn started(&self, group: i32) {
        if let Some(tokens) = self.tokens.upgrade() {
            tokens.call_started(&self.token, group);
        }
    }
}

impl Drop for CallToken {
    fn drop(&mut self) {
        if let Some(tokens) = self.tokens.upgrade() {
            tokens.forget_token(&self.token);
        }
    }
}

pub(super) fn random_bytes_hex(n: usize) -> std::io::Result<String> {
    use std::io::Read;
    let mut bytes = vec![0u8; n];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// One line a client sends: its token and the request.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub token: String,
    pub request: Request,
}

/// What a caller asks the daemon.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// The session's facts (`facts.rs`): asked by anyone in the session, never approval-gated. A struct variant, so an
    /// unknown field is refused as for every other request.
    Facts {
        #[serde(default)]
        local_config: bool,
    },
    /// What the session's sandbox closes (`sandbox_limits.rs`).
    SandboxLimits {},
    /// Start the session's browser for web pages and pass DevTools' messages on this connection (`browser.rs`).
    BrowserOpen {},
    /// Write a protected file, after the user approves the diff (`write.rs`).
    Write { path: std::path::PathBuf, content: String },
    /// Delete a protected file or symlink, after the user approves (`write.rs`).
    Delete { path: std::path::PathBuf },
    /// Rename a protected file or symlink to another protected path that doesn't exist, after the user approves.
    Rename {
        from: std::path::PathBuf,
        to: std::path::PathBuf,
    },
    /// Ask the user to approve something the caller then does itself: a permission prompt, a file review
    /// (`approval.rs`).
    Approve(Box<super::approval::ApprovalRequest>),
    /// Write several files, protected ones included, after the user approves their diffs at once (`save.rs`).
    Save(super::save::SaveRequest),
    /// Change configuration keys of one file, after the user approves the diff the daemon plans (`config.rs`).
    ConfigSet(super::config::ConfigSetRequest),
    /// Run a bash call, a `!` command, or a program from pi's process through the daemon (`run.rs`).
    Run {
        origin: super::run::Origin,
        cwd: std::path::PathBuf,
        /// Seconds.
        #[serde(default)]
        timeout: Option<f64>,
        /// Why it should run outside the session's sandbox, shown to the user.
        #[serde(default)]
        reason: Option<String>,
    },
    /// The helper is about to become pi: its process is pi's, and behind fnox with a filtered network, fnox's proxy
    /// URL is the gate's route.
    Launched {
        #[serde(default)]
        upstream: Option<String>,
    },
    /// The session's source's workers.
    WorkerList {},
    /// Delete one of the session's source's workers, as `[sessions.permissions] delete_worker` says.
    WorkerDelete { path: std::path::PathBuf },
    /// A pull request into `branch` shipped: bring the branch up to date in the session's source checkout
    /// (`source_updates.rs`).
    SourceUpdate { branch: String },
    /// Widen pi's sandbox for one action, after the user approves (`lift.rs`): the tokens come back, pi consumes them,
    /// acts, and releases them.
    Lift {
        targets: Vec<crate::launch::sandbox::grant::LiveLift>,
        reason: String,
    },
    /// pi's stream of grants and revocations for blocks in its own process (`session/lifts.rs`), held open while the
    /// session lives. A struct variant, so a stray field is refused (serde ignores them on a unit variant).
    Lifts {},
    /// A call through MCP server `server` that may have changed something succeeded (the pi package's MCP extension):
    /// when it's the project's tracker or forge server, the session's widgets read their facts again
    /// (`daemon/context.rs`).
    Changed { server: String },
    /// The states of the MCP servers the pi package registered, all of them each time (`session/mcp_servers.rs`).
    McpServers {
        servers: Vec<crate::session::mcp_servers::McpServer>,
    },
    /// A form the agent or other code in pi's process asks the user to fill in (`form.rs`).
    Form(super::form::FormRequest),
    /// A workflow entity started in this session (`relations.rs`): the session takes its item up, and `start` says how.
    /// It carries the entity's workflow state, and the revision read when the entity is already started.
    WorkflowEntityStarted {
        start: crate::relations::WorkflowEntityStart,
        directory: std::path::PathBuf,
        owner: crate::relations::WorkflowEntityOwner,
        shape: crate::relations::WorkflowEntityShape,
        #[serde(default)]
        parent: Option<crate::relations::TrackerItemId>,
        workflow: crate::relations::WorkflowState,
        #[serde(default)]
        revision: Option<u64>,
    },
    /// A recorded entity's facts changed: its branch, kind, parent, or directory.
    WorkflowEntityChanged {
        directory: std::path::PathBuf,
        owner: crate::relations::WorkflowEntityOwner,
        shape: crate::relations::WorkflowEntityShape,
        #[serde(default)]
        parent: Option<crate::relations::TrackerItemId>,
        workflow: crate::relations::WorkflowState,
        #[serde(default)]
        revision: Option<u64>,
        /// The entity's current directory, for a change that moves it and replaces its item at once.
        #[serde(default)]
        from: Option<std::path::PathBuf>,
    },
    /// A started entity's workflow state changed, over the revision the tool read.
    WorkflowEntityWorkflow {
        directory: std::path::PathBuf,
        revision: u64,
        workflow: crate::relations::WorkflowState,
    },
    /// An entity's plan was published at `url`.
    PlanPublished { directory: std::path::PathBuf, url: String },
    /// A parent's planned children, in plan order.
    ChildrenPlanned {
        parent: crate::relations::TrackerItemId,
        children: Vec<crate::relations::TrackerItem>,
    },
    /// An entity opened a pull request; a part's carries its title.
    PullRequestRecorded {
        directory: std::path::PathBuf,
        repository: crate::relations::Repository,
        number: u64,
        url: String,
        head: String,
        target: String,
        #[serde(default)]
        part: Option<super::relations::PartRequest>,
    },
    /// A pull request the forge proved isn't the entity's: forget it.
    PullRequestForgotten {
        directory: std::path::PathBuf,
        repository: crate::relations::Repository,
        number: u64,
    },
    /// Where an entity's work stands now, as a workflow tool's step moved it.
    WorkflowEntityStage {
        directory: std::path::PathBuf,
        to: super::relations::StageRequest,
    },
    /// A workflow tool set a pull request's state: opened, merged, closed.
    PullRequestState {
        repository: crate::relations::Repository,
        number: u64,
        state: crate::session::context::PullState,
    },
    /// What blocks an entity: a workflow tool's change, or only a read.
    WorkflowEntityBlockers {
        of: super::relations::ByRequest,
        #[serde(default)]
        change: Option<super::relations::BlockerRequest>,
    },
    /// An entity and its relations, by its directory or its item.
    Relations { by: super::relations::ByRequest },
    /// The session's source's started workflow entities. A struct variant, so a stray field is refused.
    WorkflowEntities {},
    /// The pi package's queue extension: a message pi would have queued, or the one to hand pi at a boundary
    /// (`queue.rs`).
    Queue { op: super::queue::QueueOp },
    /// A chat session's extension: its chat's state, history, and memory (`chats.rs`).
    Chat { op: super::chats::ChatOp },
    /// An agent (a project's or a parent's chat, or a standalone session) starts a session the user asked for
    /// (`session_starts.rs`), as `[sessions.permissions] start_session` says.
    SessionStart(crate::daemon::StartRequest),
    /// An agent asks for its permission to start sessions before it needs it.
    SessionStartPermission(super::session_starts::PermissionRequest),
    /// An agent retries the failed start of a session it started or manages, in place (`failed_starts.rs`).
    SessionRetry(super::failed_starts::SessionRetry),
    /// The agent sends a message to its parent or a child, or answers a question it got (`messages.rs`).
    MessageSend(super::messages::MessageSend),
    /// The agent reads or searches another agent's conversation (`agent_conversations.rs`).
    AgentConversation {
        op: super::agent_conversations::AgentConversationOp,
    },
    /// The agent reads or changes its project's items (`items.rs`).
    Item { op: super::items::ItemOp },
    /// The run ends needing the user, and why, or doesn't after all (`user_request.rs`).
    #[allow(clippy::enum_variant_names)]
    UserRequest { op: super::user_request::UserRequestOp },
    /// The user should hear something when the run ends, though nothing is needed from them (`user_news.rs`).
    UserNews { news: crate::session::user_news::UserNews },
    /// The workflow asks for its turn to merge into a branch, or leaves the line (`merge_queue.rs`).
    MergeTurn { op: super::merge_queue::MergeTurnOp },
    /// The review tool says what a reviewer does and uses (`subagents.rs`).
    Subagent { op: super::subagents::SubagentOp },
    /// The agent stops a process one of its commands left running (`processes.rs`).
    ProcessStop { pid: i32 },
    /// The agent shows the user a preview, for them to open (`previews.rs`).
    PreviewShow(crate::previews::Shown),
    /// The agent needs the user to pick one of a preview's variants (`preview_picks.rs`).
    PreviewPick(super::preview_picks::PreviewPick),
    /// The session's project apps: what the project describes, a start, its output, and what's done to one (`project_apps.rs`).
    ProjectApp { op: super::project_apps::ProjectAppOp },
}

impl Request {
    pub fn kind(&self) -> &'static str {
        match self {
            Request::Facts { .. } => "facts",
            Request::SandboxLimits {} => "sandbox_limits",
            Request::BrowserOpen {} => "browser_open",
            Request::Write { .. } => "write",
            Request::Delete { .. } => "delete",
            Request::Rename { .. } => "rename",
            Request::Approve(_) => "approve",
            Request::Save(_) => "save",
            Request::ConfigSet(_) => "config_set",
            Request::Run { .. } => "run",
            Request::Launched { .. } => "launched",
            Request::WorkerList {} => "worker_list",
            Request::WorkerDelete { .. } => "worker_delete",
            Request::SourceUpdate { .. } => "source_update",
            Request::Lift { .. } => "lift",
            Request::Lifts {} => "lifts",
            Request::Changed { .. } => "changed",
            Request::McpServers { .. } => "mcp_servers",
            Request::Form(_) => "form",
            Request::WorkflowEntityStarted { .. } => "workflow_entity_started",
            Request::WorkflowEntityChanged { .. } => "workflow_entity_changed",
            Request::WorkflowEntityWorkflow { .. } => "workflow_entity_workflow",
            Request::PlanPublished { .. } => "plan_published",
            Request::ChildrenPlanned { .. } => "children_planned",
            Request::PullRequestRecorded { .. } => "pull_request_recorded",
            Request::PullRequestForgotten { .. } => "pull_request_forgotten",
            Request::WorkflowEntityStage { .. } => "workflow_entity_stage",
            Request::PullRequestState { .. } => "pull_request_state",
            Request::WorkflowEntityBlockers { .. } => "workflow_entity_blockers",
            Request::Relations { .. } => "relations",
            Request::WorkflowEntities {} => "workflow_entities",
            Request::Queue { .. } => "queue",
            Request::Chat { .. } => "chat",
            Request::SessionStart(_) => "session_start",
            Request::SessionStartPermission(_) => "session_start_permission",
            Request::SessionRetry(_) => "session_retry",
            Request::MessageSend(_) => "message_send",
            Request::AgentConversation { .. } => "agent_conversation",
            Request::Item { .. } => "item",
            Request::UserRequest { .. } => "user_request",
            Request::UserNews { .. } => "user_news",
            Request::MergeTurn { .. } => "merge_turn",
            Request::Subagent { .. } => "subagent",
            Request::ProcessStop { .. } => "process_stop",
            Request::PreviewShow(_) => "preview_show",
            Request::PreviewPick(_) => "preview_pick",
            Request::ProjectApp { .. } => "project_app",
        }
    }

    /// Whether it asks the user, and the answers it offers, read from its answer type.
    pub fn asks(&self) -> Asks {
        match self {
            Request::Facts { .. } | Request::SandboxLimits {} | Request::BrowserOpen {} => Asks::Never,
            // A change to a protected file changes what later sessions may do: once (a write's diff as shown or the user's
            // version), or deny.
            Request::Write { .. } => Asks::Always(super::write::WriteAnswer::OFFERED),
            Request::Delete { .. } | Request::Rename { .. } => Asks::Always(super::write::ChangeAnswer::OFFERED),
            // Not when the user approved the same for this session.
            Request::Approve(_) => Asks::When(super::approval::Answer::OFFERED),
            // Nothing to ask when every file has its content already.
            Request::Save(_) => Asks::When(super::write::ChangeAnswer::OFFERED),
            // A write of the file the daemon planned; nothing to ask when nothing changes.
            Request::ConfigSet(_) => Asks::When(super::write::WriteAnswer::OFFERED),
            // A plain call, a typed command, or a run in the session's own sandbox runs as the policy and saved entries
            // say; a rerun, or a widened or host run from pi's process, asks.
            Request::Run { .. } => Asks::When(super::command_question::Answer::OFFERED),
            Request::Launched { .. } => Asks::Never,
            // Asks as `[sessions.permissions]` says; listing never asks.
            Request::WorkerDelete { .. } => Asks::When(super::workers::WorkerAnswer::OFFERED),
            Request::WorkerList {} => Asks::Never,
            // Only when it changes protected files: this commit's, or not.
            Request::SourceUpdate { .. } => Asks::When(super::answer::Offered {
                narrowest: super::answer::Narrowest::Once,
                session: false,
                always: false,
            }),
            // Not when a session approval already covers every target.
            Request::Lift { .. } => Asks::When(super::lift::LiftAnswer::OFFERED),
            Request::Lifts {} => Asks::Never,
            Request::Changed { .. } | Request::McpServers { .. } => Asks::Never,
            // Its answers are the asker's own: it approves nothing.
            Request::Form(_) | Request::PreviewPick(_) => Asks::Form,
            // The workflow tools report what they did; the tracker and forge stay the truth.
            Request::WorkflowEntityStarted { .. }
            | Request::WorkflowEntityChanged { .. }
            | Request::WorkflowEntityWorkflow { .. }
            | Request::PlanPublished { .. }
            | Request::ChildrenPlanned { .. }
            | Request::PullRequestRecorded { .. }
            | Request::PullRequestForgotten { .. }
            | Request::WorkflowEntityStage { .. }
            | Request::PullRequestState { .. }
            | Request::WorkflowEntityBlockers { .. }
            | Request::Relations { .. }
            | Request::WorkflowEntities {} => Asks::Never,
            Request::Queue { .. } => Asks::Never,
            // The chat's write mode is the extension's to follow; `manual` is refused, never asked.
            Request::Chat { .. } => Asks::Never,
            // As `[sessions.permissions] start_session` says, unless the user allowed this chat already.
            Request::SessionStart(_) | Request::SessionStartPermission(_) => Asks::When(super::answer::Offered {
                narrowest: super::answer::Narrowest::Once,
                session: true,
                always: true,
            }),
            // The start was approved; what a retry would need from the user is refused.
            Request::SessionRetry(_) => Asks::Never,
            // The daemon decides who receives it; the recipient's own gates and permissions decide what it does.
            Request::MessageSend(_) => Asks::Never,
            // An agent may read any conversation of its project.
            Request::AgentConversation { .. } => Asks::Never,
            // An agent may read and change the items of its project, and no other's. Permission rules decide about the tools.
            Request::Item { .. } => Asks::Never,
            // The user hears it; it approves nothing.
            Request::UserRequest { .. } | Request::UserNews { .. } => Asks::Never,
            // It says when to merge; it approves no merge.
            Request::MergeTurn { .. } => Asks::Never,
            // It's only kept.
            Request::Subagent { .. } => Asks::Never,
            // Only what the session's own commands started.
            Request::ProcessStop { .. } => Asks::Never,
            // The user opens it, or doesn't.
            Request::PreviewShow(_) => Asks::Never,
            // A start on the host the user doesn't always allow, or in another session's place.
            Request::ProjectApp { .. } => Asks::When(super::answer::Offered {
                narrowest: super::answer::Narrowest::Once,
                session: false,
                always: true,
            }),
        }
    }
}

/// A request its caller may send, with the session it acts for.
#[derive(Debug)]
pub enum Authorized {
    Facts {
        session: SessionKey,
        local_config: bool,
    },
    SandboxLimits {
        session: SessionKey,
    },
    BrowserOpen {
        session: SessionKey,
    },
    Protected {
        session: SessionKey,
        request: super::write::ProtectedRequest,
    },
    Approve {
        session: SessionKey,
        request: Box<super::approval::ApprovalRequest>,
    },
    Save {
        session: SessionKey,
        request: super::save::SaveRequest,
    },
    ConfigSet {
        session: SessionKey,
        request: super::config::ConfigSetRequest,
    },
    Run {
        session: SessionKey,
        request: super::RunRequest,
    },
    Launched {
        launch: Launch,
        upstream: Option<String>,
    },
    Worker {
        session: SessionKey,
        request: super::workers::WorkerRequest,
    },
    SourceUpdate {
        session: SessionKey,
        branch: String,
    },
    Lift {
        session: SessionKey,
        request: super::lift::LiftRequest,
    },
    Lifts {
        session: SessionKey,
    },
    Changed {
        session: SessionKey,
        server: String,
    },
    McpServers {
        session: SessionKey,
        servers: Vec<crate::session::mcp_servers::McpServer>,
    },
    Form {
        session: SessionKey,
        request: super::form::FormRequest,
    },
    Relation {
        session: SessionKey,
        request: super::relations::RelationRequest,
    },
    Queue {
        session: SessionKey,
        op: super::queue::QueueOp,
    },
    Chat {
        session: SessionKey,
        op: super::chats::ChatOp,
    },
    SessionStart {
        session: SessionKey,
        ask: super::session_starts::StartAsk,
    },
    SessionRetry {
        session: SessionKey,
        request: super::failed_starts::SessionRetry,
    },
    MessageSend {
        session: SessionKey,
        request: super::messages::MessageSend,
    },
    AgentConversation {
        session: SessionKey,
        op: super::agent_conversations::AgentConversationOp,
    },
    Item {
        session: SessionKey,
        op: super::items::ItemOp,
    },
    UserRequest {
        session: SessionKey,
        op: super::user_request::UserRequestOp,
    },
    UserNews {
        session: SessionKey,
        news: crate::session::user_news::UserNews,
    },
    MergeTurn {
        session: SessionKey,
        op: super::merge_queue::MergeTurnOp,
    },
    Subagent {
        session: SessionKey,
        op: super::subagents::SubagentOp,
    },
    ProcessStop {
        session: SessionKey,
        pid: i32,
    },
    PreviewShow {
        session: SessionKey,
        shown: crate::previews::Shown,
    },
    PreviewPick {
        session: SessionKey,
        request: super::preview_picks::PreviewPick,
    },
    ProjectApp {
        session: SessionKey,
        op: super::project_apps::ProjectAppOp,
    },
}

/// Which callers may send each request: everyone in the session but the launch helper reads facts; only pi's process
/// changes protected files, runs bash calls, widens its own sandbox (only its process can consume a token), and asks for
/// worker operations; the launch helper reports pi's start.
pub fn authorize(request: Request, caller: Caller) -> Result<Authorized, Refused> {
    let not_allowed = |request: &Request| Refused::NotAllowed {
        caller: caller.kind(),
        request: request.kind(),
    };
    match (request, caller) {
        (
            Request::Facts { local_config },
            Caller::Pi { session } | Caller::PiChild { session } | Caller::Call { session, .. },
        ) => Ok(Authorized::Facts { session, local_config }),
        (request @ Request::Facts { .. }, Caller::Launcher { .. }) => Err(not_allowed(&request)),
        (Request::SandboxLimits {}, Caller::Pi { session }) => Ok(Authorized::SandboxLimits { session }),
        (Request::BrowserOpen {}, Caller::Pi { session }) => Ok(Authorized::BrowserOpen { session }),
        (Request::Write { path, content }, Caller::Pi { session }) => Ok(Authorized::Protected {
            session,
            request: super::write::ProtectedRequest::Write(super::write::WriteRequest { path, content }),
        }),
        (Request::Delete { path }, Caller::Pi { session }) => Ok(Authorized::Protected {
            session,
            request: super::write::ProtectedRequest::Delete(super::write::DeleteRequest { path }),
        }),
        (Request::Rename { from, to }, Caller::Pi { session }) => Ok(Authorized::Protected {
            session,
            request: super::write::ProtectedRequest::Rename(super::write::RenameRequest { from, to }),
        }),
        (Request::Approve(request), Caller::Pi { session }) => Ok(Authorized::Approve { session, request }),
        (Request::Save(request), Caller::Pi { session }) => Ok(Authorized::Save { session, request }),
        // pi, and a process pi started (`piton mcp`): it names keys, never a file's text, and the user approves the
        // diff. Not a bash call: its sandbox is the session's boundary, as for `write`.
        (Request::ConfigSet(request), Caller::Pi { session } | Caller::PiChild { session }) => {
            Ok(Authorized::ConfigSet { session, request })
        }
        (
            Request::Run {
                origin,
                cwd,
                timeout,
                reason,
            },
            Caller::Pi { session },
        ) => Ok(Authorized::Run {
            session,
            request: super::RunRequest {
                origin,
                cwd,
                timeout,
                reason,
            },
        }),
        (Request::Launched { upstream }, Caller::Launcher { launch }) => Ok(Authorized::Launched { launch, upstream }),
        (Request::WorkerList {}, Caller::Pi { session }) => Ok(Authorized::Worker {
            session,
            request: super::workers::WorkerRequest::List,
        }),
        (Request::WorkerDelete { path }, Caller::Pi { session }) => Ok(Authorized::Worker {
            session,
            request: super::workers::WorkerRequest::Delete { path },
        }),
        (Request::SourceUpdate { branch }, Caller::Pi { session }) => Ok(Authorized::SourceUpdate { session, branch }),
        (Request::Lift { targets, reason }, Caller::Pi { session }) => Ok(Authorized::Lift {
            session,
            request: super::lift::LiftRequest { targets, reason },
        }),
        (Request::Lifts {}, Caller::Pi { session }) => Ok(Authorized::Lifts { session }),
        (Request::Changed { server }, Caller::Pi { session }) => Ok(Authorized::Changed { session, server }),
        (Request::McpServers { servers }, Caller::Pi { session }) => Ok(Authorized::McpServers { session, servers }),
        (Request::Form(request), Caller::Pi { session }) => Ok(Authorized::Form { session, request }),
        (Request::Queue { op }, Caller::Pi { session }) => Ok(Authorized::Queue { session, op }),
        (Request::Chat { op }, Caller::Pi { session }) => Ok(Authorized::Chat { session, op }),
        (Request::SessionStart(request), Caller::Pi { session }) => Ok(Authorized::SessionStart {
            session,
            ask: super::session_starts::StartAsk::Start(request),
        }),
        (Request::SessionStartPermission(request), Caller::Pi { session }) => Ok(Authorized::SessionStart {
            session,
            ask: super::session_starts::StartAsk::Permission { reason: request.reason },
        }),
        (Request::SessionRetry(request), Caller::Pi { session }) => Ok(Authorized::SessionRetry { session, request }),
        (Request::MessageSend(request), Caller::Pi { session }) => Ok(Authorized::MessageSend { session, request }),
        (Request::AgentConversation { op }, Caller::Pi { session }) => {
            Ok(Authorized::AgentConversation { session, op })
        }
        (Request::Item { op }, Caller::Pi { session }) => Ok(Authorized::Item { session, op }),
        (Request::UserRequest { op }, Caller::Pi { session }) => Ok(Authorized::UserRequest { session, op }),
        (Request::UserNews { news }, Caller::Pi { session }) => Ok(Authorized::UserNews { session, news }),
        (Request::MergeTurn { op }, Caller::Pi { session }) => Ok(Authorized::MergeTurn { session, op }),
        (Request::Subagent { op }, Caller::Pi { session }) => Ok(Authorized::Subagent { session, op }),
        (Request::ProcessStop { pid }, Caller::Pi { session }) => Ok(Authorized::ProcessStop { session, pid }),
        (Request::PreviewShow(shown), Caller::Pi { session }) => Ok(Authorized::PreviewShow { session, shown }),
        (Request::PreviewPick(request), Caller::Pi { session }) => Ok(Authorized::PreviewPick { session, request }),
        (Request::ProjectApp { op }, Caller::Pi { session }) => Ok(Authorized::ProjectApp { session, op }),
        (
            Request::WorkflowEntityStarted {
                start,
                directory,
                owner,
                shape,
                parent,
                workflow,
                revision,
            },
            Caller::Pi { session },
        ) => Ok(Authorized::Relation {
            session,
            request: super::relations::RelationRequest::WorkflowEntityStarted {
                entity: super::relations::WorkflowEntityRequest {
                    directory,
                    owner,
                    shape,
                    parent,
                    workflow,
                    revision,
                    from: None,
                },
                start,
            },
        }),
        (
            Request::WorkflowEntityChanged {
                directory,
                owner,
                shape,
                parent,
                workflow,
                revision,
                from,
            },
            Caller::Pi { session },
        ) => Ok(Authorized::Relation {
            session,
            request: super::relations::RelationRequest::WorkflowEntityChanged(
                super::relations::WorkflowEntityRequest {
                    directory,
                    owner,
                    shape,
                    parent,
                    workflow,
                    revision,
                    from,
                },
            ),
        }),
        (
            Request::WorkflowEntityWorkflow {
                directory,
                revision,
                workflow,
            },
            Caller::Pi { session },
        ) => Ok(Authorized::Relation {
            session,
            request: super::relations::RelationRequest::WorkflowEntityWorkflow {
                directory,
                revision,
                workflow,
            },
        }),
        (
            Request::PullRequestForgotten {
                directory,
                repository,
                number,
            },
            Caller::Pi { session },
        ) => Ok(Authorized::Relation {
            session,
            request: super::relations::RelationRequest::PullRequestForgotten {
                directory,
                repository,
                number,
            },
        }),
        (Request::WorkflowEntities {}, Caller::Pi { session }) => Ok(Authorized::Relation {
            session,
            request: super::relations::RelationRequest::WorkflowEntities,
        }),
        (Request::PlanPublished { directory, url }, Caller::Pi { session }) => Ok(Authorized::Relation {
            session,
            request: super::relations::RelationRequest::PlanPublished { directory, url },
        }),
        (Request::ChildrenPlanned { parent, children }, Caller::Pi { session }) => Ok(Authorized::Relation {
            session,
            request: super::relations::RelationRequest::ChildrenPlanned { parent, children },
        }),
        (
            Request::PullRequestRecorded {
                directory,
                repository,
                number,
                url,
                head,
                target,
                part,
            },
            Caller::Pi { session },
        ) => Ok(Authorized::Relation {
            session,
            request: super::relations::RelationRequest::PullRequestRecorded {
                directory,
                repository,
                number,
                url,
                head,
                target,
                part,
            },
        }),
        (Request::WorkflowEntityStage { directory, to }, Caller::Pi { session }) => Ok(Authorized::Relation {
            session,
            request: super::relations::RelationRequest::WorkflowEntityStage { directory, to },
        }),
        (
            Request::PullRequestState {
                repository,
                number,
                state,
            },
            Caller::Pi { session },
        ) => Ok(Authorized::Relation {
            session,
            request: super::relations::RelationRequest::PullRequestState {
                repository,
                number,
                state,
            },
        }),
        (Request::WorkflowEntityBlockers { of, change }, Caller::Pi { session }) => Ok(Authorized::Relation {
            session,
            request: super::relations::RelationRequest::WorkflowEntityBlockers { of, change },
        }),
        (Request::Relations { by }, Caller::Pi { session }) => Ok(Authorized::Relation {
            session,
            request: super::relations::RelationRequest::Relations { by },
        }),
        (
            request @ (Request::Approve(_)
            | Request::Save(_)
            | Request::Write { .. }
            | Request::Delete { .. }
            | Request::Rename { .. }
            | Request::Run { .. }
            | Request::Lift { .. }
            | Request::Lifts {}
            | Request::Changed { .. }
            | Request::McpServers { .. }
            | Request::Form(_)
            | Request::Queue { .. }
            | Request::Chat { .. }
            | Request::SessionStart(_)
            | Request::SessionStartPermission(_)
            | Request::SessionRetry(_)
            | Request::MessageSend(_)
            | Request::AgentConversation { .. }
            | Request::Item { .. }
            | Request::UserRequest { .. }
            | Request::UserNews { .. }
            | Request::MergeTurn { .. }
            | Request::Subagent { .. }
            | Request::ProcessStop { .. }
            | Request::SandboxLimits {}
            | Request::BrowserOpen {}
            | Request::PreviewShow(_)
            | Request::PreviewPick(_)
            | Request::ProjectApp { .. }
            | Request::WorkerList {}
            | Request::WorkerDelete { .. }
            | Request::SourceUpdate { .. }
            | Request::WorkflowEntityStarted { .. }
            | Request::WorkflowEntityChanged { .. }
            | Request::WorkflowEntityWorkflow { .. }
            | Request::PlanPublished { .. }
            | Request::ChildrenPlanned { .. }
            | Request::PullRequestRecorded { .. }
            | Request::PullRequestForgotten { .. }
            | Request::WorkflowEntityStage { .. }
            | Request::PullRequestState { .. }
            | Request::WorkflowEntityBlockers { .. }
            | Request::Relations { .. }
            | Request::WorkflowEntities {}),
            Caller::PiChild { .. } | Caller::Call { .. } | Caller::Launcher { .. },
        ) => Err(not_allowed(&request)),
        (request @ Request::Launched { .. }, Caller::Pi { .. } | Caller::PiChild { .. } | Caller::Call { .. }) => {
            Err(not_allowed(&request))
        }
        (request @ Request::ConfigSet(_), Caller::Call { .. } | Caller::Launcher { .. }) => Err(not_allowed(&request)),
    }
}

/// A request refused before it was handled: the one shape every request kind shares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "why", rename_all = "snake_case")]
pub enum Refused {
    /// The line isn't a request.
    Invalid { message: String },
    /// The connecting process couldn't be identified.
    Unidentified,
    /// The token wasn't accepted.
    Token(Unaccepted),
    /// The caller may not send this request.
    NotAllowed { caller: CallerKind, request: &'static str },
    /// The session the caller belongs to ended.
    Ended,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Invalid { message } => write!(f, "invalid request: {message}"),
            Refused::Unidentified => write!(f, "the connecting process couldn't be identified"),
            Refused::Token(Unaccepted::UnknownToken) => write!(f, "unknown or ended session"),
            Refused::Token(Unaccepted::WrongProcess) => write!(f, "the token belongs to another process"),
            Refused::Token(Unaccepted::NotYet) => write!(f, "the token's process isn't known yet"),
            Refused::NotAllowed { caller, request } => {
                let who = match caller {
                    CallerKind::Pi => "pi's process",
                    CallerKind::Call => "a bash call",
                    CallerKind::Launcher => "the launch helper",
                    CallerKind::PiChild => "a process pi started",
                };
                write!(f, "{who} can't send {request}")
            }
            Refused::Ended => write!(f, "unknown or ended session"),
        }
    }
}

/// The line a refusal is sent as: `{"type": "refused", "why": …, "message": …}`.
pub fn refused_line(refused: &Refused) -> serde_json::Value {
    let mut value = serde_json::to_value(refused).unwrap_or_default();
    if let Some(object) = value.as_object_mut() {
        object.insert("type".into(), "refused".into());
        object.insert("message".into(), refused.to_string().into());
    }
    value
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn peer(pid: i32, group: i32) -> Peer {
        Peer {
            pid,
            group: Some(group),
            #[cfg(target_os = "macos")]
            audit: AuditToken([0, 0, 0, 0, 0, pid as u32, 0, 0]),
        }
    }

    /// A session token is pi's from pi's process, a process pi started's from a descendant of pi (a real one: this
    /// test process plays pi), and nobody's from anywhere else.
    #[test]
    fn a_session_token_is_pi_s_or_its_children_s() {
        let tokens = Tokens::default();
        let issued = tokens.issue_session(4, false).unwrap();
        let me = std::process::id() as i32;
        tokens.pi_started(4, me);
        let mut child = std::process::Command::new("/bin/sleep").arg("5").spawn().unwrap();
        let pid = child.id() as i32;
        assert_eq!(
            tokens.accept(&issued.session, &peer(pid, pid)),
            Ok(Caller::PiChild { session: 4 })
        );
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(
            tokens.accept(&issued.session, &peer(1, 1)),
            Err(Unaccepted::WrongProcess),
            "not pi's"
        );
    }

    /// A session token works only from pi's process, once it's known; a guess never does.
    #[test]
    fn a_session_token_is_pi_s_alone() {
        let tokens = Tokens::default();
        let issued = tokens.issue_session(1, false).unwrap();
        assert_eq!(issued.session.len(), 64);
        assert!(issued.launch.is_none());
        assert_eq!(tokens.accept(&issued.session, &peer(10, 10)), Err(Unaccepted::NotYet));
        tokens.pi_started(1, 10);
        assert_eq!(
            tokens.accept(&issued.session, &peer(10, 10)),
            Ok(Caller::Pi { session: 1 })
        );
        assert_eq!(
            tokens.accept(&issued.session, &peer(11, 10)),
            Err(Unaccepted::WrongProcess),
            "pi's child"
        );
        assert_eq!(tokens.accept("guess", &peer(10, 10)), Err(Unaccepted::UnknownToken));
        tokens.forget(1);
        assert_eq!(
            tokens.accept(&issued.session, &peer(10, 10)),
            Err(Unaccepted::UnknownToken)
        );
    }

    /// A call token works from any process in the call's group once it started, until the run ends.
    #[test]
    fn a_call_token_is_its_group_s_until_the_run_ends() {
        let tokens = Arc::new(Tokens::default());
        let call = tokens.issue_call(2).unwrap();
        assert_eq!(tokens.accept(&call.token, &peer(501, 500)), Err(Unaccepted::NotYet));
        call.started(500);
        let caller = tokens.accept(&call.token, &peer(501, 500)).unwrap();
        assert!(matches!(caller, Caller::Call { session: 2, .. }));
        assert_eq!(
            tokens.accept(&call.token, &peer(600, 600)),
            Err(Unaccepted::WrongProcess)
        );
        let other = tokens.issue_call(2).unwrap();
        other.started(700);
        assert_ne!(other.token, call.token);
        let token = call.token.clone();
        drop(call);
        assert_eq!(tokens.accept(&token, &peer(501, 500)), Err(Unaccepted::UnknownToken));
        assert!(tokens.accept(&other.token, &peer(700, 700)).is_ok());
    }

    /// A launch token is its launch's: the process the daemon started, once it's known. It's spent once, by it alone.
    #[test]
    fn the_launch_token_is_spent_once_by_its_launch() {
        let tokens = Tokens::default();
        let launch = tokens.issue_session(3, true).unwrap().launch.unwrap();
        assert_eq!(tokens.accept(&launch, &peer(42, 42)), Err(Unaccepted::NotYet));
        tokens.launch_started(&launch, 42);
        assert_eq!(
            tokens.accept(&launch, &peer(1, 42)),
            Err(Unaccepted::WrongProcess),
            "another process, whatever its group"
        );
        assert_eq!(
            tokens.accept(&launch, &peer(42, 42)),
            Ok(Caller::Launcher {
                launch: Launch::Session(3)
            }),
            "the refused try didn't spend it"
        );
        assert_eq!(tokens.accept(&launch, &peer(42, 42)), Err(Unaccepted::UnknownToken));
    }

    /// What descends from the started process may use its launch token (behind fnox the helper is its child), also from
    /// an operating-system session of its own. Real processes: this test process plays the started one.
    #[test]
    fn a_launch_token_is_its_descendants_too() {
        let me = std::process::id() as i32;
        let mut child = std::process::Command::new("/usr/bin/perl")
            .args(["-MPOSIX", "-e", "$| = 1; print POSIX::setsid(), \"\\n\"; sleep 5"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(child.stdout.take().unwrap()), &mut line).unwrap();
        let pid = child.id() as i32;
        let tokens = Arc::new(Tokens::default());
        let session = tokens.issue_session(5, true).unwrap().launch.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let run = tokens
            .issue_run(crate::launch::basis::tests::basis(dir.path(), None))
            .unwrap();
        let answers = [(&session, Launch::Session(5)), (&run.token, Launch::Run(run.run))].map(|(token, launch)| {
            // Started as the child: this process, its parent, isn't its descendant.
            tokens.launch_started(token, pid);
            let parent = tokens.accept(token, &peer(me, me));
            tokens.launch_started(token, me);
            let child = [(); 2].map(|()| tokens.accept(token, &peer(pid, pid)));
            (launch, parent, child)
        });
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(line.trim(), pid.to_string(), "it leads a session of its own");
        for (launch, parent, child) in answers {
            assert_eq!(parent, Err(Unaccepted::WrongProcess));
            assert_eq!(child, [Ok(Caller::Launcher { launch }), Err(Unaccepted::UnknownToken)]);
        }
    }

    /// A peer is current while the process that connected runs; not once it ended, though its child still holds the
    /// connection, and not when its pid has another version.
    #[tokio::test]
    async fn a_peer_is_current_while_its_process_runs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s");
        let Ok(listener) = tokio::net::UnixListener::bind(&path) else {
            eprintln!("skipped: this environment refuses test sockets");
            return;
        };
        let connect = "use IO::Socket::UNIX; $s = IO::Socket::UNIX->new(Peer => $ARGV[0]) or exit 3; \
                       if (fork) { <STDIN>; exit } sleep 5";
        let mut child = std::process::Command::new("/usr/bin/perl")
            .args(["-e", connect])
            .arg(&path)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let accepted = tokio::time::timeout(std::time::Duration::from_secs(3), listener.accept()).await;
        let Ok(Ok((stream, _))) = accepted else {
            let _ = child.kill();
            assert_eq!(
                child.wait().unwrap().code(),
                Some(3),
                "only a refused connection skips this test"
            );
            eprintln!("skipped: this environment refuses test sockets");
            return;
        };
        let peer = Peer::of(&stream).unwrap();
        assert_eq!(peer.pid, child.id() as i32);
        assert!(peer.current());
        #[cfg(target_os = "macos")]
        {
            let mut later = peer;
            later.audit.0[7] = later.audit.0[7].wrapping_add(1);
            assert!(!later.current(), "another process with its pid");
        }
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(!peer.current(), "it ended; its child holds the connection");
    }

    /// A one-off run's launch token is spent once too; its report reaches the run's guard, and dropping the guard
    /// forgets the token.
    #[tokio::test]
    async fn a_run_token_reports_to_its_run() {
        let tokens = Arc::new(Tokens::default());
        let disk = crate::project::place::tests::Disk::new();
        let app = disk.repository("app");
        let basis = crate::launch::basis::tests::basis(&app, None);
        let mut issued = tokens.issue_run(basis.clone()).unwrap();
        assert_eq!(tokens.accept(&issued.token, &peer(42, 42)), Err(Unaccepted::NotYet));
        issued.started(42);
        assert_eq!(tokens.accept(&issued.token, &peer(1, 1)), Err(Unaccepted::WrongProcess));
        let caller = tokens.accept(&issued.token, &peer(42, 42)).unwrap();
        let Caller::Launcher {
            launch: Launch::Run(run),
        } = caller
        else {
            panic!("{caller:?}");
        };
        assert_eq!(caller.session(), None);
        assert!(tokens.run_launched(run, Some("http://fnox".into())));
        assert_eq!(issued.reported().await, Some(Some("http://fnox".into())));
        assert!(!tokens.run_launched(run, None), "reported once");

        // Another repository came while fnox read its secrets.
        let late = tokens.issue_run(basis.clone()).unwrap();
        std::fs::rename(&app, disk.root.join("away")).unwrap();
        disk.repository("app");
        assert!(!tokens.run_launched(late.run, None), "its helper doesn't start it");

        let unused = tokens.issue_run(basis).unwrap();
        let token = unused.token.clone();
        drop(unused);
        assert_eq!(tokens.accept(&token, &peer(42, 42)), Err(Unaccepted::UnknownToken));
    }

    /// Each request is authorized for exactly the callers its table row names.
    #[test]
    fn requests_name_their_callers() {
        let pi = Caller::Pi { session: 1 };
        let child = Caller::PiChild { session: 1 };
        let call = Caller::Call {
            session: 1,
            call: CallId(0),
        };
        let launcher = Caller::Launcher {
            launch: Launch::Session(1),
        };
        let lines = [
            r#"{"token":"t","request":{"type":"facts"}}"#,
            r#"{"token":"t","request":{"type":"write","path":"/p","content":""}}"#,
            r#"{"token":"t","request":{"type":"delete","path":"/p"}}"#,
            r#"{"token":"t","request":{"type":"rename","from":"/p","to":"/q"}}"#,
            r#"{"token":"t","request":{"type":"approve","title":"Run this command?","asker":{"kind":"agent"},"subject":{"kind":"command","command":"ls"},"always":{"commands":["ls"]}}}"#,
            r#"{"token":"t","request":{"type":"run","origin":{"kind":"bash_call","call_id":"c","command":"ls"},"cwd":"/w"}}"#,
            r#"{"token":"t","request":{"type":"run","origin":{"kind":"pi","program":{"kind":"exec","argv":["git","branch","-D","x"]},"runtime":{"kind":"widened","grants":{"allow_git_control_files":true}}},"cwd":"/w","reason":"r"}}"#,
            r#"{"token":"t","request":{"type":"launched","upstream":"http://u"}}"#,
            r#"{"token":"t","request":{"type":"lift","targets":[{"kind":"write","path":"/w/.git/config"},{"kind":"listen"}],"reason":"r"}}"#,
            r#"{"token":"t","request":{"type":"lifts"}}"#,
            r#"{"token":"t","request":{"type":"worker_list"}}"#,
            r#"{"token":"t","request":{"type":"worker_delete","path":"/p/r.workers/x"}}"#,
            r#"{"token":"t","request":{"type":"source_update","branch":"main"}}"#,
            r#"{"token":"t","request":{"type":"changed","server":"github"}}"#,
            r#"{"token":"t","request":{"type":"workflow_entity_started","start":"new","directory":"/p/.piton/.local/tasks/1-x","owner":{"kind":"tracked","item":{"id":"github:o/r#1","title":"X"}},"shape":{"kind":"task","branch":{"name":"1-x","start":"main","target":"main"}},"workflow":{"kind":"feature"}}}"#,
            r#"{"token":"t","request":{"type":"workflow_entity_changed","directory":"/p/.piton/.local/tasks/1-x","owner":{"kind":"local","title":"X"},"shape":{"kind":"parent_task","branches":{"base":"main","relation":"none"}},"parent":"github:o/r#9","workflow":{},"revision":3}}"#,
            r#"{"token":"t","request":{"type":"workflow_entity_workflow","directory":"/p/.piton/.local/tasks/1-x","revision":3,"workflow":{"kind":"chore"}}}"#,
            r#"{"token":"t","request":{"type":"plan_published","directory":"/p/.piton/.local/tasks/1-x","url":"https://u"}}"#,
            r#"{"token":"t","request":{"type":"children_planned","parent":"linear:project:p","children":[{"id":"linear:issue:i","reference":"ENG-1","title":"T"}]}}"#,
            r#"{"token":"t","request":{"type":"pull_request_recorded","directory":"/p/.piton/.local/tasks/1-x","repository":"o/r","number":2,"url":"https://u","head":"1-x","target":"main","part":{"title":"First"}}}"#,
            r#"{"token":"t","request":{"type":"pull_request_forgotten","directory":"/p/.piton/.local/tasks/1-x","repository":"o/r","number":2}}"#,
            r#"{"token":"t","request":{"type":"workflow_entity_stage","directory":"/p/.piton/.local/tasks/1-x","to":{"stage":"shipped"}}}"#,
            r#"{"token":"t","request":{"type":"pull_request_state","repository":"o/r","number":2,"state":"merged"}}"#,
            r#"{"token":"t","request":{"type":"relations","by":{"kind":"tracker_item","item":"github:o/r#1"}}}"#,
            r##"{"token":"t","request":{"type":"workflow_entity_blockers","of":{"kind":"directory","directory":"/d"},"change":{"kind":"read","blockers":[{"item":{"id":"github:o/r#2","reference":"#2","title":"T"},"standing":{"kind":"status","lifecycle":"todo"}}]}}}"##,
            r#"{"token":"t","request":{"type":"workflow_entities"}}"#,
            r#"{"token":"t","request":{"type":"mcp_servers","servers":[{"name":"a","file":"/f","state":{"kind":"connected","tools":3}},{"name":"b","state":{"kind":"failed","error":"e","retry":"by_hand"}}]}}"#,
            r#"{"token":"t","request":{"type":"form","owner":"run","form":{"title":"Which?","asker":"agent"}}}"#,
            r#"{"token":"t","request":{"type":"save","title":"Save?","asker":{"kind":"extension"},"files":[{"path":"/p","content":""}]}}"#,
            r#"{"token":"t","request":{"type":"session_retry","session":7}}"#,
            r#"{"token":"t","request":{"type":"preview_show","title":"T","variants":[{"name":"A","content":{"kind":"page","html":"<p>"}}]}}"#,
            r#"{"token":"t","request":{"type":"preview_pick","title":"T","question":"Which?"}}"#,
            r#"{"token":"t","request":{"type":"sandbox_limits"}}"#,
            r#"{"token":"t","request":{"type":"merge_turn","op":{"kind":"leave","directory":"/d"}}}"#,
            r#"{"token":"t","request":{"type":"item","op":{"action":"read","item":"P-7"}}}"#,
        ];
        let allowed = |line: &str, caller| {
            let request = serde_json::from_str::<Envelope>(line).unwrap().request;
            authorize(request, caller).is_ok()
        };
        let table: Vec<[bool; 4]> = lines
            .iter()
            .map(|line| {
                [
                    allowed(line, pi),
                    allowed(line, child),
                    allowed(line, call),
                    allowed(line, launcher),
                ]
            })
            .collect();
        assert_eq!(
            table,
            [
                [true, true, true, false],
                // Only pi's process changes protected files: a bash call's own writes reach them only through pi's
                // tools.
                [true, false, false, false],
                [true, false, false, false],
                [true, false, false, false],
                // Only code in pi's process asks to approve what it's about to do.
                [true, false, false, false],
                // Runs: a bash call's run and a run from pi's process, both pi's own requests; a call, or a process pi
                // started, can't ask for more than its own sandbox.
                [true, false, false, false],
                [true, false, false, false],
                [false, false, false, true],
                // Only pi's process can consume a token: neither a bash call nor a process pi started widens pi's
                // sandbox.
                [true, false, false, false],
                [true, false, false, false],
                // Only pi's process asks for worker operations, and for the source's update after shipping.
                [true, false, false, false],
                [true, false, false, false],
                [true, false, false, false],
                // Only pi's process reports its MCP writes: its MCP calls run there.
                [true, false, false, false],
                // Relations: only pi's process, where the workflow tools run, records and reads them.
                [true, false, false, false],
                [true, false, false, false],
                [true, false, false, false],
                [true, false, false, false],
                [true, false, false, false],
                [true, false, false, false],
                [true, false, false, false],
                [true, false, false, false],
                [true, false, false, false],
                [true, false, false, false],
                [true, false, false, false],
                [true, false, false, false],
                // Only pi's process holds its MCP connections and asks forms.
                [true, false, false, false],
                [true, false, false, false],
                // As for protected files: a save can write them.
                [true, false, false, false],
                // Only pi's process retries a session.
                [true, false, false, false],
                // Only pi's process shows a preview: its tool reads the files. It asks for a pick, too.
                [true, false, false, false],
                [true, false, false, false],
                // Only pi's process has apps run outside the sandbox.
                [true, false, false, false],
                // Only pi's process, where the workflow tools run, takes a turn to merge.
                [true, false, false, false],
                // Only pi's process reads the project's items.
                [true, false, false, false],
            ]
        );
        assert_eq!(
            serde_json::from_str::<Envelope>(lines[27]).unwrap().request.asks(),
            Asks::Form
        );
        assert_eq!(
            serde_json::from_str::<Envelope>(lines[31]).unwrap().request.asks(),
            Asks::Form
        );
        for line in lines[14..27].iter().chain(&lines[29..31]).chain(&lines[32..]) {
            assert_eq!(
                serde_json::from_str::<Envelope>(line).unwrap().request.asks(),
                Asks::Never,
                "{line}"
            );
        }
        let request = serde_json::from_str::<Envelope>(lines[1]).unwrap().request;
        assert_eq!(
            authorize(request, child).unwrap_err().to_string(),
            "a process pi started can't send write"
        );
        let request = serde_json::from_str::<Envelope>(lines[2]).unwrap().request;
        assert_eq!(
            authorize(request, call).unwrap_err(),
            Refused::NotAllowed {
                caller: CallerKind::Call,
                request: "delete"
            }
        );
    }

    /// Each request's question is the request table's (docs/design.md, "The channel to the daemon").
    #[test]
    fn requests_declare_their_questions() {
        use super::super::answer::{Narrowest, Offered};
        let parse = |line: &str| serde_json::from_str::<Envelope>(line).unwrap().request;
        let offered = |session, always| Offered {
            narrowest: Narrowest::Once,
            session,
            always,
        };
        for line in [
            r#"{"token":"t","request":{"type":"write","path":"/p","content":""}}"#,
            r#"{"token":"t","request":{"type":"delete","path":"/p"}}"#,
            r#"{"token":"t","request":{"type":"rename","from":"/p","to":"/q"}}"#,
        ] {
            assert_eq!(parse(line).asks(), Asks::Always(offered(false, false)), "{line}");
        }
        assert_eq!(
            parse(r#"{"token":"t","request":{"type":"run","origin":{"kind":"typed","command":"ls"},"cwd":"/w"}}"#)
                .asks(),
            Asks::When(offered(true, true))
        );
        assert_eq!(
            parse(r#"{"token":"t","request":{"type":"save","title":"t","asker":{"kind":"agent"},"files":[]}}"#).asks(),
            Asks::When(offered(false, false))
        );
        assert_eq!(
            parse(r#"{"token":"t","request":{"type":"launched"}}"#).asks(),
            Asks::Never
        );
        assert_eq!(
            parse(r#"{"token":"t","request":{"type":"worker_delete","path":"/p/r.workers/x"}}"#).asks(),
            Asks::When(offered(true, true))
        );
        assert_eq!(
            parse(r#"{"token":"t","request":{"type":"worker_list"}}"#).asks(),
            Asks::Never
        );
        assert_eq!(parse(r#"{"token":"t","request":{"type":"facts"}}"#).asks(), Asks::Never);
        // Once (one action) or for this session; nothing saved.
        assert_eq!(
            parse(r#"{"token":"t","request":{"type":"lift","targets":[],"reason":"r"}}"#).asks(),
            Asks::When(offered(true, false))
        );
        assert_eq!(parse(r#"{"token":"t","request":{"type":"lifts"}}"#).asks(), Asks::Never);
        // The process question: until the run settles, the session, always.
        assert_eq!(
            crate::agent::block::ProcessAnswer::OFFERED,
            Offered {
                narrowest: Narrowest::UntilSettled,
                session: true,
                always: true,
            }
        );
    }

    #[test]
    fn envelopes_are_strict() {
        for bad in [
            r#"{"type":"write","token":"t","path":"/p","content":""}"#,
            r#"{"token":"t","request":{"type":"answer","id":"x"}}"#,
            r#"{"token":"t","request":{"type":"write","path":"/p","content":"","x":1}}"#,
            r#"{"token":"t","request":{"type":"protected_write","path":"/p","content":""}}"#,
            r#"{"token":"t","request":{"type":"delete","path":"/p","x":1}}"#,
            r#"{"token":"t","request":{"type":"rename","from":"/p"}}"#,
            r#"{"token":"t","request":{"type":"save","title":"t","asker":{"kind":"piton"},"files":[]}}"#,
            r#"{"token":"t","request":{"type":"save","title":"t","asker":{"kind":"agent"},"files":[{"path":"/p"}]}}"#,
            r#"{"token":"t","request":{"type":"launched"},"x":1}"#,
            r#"{"token":"t","request":{"type":"facts","x":1}}"#,
            r#"{"token":"t","request":{"type":"lift","targets":[{"kind":"exec","path":"/x"}],"reason":"r"}}"#,
            r#"{"token":"t","request":{"type":"lifts","x":1}}"#,
            // A form says whose it is.
            r#"{"token":"t","request":{"type":"form","form":{"title":"x","asker":"agent"}}}"#,
            // Relations: an ID that isn't one, a stage or state that doesn't exist, a stray field, a
            // repository without its owner, a local Epic's shape with a Task's field.
            r#"{"token":"t","request":{"type":"relations","by":{"kind":"tracker_item","item":"pr:12"}}}"#,
            r#"{"token":"t","request":{"type":"workflow_entity_stage","directory":"/p","to":{"stage":"testing"}}}"#,
            r#"{"token":"t","request":{"type":"workflow_entity_stage","directory":"/p","to":{"stage":"closed"}}}"#,
            r#"{"token":"t","request":{"type":"pull_request_state","repository":"o/r","number":2,"state":"approved"}}"#,
            r#"{"token":"t","request":{"type":"pull_request_state","repository":"r","number":2,"state":"open"}}"#,
            r#"{"token":"t","request":{"type":"relations","by":{"kind":"tracker_item","item":"github:o/r#1"},"x":1}}"#,
            r#"{"token":"t","request":{"type":"workflow_entity_started","start":"new","directory":"/d","owner":{"kind":"local","title":"X"},"shape":{"kind":"epic","branch":{"name":"a","start":"b","target":"c"}},"workflow":{}}}"#,
            // A start says how the entity started.
            r#"{"token":"t","request":{"type":"workflow_entity_started","directory":"/d","owner":{"kind":"local","title":"X"},"shape":{"kind":"task","branch":{"name":"a","start":"b","target":"b"}},"workflow":{}}}"#,
            // The workflow state is an object, and every started entity carries one.
            r#"{"token":"t","request":{"type":"workflow_entity_started","start":"new","directory":"/d","owner":{"kind":"local","title":"X"},"shape":{"kind":"task","branch":{"name":"a","start":"b","target":"b"}},"workflow":[1]}}"#,
            r#"{"token":"t","request":{"type":"workflow_entity_started","start":"new","directory":"/d","owner":{"kind":"local","title":"X"},"shape":{"kind":"task","branch":{"name":"a","start":"b","target":"b"}}}}"#,
            r#"{"token":"t","request":{"type":"workflow_entity_workflow","directory":"/d","workflow":{}}}"#,
            r#"{"token":"t","request":{"type":"workflow_entities","x":1}}"#,
            r#"{"token":"t","request":{"type":"children_planned","parent":"github:o/r#1","children":[{"id":"x","title":"T"}]}}"#,
        ] {
            assert!(serde_json::from_str::<Envelope>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn refusals_say_why() {
        let line = refused_line(&Refused::NotAllowed {
            caller: CallerKind::Call,
            request: "write",
        });
        assert_eq!(line["type"], "refused");
        assert_eq!(line["why"], "not_allowed");
        assert_eq!(line["caller"], "call");
        assert_eq!(line["message"], "a bash call can't send write");
        let line = refused_line(&Refused::Token(Unaccepted::WrongProcess));
        assert_eq!(line["why"], "token");
        assert_eq!(line["reason"], "wrong_process");
    }

    /// The peer of a real connection is this process.
    #[tokio::test]
    async fn the_peer_is_the_connecting_process() {
        let (a, _b) = tokio::net::UnixStream::pair().unwrap();
        let peer = Peer::of(&a).unwrap();
        assert_eq!(peer.pid, std::process::id() as i32);
        assert_eq!(peer.group, group_of(std::process::id() as i32));
    }
}
