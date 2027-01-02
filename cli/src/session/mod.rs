//! Piton sessions: one task per pi process ([`task`]), the handle the daemon reaches it through, and the models the task
//! drives (questions, commands, the network gate, lifts, the view, the replay state that neither `get_state` nor
//! `get_entries` contains).

mod arrivals;
pub mod attachments;
mod commands;
mod compaction;
pub mod context;
mod draft;
mod entries;
pub mod failed_start;
pub mod file_change;
pub mod file_review;
pub mod flag;
pub mod gates;
pub mod groups;
mod lifecycle;
mod lifts;
pub mod limits;
mod live;
pub mod mcp_servers;
pub mod message_text;
mod network;
mod notice;
mod prompts;
pub mod question;
mod questions;
pub mod queue;
mod record;
mod replay;
pub mod runs;
pub mod scope;
pub mod skill_request;
pub mod started_by;
pub mod status_labels;
pub mod subagent;
mod task;
mod tool_call;
mod tool_view;
pub mod usage;
pub mod user_news;
pub mod user_request;
mod view;

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use serde_json::{Map, Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::{Notify, mpsc, oneshot},
    time::{Instant, sleep_until},
};

pub use self::{
    draft::{Draft, DraftKey, DraftProject, DraftTarget, NewCheckout},
    lifecycle::{
        Event, Lifecycle, Next, PendingWorkerStatus, Placement, Run, Step, StepError, TransitionError, WorkerPlacement,
        first as first_step, following as following_step,
    },
    live::{LiveInfo, LiveState, SessionStatus},
    network::Holds,
    record::{
        CheckoutOf, ListedCheckout, ListedState, Owner, Record, RunningStep, SessionEntry, SessionKind, checkout_of,
        now_ms,
    },
    started_by::{StartedBy, Starter},
    task::spawn,
    view::{
        CHAT_SESSION_IDS, CatchUp, DEFAULT_WINDOW as DEFAULT_VIEW_WINDOW, Image, ImageId, Item, ItemId, Message, View,
        ViewId, chat_base,
    },
};

/// The items of a chat's earlier file, numbered from `first_id`.
pub fn file_items(key: SessionKey, file: &std::path::Path, first_id: ItemId) -> Value {
    View::file_items(key, file, first_id)
}

/// The searched messages of a chat's earlier file, by the ids `file_items` gives their items.
pub fn file_messages(key: SessionKey, file: &std::path::Path, first_id: ItemId) -> Vec<Message> {
    View::file_messages(key, file, first_id)
}

/// An image of a chat's earlier file, by the id `file_items` gave it.
pub fn file_image(key: SessionKey, file: &std::path::Path, first_id: ItemId, image: ImageId) -> Option<Image> {
    View::file_image(key, file, first_id, image)
}
use self::{
    arrivals::Answer,
    prompts::PromptQueue,
    questions::{
        Ask, Ended, PendingChange, PendingDelete, PendingLift, PendingRename, PendingWrite, PiDialog, Questions,
        Unanswered,
    },
    replay::Replay,
    view::{Change, StateInput},
};
use crate::{
    config::DaemonConfig,
    daemon::{AttachControl, EndReason},
    launch::{self, Env, LaunchError, SessionArg, SessionRuntime},
};

pub type ClientId = u64;
pub type SessionKey = u64;

/// A line for one client: a pi record or a control message.
#[derive(Debug, Clone)]
pub enum Frame {
    Record(Arc<str>),
    Control(Arc<AttachControl>),
}

pub type ClientTx = mpsc::UnboundedSender<Frame>;

/// A native client watching the session view: JSON lines (snapshot, changes, replies).
pub type WatchTx = mpsc::UnboundedSender<Arc<str>>;

/// Where a watcher starts from.
#[derive(Debug, Clone, Copy)]
pub enum WatchFrom {
    /// A snapshot of the newest `limit` items.
    Snapshot { limit: usize },
    /// A copy of view `view` up to `seq`: a catch-up, or a snapshot when it can't be caught up (`View::catch_up`).
    Resume { view: ViewId, seq: u64, limit: usize },
}

/// Whose message a send is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SentBy {
    /// The user, from the session's prompt box.
    User,
    /// The user, as comments on what the agent showed (`previews::comments`): what the prompt box holds stays there.
    Comments,
    /// An agent's first prompt for a session or a parent's chat it started.
    Agent,
}

impl From<StartedBy> for SentBy {
    /// Whose first prompt a session has.
    fn from(started_by: StartedBy) -> Self {
        match started_by {
            StartedBy::User => SentBy::User,
            StartedBy::Chat { .. } | StartedBy::Session { .. } => SentBy::Agent,
        }
    }
}

/// How a native client answers a question.
#[derive(Debug, Clone)]
pub enum GivenAnswer {
    /// One of its answers, filled in (`session.answer`).
    Filled(question::answer::Answer),
    /// Just yes (`session.approve`): the daemon knows what that gives.
    PlainYes,
}

/// A command from a native client, turned into pi RPC by the session task.
#[derive(Debug, Clone)]
pub enum ViewCommand {
    /// `message` is the client's id for this message; see [`Sent`].
    Send {
        message: String,
        text: String,
        /// pi's `images` for the message (its draft's, read by the caller): `{type: "image", data, mimeType}`.
        images: Vec<Value>,
        mode: SendMode,
        from: SentBy,
    },
    Abort,
    /// pi summarizes the conversation now (`session.compact`). Refused with [`COMPACT_BUSY`] while pi works or asks
    /// something: its `compact` aborts a running turn first. Answered once pi has it; how it goes shows in the view.
    Compact,
    /// The user's answer to a question, checked against it.
    Answer {
        question: String,
        answer: GivenAnswer,
    },
    /// pi's session name (`session.rename`).
    Rename {
        name: String,
    },
    /// The models pi can switch to (`session.models`): replies with a [`crate::pi::models::ModelList`].
    Models,
    /// What the prompt takes after a `/`: replies with pi's `get_commands` data ([`crate::pi::commands`]).
    Commands,
    /// The model pi uses from its next turn (`session.set_model`). pi records it in the session's file, never in its
    /// settings.
    SetModel(crate::pi::models::ModelRef),
    /// The thinking level pi uses from its next turn (`session.set_thinking`), clamped to the model's.
    SetThinking(crate::pi::models::ThinkingLevel),
    /// Reconnect, sign in to, or turn off or on an MCP server the session reported (`session.mcp_server`).
    McpServer {
        server: String,
        action: mcp_servers::Action,
    },
    /// A new conversation in the same pi (`new_session`): a chat's rotation, only between runs. Refused while pi works,
    /// holds a prompt, or has queued messages; the record follows pi's new file. It runs on this model and level, what's
    /// unset staying the session's; answered once pi took them (or refused them, which the conversation says).
    NewConversation(crate::pi::models::MainModel),
}

/// What a client does with a queued message. The session's prompt box (its draft) is the daemon's: an edit's content
/// goes there, and what it had comes back, through the outcome.
#[derive(Debug, Clone)]
pub enum QueueCommand {
    Remove(queue::MessageId),
    /// Moves it to the other lane.
    Switch(queue::MessageId),
    /// Opens it in the session's prompt box, which had `previous`: [`QueueOutcome::Content`] is what the box shows now.
    Edit {
        message: queue::MessageId,
        previous: queue::BoxContent,
    },
    /// Leaves the edit: the message stays as it was; [`QueueOutcome::Content`] is what the box had.
    CancelEdit,
    /// Sends it now: first at the next boundary while the agent works, a run of its own when idle.
    SendNow(queue::MessageId),
}

/// What a queue command did.
#[derive(Debug, Clone, PartialEq)]
pub enum QueueOutcome {
    Done,
    /// What the prompt box shows now.
    Content(queue::BoxContent),
}

#[derive(Debug, Clone, Copy)]
pub enum SendMode {
    /// A prompt when idle; queued as a follow-up when a run is active.
    Prompt,
    Steer,
    FollowUp,
}

/// A reply to a native client's request.
pub type ViewReply = oneshot::Sender<Result<Value, String>>;

/// A client command that was forwarded to pi and hasn't been answered.
#[derive(Debug, Clone)]
pub struct Outstanding {
    pub original_id: Option<Value>,
    pub command: String,
}

/// The commands piton itself sends to pi.
#[derive(Debug, Clone)]
pub enum Internal {
    /// The session's identity (id, file, name, model): at launch and after the conversation changes.
    State,
    /// The conversation, to (re)build the session view.
    Entries,
    /// The context window's use and the session's totals, for its widgets.
    SessionStats,
    /// The session's model again after pi replaced its conversation: pi starts the new one on its launch's model.
    SetModel(crate::pi::models::ModelRef),
    /// The session's thinking level again, after [`Internal::SetModel`] (which clamps the level to the model's).
    SetThinking(crate::pi::models::ThinkingLevel),
    /// The user's compaction ([`ViewCommand::Compact`]): `compaction_start` and `compaction_end` say how it goes.
    Compact,
}

impl Internal {
    /// pi's name for the command, as in its responses.
    fn kind(&self) -> &'static str {
        match self {
            Internal::State => "get_state",
            Internal::Entries => "get_entries",
            Internal::SessionStats => "get_session_stats",
            Internal::SetModel(_) => "set_model",
            Internal::SetThinking(_) => "set_thinking_level",
            Internal::Compact => "compact",
        }
    }

    fn rpc(&self, id: String) -> Value {
        match self {
            Internal::State | Internal::Entries | Internal::SessionStats | Internal::Compact => {
                json!({"id": id, "type": self.kind()})
            }
            Internal::SetModel(model) => {
                json!({"id": id, "type": self.kind(), "provider": model.provider, "modelId": model.id})
            }
            Internal::SetThinking(level) => json!({"id": id, "type": self.kind(), "level": level.as_str()}),
        }
    }
}

/// What a session shows about processes its commands started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessNews {
    /// Some were stopped: what happened, for the user.
    Stopped { text: String },
    /// All of the session's that wouldn't end: each is warned about until it's gone.
    Survivors { survivors: Vec<crate::processes::Survivor> },
}

pub enum SessionCmd {
    Attach {
        client: ClientId,
        tx: ClientTx,
        done: oneshot::Sender<()>,
    },
    Detach {
        client: ClientId,
        done: oneshot::Sender<Vec<Outstanding>>,
    },
    FromClient {
        client: ClientId,
        command: Map<String, Value>,
    },
    /// A command from piton itself; its response only updates the session's own state.
    Internal(Internal),
    Watch {
        watcher: ClientId,
        tx: WatchTx,
        from: WatchFrom,
        /// The device of the app watching, and its name (the device's own, from the hello): the Environment widget lists
        /// watchers by them.
        device: crate::config::Device,
        name: Option<String>,
    },
    /// The daemon read the session's context facts that need Git, the workflow's records, or the tracker: the task
    /// keeps them and sends watchers the context when it changed.
    ContextFacts(Box<context::Facts>),
    /// pi's extension reported its MCP servers' states: the conversation warns about broken ones.
    McpServers(Vec<mcp_servers::McpServer>),
    /// What became of processes the session's commands started.
    Processes(ProcessNews),
    /// Why the run ends needing the user, or that it doesn't after all.
    UserRequest(Option<user_request::UserRequest>),
    /// Something the user hears when the run ends, that needs nothing from them.
    UserNews(user_news::UserNews),
    /// The account's rate limits changed: the task sends watchers the context when it changed.
    ContextLimits(Option<context::LimitsUse>),
    /// `[workspace.widgets.context.zones]` changed: the context window's use is zoned by these from now on.
    WindowZones(crate::config::Zones),
    /// `[workspace.runs.verbs]` changed: the next runs' verbs are picked from these.
    Verbs(runs::Verbs),
    Unwatch {
        watcher: ClientId,
    },
    ConversationHistory {
        before: view::ItemId,
        limit: usize,
        reply: ViewReply,
    },
    /// What the user and the agent said in the conversation, for searching it (`View::messages`).
    Said {
        reply: oneshot::Sender<Vec<Message>>,
    },
    /// A chat's next conversation (its rotation, about to be asked of pi) numbers its items from `base`.
    NumberNextFrom {
        base: view::ItemId,
    },
    /// Whether a chat's earlier sessions have history before this view's items (its snapshots say there's more).
    Earlier(bool),
    ToolOutput {
        call_id: String,
        reply: ViewReply,
    },
    Image {
        image: view::ImageId,
        reply: ViewReply,
    },
    /// The file changes an open question is about, and the session's workspace, for their diffs (`session.file_review`).
    /// The diffs are worked out by the caller, off the session's task.
    FileReview {
        question: String,
        reply: oneshot::Sender<Result<(Vec<file_change::Proposed>, PathBuf), String>>,
    },
    /// An `edit` or `write` call's change, where its earlier version is, and the session's workspace, for its diff
    /// (`session.tool_diff`). The diff is worked out by the caller, off the session's task.
    ToolDiff {
        call_id: String,
        reply: oneshot::Sender<Result<(file_change::FileChange, file_change::Before, PathBuf), String>>,
    },
    View {
        watcher: ClientId,
        command: ViewCommand,
        reply: ViewReply,
    },
    Stop {
        reason: StopReason,
        done: Option<oneshot::Sender<StopOutcome>>,
    },
    /// The user restarts it: refused with what it would lose, unless `interrupt`. Answered as the stop begins.
    Restart {
        interrupt: bool,
        begun: oneshot::Sender<Result<(), Unfinished>>,
    },
    /// A change to a protected file the agent asked for (agent.sock): asked of the user in every client, made on
    /// approval.
    Protected(crate::agent::ProtectedAsk),
    /// A worker operation's question (agent.sock): it waits its turn in the session's questions.
    WorkerQuestion {
        asked: crate::agent::workers::Asked,
    },
    /// A chat's agent asks to start a session (agent.sock): it waits its turn in the session's questions.
    StartQuestion {
        asked: crate::agent::session_starts::Asked,
    },
    /// Code in pi's process asks to approve something (agent.sock): it waits its turn in the session's questions.
    Approve {
        request: crate::agent::approval::ApprovalRequest,
        reply: oneshot::Sender<crate::agent::approval::ApprovalOutcome>,
    },
    /// Code in pi's process asks to save several files (agent.sock): it waits its turn in the session's questions.
    Save {
        request: crate::agent::save::SaveRequest,
        reply: oneshot::Sender<crate::agent::save::SaveOutcome>,
    },
    /// A form the agent or other code in pi's process asks (agent.sock): it waits its turn in the session's questions.
    Form {
        asked: crate::agent::form::Asked,
        owner: question::Owner,
    },
    /// The agent needs a preview's variant picked (agent.sock): it waits its turn in the session's questions.
    Pick {
        asked: crate::agent::preview_picks::Asked,
    },
    /// Piton asks about what the project's files propose: it waits its turn in the session's questions.
    AgreementQuestion {
        asked: crate::agent::agreement_question::Asked,
    },
    /// Updating the source's branch after shipping changes protected files (agent.sock): it waits its turn in the
    /// session's questions.
    SourceUpdateQuestion {
        asked: crate::agent::source_updates::Asked,
    },
    /// Starting a project app needs the user (agent.sock): it waits its turn in the session's questions.
    ProjectAppQuestion {
        asked: Box<crate::agent::project_apps::Asked>,
    },
    /// A project app starts for this session: where its commands run. `host`: the user allowed it, or the session is there.
    ProjectAppPlace {
        host: bool,
        logs: Arc<crate::project_apps::Logs>,
        reply: oneshot::Sender<crate::project_apps::Place>,
    },
    /// The agent opens a web page: where `browser` runs, with `folder` its own.
    BrowserPlace {
        browser: crate::browser::Installed,
        folder: std::path::PathBuf,
        reply: oneshot::Sender<crate::browser::process::Place>,
    },
    /// The browser in the sandbox tagged `tag` ended.
    BrowserEnded {
        tag: String,
    },
    /// The session's project apps changed: the task sends watchers the context.
    ProjectApps(Vec<crate::project_apps::ShownProjectApp>),
    /// Something the user should read in the conversation, from a part of the daemon that isn't the session's task.
    Notice(String),
    /// Someone who asked a question stopped waiting (or got its answer): the session's questions drop or end it.
    Settle,
    /// A bash call the agent asks the daemon to run (agent.sock): with a per-command grant, or after the user approves.
    RunCommand {
        request: crate::agent::RunRequest,
        /// The last look: pi's report of the call had its time.
        last: bool,
        reply: oneshot::Sender<crate::agent::Received>,
    },
    /// A call the daemon ran in the session's own sandbox failed: ask the user when a block it recorded is liftable.
    RunFailed {
        request: crate::agent::RunRequest,
        /// The last look: the kernel's record had its time.
        last: bool,
        reply: oneshot::Sender<crate::agent::Failed>,
    },
    /// A bash call's command ended: what its result tells the agent besides the output.
    Told {
        call: String,
        reply: oneshot::Sender<Vec<String>>,
    },
    /// A refusal the kernel recorded for this session's sandbox.
    Refusal(crate::daemon::Refusal),
    /// A connection the gate holds: decided by the session, asking the user when nothing else does.
    NetworkAsk {
        user: crate::launch::sandbox::network::User,
        to: crate::launch::sandbox::Destination,
        reply: oneshot::Sender<crate::launch::sandbox::network::Verdict>,
    },
    /// A connection the gate refused.
    GateRefused(crate::launch::sandbox::network::Refused),
    /// fnox's proxy URL, reported once by the helper that starts pi behind it: the gate forwards through it.
    GateUpstream {
        url: String,
    },
    /// A `[sandbox.network.connections]` entry the user saved from a network question (in any session) in `file`: a
    /// session whose configuration reads `file` lets every sandbox reach it from now on, without a restart.
    NetworkEntrySaved {
        target: crate::config::NetworkTarget,
        file: PathBuf,
    },
    /// Code in pi's process asks to widen its sandbox for one action (agent.sock `lift`).
    Lift {
        request: crate::agent::lift::LiftRequest,
        reply: oneshot::Sender<crate::agent::lift::LiftDecision>,
    },
    /// pi's `lifts` stream.
    Lifts(LiftsEvent),
    /// The queue extension's request (agent.sock `queue`): a message to hold, or the one to hand pi at a boundary.
    Queue {
        op: crate::agent::queue::QueueOp,
        reply: oneshot::Sender<crate::agent::queue::QueueResponse>,
    },
    /// A client's change to a queued message (`queue.*`, and `session.send` while one is being edited).
    QueueChange {
        command: QueueCommand,
        reply: oneshot::Sender<Result<QueueOutcome, queue::QueueError>>,
    },
    /// The messages waiting for the session's pi (`daemon/messages.rs`): its view state lists them, and an idle pi is
    /// asked to take the ones that can go.
    Messages {
        waiting: Vec<WaitingMessage>,
    },
}

/// What happens on pi's `lifts` stream.
#[derive(Debug)]
pub enum LiftsEvent {
    /// pi opened its stream: grants go to `out`; the session answers with the stream's number. `pi` is the stream's
    /// process, which the session token was accepted from: pi's own pid.
    Opened {
        out: mpsc::UnboundedSender<LiftsOut>,
        id: oneshot::Sender<u64>,
        pi: i32,
    },
    /// pi consumed grant `id`.
    Consumed { id: u64 },
    /// pi couldn't consume grant `id`, or the daemon couldn't issue it.
    Failed { id: u64, message: String },
    /// Stream `stream` closed.
    Closed { stream: u64 },
}

/// What the session sends on pi's `lifts` stream; the socket issues each grant's token for pi's process.
#[derive(Debug)]
pub enum LiftsOut {
    Grant {
        id: u64,
        lift: crate::launch::sandbox::grant::LiveLift,
        /// A process pi started was blocked: its MCP servers restart to inherit the grant.
        for_child: bool,
    },
    Revoke {
        id: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// A client stopped it: `piton stop`, the apps, a worker's deletion.
    Requested,
    DaemonShutdown,
    /// The daemon restarts it on its file (a credential refresh, the user's restart): attached clients reconnect, and
    /// prompts sent while it stops are refused with [`RESTARTING`].
    Restart,
    /// The launch step gives it up before its first prompt: fnox didn't read its secrets in time, so it's started again
    /// another way, or its folder isn't the one that was checked. Nothing can be lost, so it's stopped at once.
    GivenUp,
}

/// How a session's pi ended, as the session task tells the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiEnd {
    /// It was stopped, for this reason (the first stop's).
    Stopped(StopReason),
    /// It exited with no stop asked for: it quit, crashed, or was signalled from outside (macOS ending every process at
    /// a restart or logout).
    Exited,
}

impl PiEnd {
    /// What attached clients are told: a requested stop and an exit both end the session for them.
    pub fn client_reason(self) -> EndReason {
        match self {
            PiEnd::Stopped(StopReason::Requested) | PiEnd::Exited => EndReason::PiExited,
            PiEnd::Stopped(StopReason::DaemonShutdown) => EndReason::DaemonShutdown,
            PiEnd::Stopped(StopReason::Restart | StopReason::GivenUp) => EndReason::Restart,
        }
    }
}

/// The refusal of a prompt sent to a session the daemon is restarting.
pub const RESTARTING: &str = "this session is restarting; send again in a moment";

/// The refusal of a compaction while pi works or asks something.
pub const COMPACT_BUSY: &str = "the session is working: it compacts only between runs";

/// The refusal of a new conversation while pi works or holds messages: it starts only between runs.
pub const BUSY: &str = "the session is working: a new conversation starts only between runs";

/// What ending pi now would lose: nothing, by default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Unfinished {
    /// A run or a compaction, or a prompt pi has whose run didn't start yet.
    pub working: bool,
    /// A question waiting for the user.
    pub needs_input: bool,
    /// The queued messages: the queue goes with pi.
    pub queued: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct StopOutcome {
    pub forced: bool,
}

/// What other tasks may read about a session without asking it.
#[derive(Debug, Clone)]
pub struct Shared {
    pub key: SessionKey,
    pub workspace: PathBuf,
    pub relation: crate::project::Relation,
    pub runtime: SessionRuntime,
    pub id: Option<String>,
    pub file: Option<String>,
    pub status: SessionStatus,
    /// Why pi is being stopped, or was.
    pub stopping: Option<StopReason>,
    /// The ids of the questions the user saw and hasn't answered.
    pub questions: Vec<String>,
    /// Unix milliseconds of `status`'s last change, or the launch.
    pub active_at: u64,
    pub clients: usize,
    pub pid: Option<u32>,
    pub title: Option<String>,
}

impl Shared {
    pub fn info(&self) -> LiveInfo {
        LiveInfo {
            key: self.key,
            id: self.id.clone(),
            file: self.file.clone(),
            workspace: self.workspace.clone(),
            relation: self.relation.clone(),
            runtime: self.runtime,
            status: self.status,
            active_at: self.active_at,
            clients: self.clients,
            pid: self.pid,
            title: self.title.clone(),
        }
    }
}

#[derive(Clone)]
pub struct SessionHandle {
    pub key: SessionKey,
    pub tx: mpsc::UnboundedSender<SessionCmd>,
    pub shared: Arc<Mutex<Shared>>,
    /// The sandbox's tag, for a sandboxed session: the kernel's refusals carry it.
    pub tag: Option<String>,
    /// What the sandbox pi started in closes, for a sandboxed session: what `sandbox_limits` answers.
    pub limits: Option<Arc<launch::sandbox::Limits>>,
    /// The session's view, decided at launch: what `facts` answers.
    pub facts: Arc<crate::agent::facts::Facts>,
    /// The repositories it was launched for.
    pub basis: Arc<launch::basis::Basis>,
    /// The credential proxy pi started behind, when it did: its rules name the secrets pi's requests get.
    pub proxy: Option<Arc<launch::fnox::Proxy>>,
    /// Whether pi's process runs: at once without fnox; behind it, once the helper reports that fnox read the secrets and
    /// started it.
    pub started: Arc<tokio::sync::watch::Sender<bool>>,
}

impl SessionHandle {
    /// Waits until pi's process runs; false when the session ended before.
    pub async fn pi_started(&self) -> bool {
        let mut started = self.started.subscribe();
        tokio::select! {
            started = started.wait_for(|started| *started) => started.is_ok(),
            () = self.tx.closed() => false,
        }
    }

    pub fn snapshot(&self) -> Shared {
        lock(&self.shared).clone()
    }

    pub async fn attach(&self, client: ClientId, tx: ClientTx) -> bool {
        let (done, wait) = oneshot::channel();
        if self.tx.send(SessionCmd::Attach { client, tx, done }).is_err() {
            return false;
        }
        wait.await.is_ok()
    }

    pub async fn detach(&self, client: ClientId) -> Vec<Outstanding> {
        let (done, wait) = oneshot::channel();
        if self.tx.send(SessionCmd::Detach { client, done }).is_err() {
            return Vec::new();
        }
        wait.await.unwrap_or_default()
    }

    pub async fn stop(&self, reason: StopReason) -> Option<StopOutcome> {
        let (done, wait) = oneshot::channel();
        self.tx
            .send(SessionCmd::Stop {
                reason,
                done: Some(done),
            })
            .ok()?;
        wait.await.ok()
    }

    /// Begins the user's restart, or says what it would lose (never with `interrupt`). `None` when the session ended.
    pub async fn restart(&self, interrupt: bool) -> Option<Result<(), Unfinished>> {
        let (begun, wait) = oneshot::channel();
        self.tx.send(SessionCmd::Restart { interrupt, begun }).ok()?;
        wait.await.ok()
    }
}

pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What a running pi says about its conversation: the daemon keeps it in the session's record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub file: Option<PathBuf>,
    pub name: Option<String>,
    /// Unix milliseconds of the conversation's newest message, once it has one.
    pub message_at: Option<u64>,
    /// The model and thinking level pi runs with, once its `get_state` said them.
    pub model: Option<crate::pi::models::SessionModel>,
}

/// Called by a session task when it ends, and when its status changes.
pub struct Hooks {
    /// pi ended, and what the daemon runs for the session ends now: its project apps. The session's end waits for it.
    pub ending: Box<dyn Fn(SessionKey) -> futures_util::future::BoxFuture<'static, ()> + Send + Sync>,
    /// pi ended, and how: the daemon's shutdown leaves a kept session to resume at the next start.
    pub ended: Box<dyn Fn(SessionKey, PiEnd) + Send + Sync>,
    /// pi's session file or name changed (a kept session saves them).
    pub identity: Box<dyn Fn(SessionKey, Identity) + Send + Sync>,
    pub status_changed: Arc<Notify>,
    /// Wakes view connections to re-send the session list (they skip unchanged lists).
    pub list_changed: tokio::sync::broadcast::Sender<()>,
    /// A `[sandbox.network.connections]` entry was saved from a network question: the daemon tells every live session.
    pub network_entry_saved: Box<dyn Fn(crate::config::NetworkTarget, PathBuf) + Send + Sync>,
    /// pi published its provider's rate limits (`status:limits`): the daemon keeps the newest per account.
    pub limits: Box<dyn Fn(SessionKey, limits::Report) + Send + Sync>,
    /// A response of the session's own agent ended, and pi said what it used.
    pub used: Box<dyn Fn(SessionKey, usage::ResponseUsage) + Send + Sync>,
    /// The session's context facts may have changed (a watcher came, a run settled), or nobody watches any more
    /// (`watched: false`): the daemon reads them off the task, debounced, and hands them back (`ContextFacts`). It also
    /// says the provider the session uses now, for its limits.
    pub context_wanted: Box<dyn Fn(SessionKey, ContextWanted) + Send + Sync>,
    /// A chat's session settled with nothing queued and pi reported its context: the daemon decides its rotation. Only
    /// a session launched with `settles: true` reports it.
    pub settled: Box<dyn Fn(SessionKey, Settled) + Send + Sync>,
    /// The session's status changed: a child waiting for the user tells its parent (`daemon/messages.rs`).
    pub status: Box<dyn Fn(SessionKey, SessionStatus) + Send + Sync>,
    /// What the user may want to hear about: a dialog shows, a run settled.
    pub attention: Box<dyn Fn(SessionKey, crate::daemon::Attention) + Send + Sync>,
    /// Queued messages of these sends (`session.send`'s `message_id`) are gone without having reached pi: removed, cleared,
    /// edited to nothing, or left when pi ended.
    pub messages_dropped: Box<dyn Fn(SessionKey, Vec<String>) + Send + Sync>,
    /// Messages between agents: the batch to hand pi now, arrivals, and the user's sends.
    pub messages: Box<dyn Fn(SessionKey, MessagesHook) -> Option<crate::messages::Batch> + Send + Sync>,
}

/// What a session tells the daemon about messages between agents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessagesHook {
    /// pi can take messages at this moment: the batch that goes there, handed over, if any.
    Take { moment: crate::messages::Moment },
    /// pi's custom message with these messages arrived, or its file shows them.
    Arrived { ids: Vec<crate::messages::MessageId> },
    /// The user sent the session something: the loop limit's counts start again, and held messages go.
    UserSent,
}

/// A message waiting for the session's pi, as its view state lists it: the message as it will show once delivered, and
/// where it is.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct WaitingMessage {
    #[serde(flatten)]
    pub message: crate::messages::ShownMessage,
    pub state: WaitingState,
}

/// Where a waiting message is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitingState {
    /// With the daemon: goes when pi can take it.
    Waiting,
    /// Past the loop limit: goes when the user sends something.
    Held,
    /// Handed to pi: arriving.
    Sending,
}

/// A session's state when its run settled: what a chat's rotation decides from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settled {
    /// Tokens in the context window; none right after a compaction.
    pub context_tokens: Option<u64>,
}

/// What a session asks the daemon for its context.
#[derive(Debug, Clone)]
pub struct ContextWanted {
    /// Whether some app watches the session: live reads (tracker, forge) happen only then.
    pub watched: bool,
    /// The session's current model provider, for its limits.
    pub provider: Option<String>,
}

pub struct LaunchSpec {
    pub key: SessionKey,
    pub workspace: crate::project::Workspace,
    pub runtime: SessionRuntime,
    pub session: SessionArg,
    pub env: Env,
    /// Behind fnox: the one-time token the helper that becomes pi reports its start with, in the helper's own
    /// environment.
    pub launch_token: Option<String>,
    /// The sandbox, for sandboxed launches: `piton sandbox-exec` reads it from the environment and removes it before
    /// pi starts.
    pub policy: Option<launch::sandbox::Policy>,
    /// The session's view (runtime, kept grants, protected files, global tier, workspace): what `facts` answers and
    /// what a protected write is checked against.
    pub facts: crate::agent::facts::Facts,
    /// The credential proxy pi starts behind, when fnox is used for this workspace.
    pub proxy: Option<launch::fnox::Proxy>,
    /// How fnox reads its secrets, behind the proxy.
    pub reading: launch::fnox_daemon::Reading,
    /// What commands the user approves run with, for sandboxed launches.
    pub commands: Option<launch::sandbox::grant::CommandPolicies>,
    /// The source checkout and the workspace's checkout.
    pub source: PathBuf,
    pub checkout: PathBuf,
    /// The `[[sandbox.commands]]` the launch resolved.
    pub grants: Vec<crate::config::Listed<crate::config::CommandGrant>>,
    /// The configuration levels the launch read.
    pub levels: Vec<PathBuf>,
    /// What the session starts with a warning about.
    pub warnings: Vec<launch::LaunchWarning>,
    /// For a filtered network: pi's trusted hosts, and where the gate reaches hosts (`None`: behind fnox, reported once
    /// fnox runs).
    pub network: Option<NetworkSpec>,
    /// Whether pi loads the project's own resources (`--approve`), from the user's trust decision.
    pub project_trusted: bool,
    /// The pi package's parts pi loads.
    pub package: launch::package::PackageLoad,
    /// pi's initial session name (`--name`): the session's title.
    pub name: Option<String>,
    /// How the Environment widget names where it runs: host, or the sandbox's profile and presets.
    pub context_runtime: context::RuntimeDetails,
    /// Whether the session reports each settled run's context (`Hooks::settled`): a chat's session, for its rotation.
    pub settles: bool,
    /// How its view numbers its items: from 1, or from a chat session's place in its chain.
    pub numbering: Numbering,
    /// Where the session's pi, and what it starts, is followed.
    pub processes: Arc<crate::processes::Registry>,
}

/// How a session's view numbers its items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Numbering {
    /// From 1: a session that isn't a chat's.
    Session,
    /// From `base` (`view::chat_base` of its file's place in the chain), so the chat's history puts earlier sessions
    /// before them; `earlier` says whether the chain has history before it, so the first snapshot says there's more.
    Chat { base: view::ItemId, earlier: bool },
}

/// What a session with a filtered network starts its gate with.
pub struct NetworkSpec {
    pub catalog: crate::pi::catalog::Catalog,
    pub route: Option<crate::launch::sandbox::network::Route>,
    /// The `ssh` wrapper's folder, when the daemon made it.
    pub ssh: Option<PathBuf>,
}
