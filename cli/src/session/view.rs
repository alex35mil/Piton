//! The session view for native clients: a structured model of one pi conversation, built from pi's persisted entries
//! (`get_entries`) and kept current from the event stream, sent as a snapshot followed by numbered changes.
//!
//! - Items are a flat list in conversation order. A tool call is its own item, linked to the assistant message that
//!   made it (`message`) and to pi by `call_id`, so a client can render a timeline or nest tools under messages.
//! - Message content stays pi's JSON content blocks; the view models structure, not content.
//! - A tool call carries what its view needs (`tool_call.rs`): its kind, status, and output preview (tail, bounded); the
//!   full result is fetched on demand. Calls a tool makes itself (a `codemode` script's) aren't items: pi marks their
//!   events with `parentToolCallId`, and the calling tool lists them.
//! - Image data never travels in items, changes, or tool output: each image block becomes a reference
//!   `{"type": "image", "image": <id>, "mime_type"}`, fetched one at a time with `session.image`. A pasted screenshot is
//!   about 1 MB of base64; inline, a few of them make a snapshot too large for a phone's WebSocket.
//! - Every change has a sequence number, and every view an id. A client coming back (a dropped connection, a session it
//!   watches again) sends the view and the last sequence number it has, and gets a catch-up: the items changed since
//!   then in their final form and the current state, in one line. A conversation change (switch, new session,
//!   compaction) is a `reset`: clients replace everything with a new snapshot.
//! - A run (`runs.rs`) shows its active verb in the state while it works, and a `run` item when it settles. A user
//!   message pi took from its queue says how it was queued (`delivery`). pi persists neither, so both exist only for
//!   what this view saw live: they're kept through rebuilds of the same conversation, and forgotten when it changes.

use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicU64, Ordering},
    },
};

use serde::Serialize;
use serde_json::{Map, Value, json};

pub use super::tool_call::ToolStatus;
use super::{
    arrivals::Arrivals,
    compaction::{ActiveCompaction, CompactionTokens, Compactions},
    entries,
    file_change::{Before, FileChange},
    mcp_servers::{self, McpServer, McpServerState},
    message_text::{MessageText, written_in},
    queue::{Lane, MessageQueue, QueueState},
    runs::{Outcome, PastTurn, Run, Stop, Verbs},
    tool_call::{self, ToolAction, ToolKind},
    tool_view::ToolView,
};
use crate::{launch::SessionRuntime, search, session::SessionStatus};

/// Snapshot and conversation-history window bounds, in entries (`entries.rs`: a run of tool calls is one).
pub const DEFAULT_WINDOW: usize = 50;
pub const MAX_WINDOW: usize = 200;
/// The most items a window holds, whatever its entries: a run of hundreds of calls is cut here (the apps join a run that
/// continues across pages), so a payload stays small enough for a phone's connection.
pub const MAX_ITEMS: usize = 400;

pub type ItemId = u64;
pub type ImageId = u64;

/// A view's identity: a client's sequence number means something only in the view that gave it. A session's view is new
/// whenever its pi starts (a launch, a resume, a daemon restart), counting from 0 again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ViewId(u64);

impl ViewId {
    pub fn new(id: u64) -> Self {
        Self(id)
    }

    /// A new id, never one an earlier daemon run gave: the count starts from the current time in milliseconds, times
    /// 1000 so a daemon run can make a thousand views before its ids reach the next run's. Stays below 2^53, exact in
    /// Swift's `UInt64` and JavaScript's doubles, for another hundred years.
    fn next() -> Self {
        static NEXT: LazyLock<AtomicU64> = LazyLock::new(|| {
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_millis() as u64);
            AtomicU64::new(ms * 1000)
        });
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    /// The view of a file no pi runs, last changed at `modified` (Unix milliseconds): the same until the file changes, so
    /// a client coming back to it keeps its copy. The last of the thousand ids of that millisecond, which no daemon run
    /// started then gets to.
    fn of_file(modified: u64) -> Self {
        Self(modified * 1000 + 999)
    }
}

/// What a client coming back gets, from `View::catch_up`.
#[derive(Debug, Clone)]
pub enum CatchUp {
    /// The `catch_up` line: the items changed since its `seq`, in their final form, and the current state.
    Items(Arc<str>),
    /// It needs a snapshot instead.
    Snapshot(SnapshotReason),
}

/// Why a client coming back needs a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotReason {
    /// Its copy is of another view: the session's pi started again since.
    OtherView,
    /// Its `seq` is ahead of the view's.
    Ahead,
    /// The conversation was replaced since.
    ResetSince,
    /// More items changed than a window holds (`MAX_ITEMS`): a snapshot is no larger.
    TooMany,
}

impl std::fmt::Display for SnapshotReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SnapshotReason::OtherView => "another view",
            SnapshotReason::Ahead => "ahead of the view",
            SnapshotReason::ResetSince => "a reset since",
            SnapshotReason::TooMany => "too many changes",
        })
    }
}

/// An image cut out of the conversation, served by `session.image`.
#[derive(Debug, Clone, Serialize)]
pub struct Image {
    pub mime_type: Option<String>,
    /// pi's base64 data, unchanged.
    pub data: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Item {
    User {
        id: ItemId,
        timestamp: Option<i64>,
        /// pi's message content: a string or content blocks.
        content: Value,
        /// How it was queued, when it came from the queue and this view saw it delivered.
        #[serde(skip_serializing_if = "Option::is_none")]
        delivery: Option<Lane>,
        /// The client's id of the send that started it (`session.send`'s `message_id`), when this view saw it land.
        #[serde(skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
    },
    Assistant {
        id: ItemId,
        timestamp: Option<i64>,
        /// pi's content blocks (text, thinking, toolCall). Streaming text arrives as `delta` changes.
        content: Vec<Value>,
        streaming: bool,
        stop_reason: Option<String>,
        error: Option<String>,
        model: Option<String>,
    },
    Tool {
        id: ItemId,
        call_id: String,
        /// The assistant item that made the call, when known.
        message: Option<ItemId>,
        name: String,
        /// pi's arguments, kept for the call's kind and diff; clients get `kind`.
        #[serde(skip)]
        args: Value,
        /// Boxed, as `view`: the largest parts of the largest variant, kept off every item's size.
        kind: Box<ToolKind>,
        /// A view the tool declared in its result (`tool_view.rs`), drawn in place of its kind.
        #[serde(skip_serializing_if = "Option::is_none")]
        view: Option<Box<ToolView>>,
        status: ToolStatus,
        /// The tail of the output's text, bounded; `truncated` when there's more (fetch with `session.tool_output`).
        preview: Option<String>,
        truncated: bool,
        /// When it started and how long it ran, when known ([`ToolTiming`]).
        #[serde(flatten)]
        timing: ToolTiming,
        /// Its result in a few words, once it ended: "42 lines", "exit 2", "+3 −1" (`tool_call::summary`).
        #[serde(skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        /// What it does, as a tool block's collapsed line counts it (`ToolAction::all`, kept with `kind` and `view`): one
        /// action for most calls, a `codemode` script's calls for it.
        actions: Vec<ToolAction>,
    },
    Summary {
        id: ItemId,
        #[serde(flatten)]
        kind: SummaryKind,
        text: String,
    },
    Notice {
        id: ItemId,
        level: NoticeLevel,
        text: String,
    },
    /// A run settled: "Cooked in 1m 3s", "Cooked in 450ms", "Aborted", "Failed". Every run has one.
    Run { id: ItemId, outcome: Outcome, text: String },
    /// A message role the view doesn't model (bash executions, custom messages, future roles), passed through.
    Other {
        id: ItemId,
        role: String,
        timestamp: Option<i64>,
        message: Value,
    },
    /// Where a chat's conversation went on in a new pi session: before the newer session's items, with when it started
    /// and why (`chat::Rotation`; none when the reason wasn't kept). Only a chat's history pages carry it.
    Rotation {
        id: ItemId,
        started_at: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<crate::chat::Rotation>,
    },
    /// The exchanges a chat's new session carried over from the one before (the chat extension's
    /// `piton-chat-carry-over` message, its `details`), shown folded under the rotation's divider.
    CarryOver {
        id: ItemId,
        exchanges: Vec<Exchange>,
        /// When the previous conversation ended, Unix milliseconds.
        #[serde(skip_serializing_if = "Option::is_none")]
        ended: Option<u64>,
    },
    /// Messages from other agents, or the daemon's notices about a child, delivered together (`crate::messages`): each
    /// with its sender, which links to the sending session or chat.
    AgentMessage {
        id: ItemId,
        messages: Vec<crate::messages::ShownMessage>,
        #[serde(skip_serializing_if = "Option::is_none")]
        timestamp: Option<i64>,
    },
}

/// A message of a view that's searched, by the item that shows it.
#[derive(Debug, Clone)]
pub struct Message {
    pub item: ItemId,
    pub message: search::MessageRef,
    /// Its text blocks, as the user typed or the agent wrote them.
    pub content: Vec<String>,
}

/// One exchange a carry-over brings: the user's message and the agent's reply, capped as the agent got them.
#[derive(Debug, Clone, Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct Exchange {
    pub user: String,
    pub assistant: String,
}

/// The chat extension's carry-over message's type (`pi/extensions/chat/carry-over.ts`).
const CARRY_OVER_TYPE: &str = "piton-chat-carry-over";

/// A carry-over's details, as the chat extension writes them.
#[derive(serde::Deserialize)]
struct CarryOverDetails {
    exchanges: Vec<Exchange>,
    #[serde(default)]
    ended: Option<u64>,
}

/// A custom message's batch of agent messages, when it's one with readable details.
fn agent_messages(message: &Map<String, Value>) -> Option<crate::messages::BatchDetails> {
    (message.get("customType").and_then(Value::as_str) == Some(crate::messages::CUSTOM_TYPE))
        .then(|| message.get("details").cloned())
        .flatten()
        .and_then(|details| serde_json::from_value(details).ok())
}

/// A custom message's carry-over, when it's one with readable details. Its user messages are shown as the user typed
/// them ([`Conversation::typed`]).
fn carry_over(message: &Map<String, Value>) -> Option<CarryOverDetails> {
    let mut carried: CarryOverDetails = (message.get("customType").and_then(Value::as_str) == Some(CARRY_OVER_TYPE))
        .then(|| message.get("details").cloned())
        .flatten()
        .and_then(|details| serde_json::from_value(details).ok())?;
    for exchange in &mut carried.exchanges {
        // Lines of a summary: they show what a reference is called, with nothing to open.
        exchange.user = MessageText::read(&Conversation::Chat.typed(&exchange.user)).shown();
    }
    Some(carried)
}

impl Item {
    pub fn id(&self) -> ItemId {
        match self {
            Item::User { id, .. }
            | Item::Assistant { id, .. }
            | Item::Tool { id, .. }
            | Item::Summary { id, .. }
            | Item::Notice { id, .. }
            | Item::Run { id, .. }
            | Item::Other { id, .. }
            | Item::Rotation { id, .. }
            | Item::CarryOver { id, .. }
            | Item::AgentMessage { id, .. } => *id,
        }
    }
}

/// When a tool call ran, in Unix milliseconds: seen live from its execution events, or from its persisted result (its
/// `timestamp`, taken at the end, less its `durationMs`). Unknown without either.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ToolTiming {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

impl ToolTiming {
    /// A call that ended after `duration_ms`, its result made at `ended_at`.
    fn ended(ended_at: Option<i64>, duration_ms: Option<u64>) -> ToolTiming {
        ToolTiming {
            started_at: ended_at
                .zip(duration_ms)
                .map(|(end, ms)| end - i64::try_from(ms).unwrap_or(i64::MAX).min(end)),
            duration_ms,
        }
    }
}

/// pi's `durationMs`, whole milliseconds.
fn duration_ms(record: &Map<String, Value>) -> Option<u64> {
    record
        .get("durationMs")
        .and_then(Value::as_f64)
        .filter(|ms| *ms >= 0.0)
        .map(|ms| ms.round() as u64)
}

/// What a tool event says of a call.
enum ToolProgress {
    /// It started at this Unix millisecond.
    Started(i64),
    /// A partial result, when the update has one.
    Running(Option<Value>),
    Finished {
        result: Value,
        is_error: bool,
        /// When it ran: what the event or the persisted result says.
        timing: ToolTiming,
    },
}

/// What a summary item summarizes; serialized into the item as `kind`, with a compaction's `tokens`.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SummaryKind {
    Compaction {
        /// None when pi's entry has no count (an extension's boundary draft).
        #[serde(skip_serializing_if = "Option::is_none")]
        tokens: Option<CompactionTokens>,
    },
    Branch,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeltaField {
    Text,
    Thinking,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Change {
    Append {
        item: Item,
    },
    Replace {
        item: Item,
    },
    /// Append `text` to `content[index][field]` of assistant item `item`.
    Delta {
        item: ItemId,
        index: usize,
        field: DeltaField,
        text: String,
    },
    State {
        state: ViewState,
    },
    /// The conversation changed; a new snapshot follows (clients replace everything).
    Reset,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ViewState {
    pub status: SessionStatus,
    pub workspace: PathBuf,
    pub runtime: SessionRuntime,
    pub session_id: Option<String>,
    pub session_file: Option<String>,
    pub session_name: Option<String>,
    pub title: Option<String>,
    /// The model pi answers with, with the thinking levels it supports; none before pi has one.
    pub model: Option<crate::pi::models::ModelOption>,
    pub thinking_level: Option<crate::pi::models::ThinkingLevel>,
    /// The messages waiting for the agent (`queue.rs`).
    pub queue: QueueState,
    /// Other agents' messages and the daemon's notices waiting for the agent (`crate::messages`): read-only.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<super::WaitingMessage>,
    /// The question the user is asked now (`question/`): answered with `session.answer`.
    pub question: Option<Box<super::question::Shown>>,
    /// Native clients' sends pi has or is preparing that the view doesn't show yet, by their `message_id`, oldest first
    /// (`arrivals.rs`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub arriving: Vec<String>,
    /// The run pi is working on, from its `agent_start` until it settles.
    pub run: Option<ActiveRun>,
    /// The compaction pi is running, from its `compaction_start` until its `compaction_end`.
    pub compaction: Option<ActiveCompaction>,
}

/// A run in progress, as the conversation shows it: "Cooking spaghetti… · thinking".
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ActiveRun {
    pub verb: String,
    /// What it's doing now, when the view can tell.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doing: Option<RunActivity>,
}

/// What a run is doing now: the newest tool call running, else what the message being written writes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunActivity {
    Thinking,
    Writing,
    Tool {
        name: String,
    },
    /// Nothing: a turn ended while a queued steer is edited, and the agent waits for the edit (`queue.rs`).
    PausedForEdit,
}

/// Whose conversation a view shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Conversation {
    /// A session's: its user messages are what the user sent.
    Session,
    /// A chat's: its user messages carry the chat extension's stamp (`crate::chat::stamp`), for the agent only.
    Chat,
}

impl Conversation {
    /// What the user typed, from a user message's `text`: without a chat's stamp, and a skill by its command.
    fn typed(self, text: &str) -> String {
        match self {
            Conversation::Session => super::skill_request::typed(text).into_owned(),
            Conversation::Chat => super::skill_request::typed(&crate::chat::stamp::unstamped(text)).into_owned(),
        }
    }

    /// A user message's `content` as the user typed it, each text block with the references in it (`references`).
    fn typed_content(self, content: Value) -> Value {
        match content {
            Value::String(text) => {
                let text = self.typed(&text);
                match written_in(&text) {
                    references if references.is_empty() => Value::String(text),
                    references => json!([{"type": "text", "text": text, "references": references}]),
                }
            }
            Value::Array(blocks) => Value::Array(
                blocks
                    .into_iter()
                    .map(|mut block| {
                        if block.get("type").and_then(Value::as_str) == Some("text")
                            && let Some(Value::String(text)) = block.get_mut("text")
                        {
                            *text = self.typed(text);
                            let references = written_in(text);
                            if !references.is_empty() {
                                block["references"] = json!(references);
                            }
                        }
                        block
                    })
                    .collect(),
            ),
            other @ (Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_)) => other,
        }
    }
}

/// What this view saw of a live user message that pi doesn't persist: how the queue delivered it, and the client's send it
/// was. Matched again to its item by time and text (as the user typed it) when the list is rebuilt.
struct SeenUser {
    timestamp: Option<i64>,
    text: String,
    delivery: Option<Lane>,
    message_id: Option<String>,
}

/// The agent's last message of a run, as far as its end is told: its text, and the error it ended with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Closing {
    pub reply: String,
    pub error: Option<String>,
}

/// A run that settled: how, and with what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndedRun {
    pub outcome: Outcome,
    pub closing: Closing,
}

/// A run line this view added: put back after a rebuild where its run ended.
struct RunLine {
    /// Unix milliseconds when the run settled, comparable with messages' timestamps.
    ended_at: i64,
    outcome: Outcome,
    text: String,
}

/// The turns of a conversation being rebuilt, for the lines of runs this view didn't see (pi persists no runs). A turn
/// starts at a user message and ends at the next one that comes after the agent stopped for good, not mid-tools: a steer,
/// delivered while the agent works, is part of its run. A turn this view put its own line back for needs none.
#[derive(Default)]
struct PastTurns {
    turn: Option<PastTurn>,
    /// The agent's last message so far stopped for good (not to call tools).
    ended: bool,
    /// This view put back its own line for the turn.
    lined: bool,
}

impl PastTurns {
    fn lined(&mut self) {
        self.lined = true;
    }

    /// A message of the rebuilt list; returns the turn it ends, when that turn needs a rebuilt line.
    fn message(&mut self, message: &Map<String, Value>, at: i64) -> Option<PastTurn> {
        match message.get("role").and_then(Value::as_str) {
            Some("user") => {
                let ending = match self.turn {
                    // A steer: the run goes on.
                    Some(_) if !self.ended => return None,
                    Some(_) | None => self.finish(),
                };
                self.turn = Some(PastTurn {
                    started: at,
                    last: at,
                    stop: None,
                });
                self.ended = false;
                self.lined = false;
                ending
            }
            Some("assistant") => {
                if let Some(turn) = &mut self.turn {
                    let reason = message.get("stopReason").and_then(Value::as_str);
                    turn.last = at;
                    turn.stop = Some(Stop::of(reason));
                    self.ended = reason != Some("toolUse");
                }
                None
            }
            Some("toolResult") => {
                if let Some(turn) = &mut self.turn {
                    turn.last = at;
                    self.ended = false;
                }
                None
            }
            Some(_) | None => None,
        }
    }

    /// The turn so far, when it ended with an agent message and has no line of this view's.
    fn finish(&mut self) -> Option<PastTurn> {
        let turn = self.turn.take()?;
        (self.ended && !self.lined && turn.stop.is_some()).then_some(turn)
    }
}

/// What the session task supplies when the view's state is published.
pub struct StateInput {
    pub status: SessionStatus,
    /// A run or a compaction is active: what the queue's Send Now is refused for, so what `sendable` says.
    pub working: bool,
    /// The agent waits at a turn's end for a queued steer to be edited.
    pub paused_for_edit: bool,
    pub workspace: PathBuf,
    pub runtime: SessionRuntime,
    pub session_id: Option<String>,
    pub session_file: Option<String>,
    pub question: Option<super::question::Shown>,
}

/// A committed change, serialized once for every watcher.
#[derive(Debug, Clone)]
pub struct Committed {
    pub line: Arc<str>,
    /// It replaced the conversation: every watcher needs a new snapshot.
    pub reset: bool,
}

pub struct View {
    key: u64,
    id: ViewId,
    items: Vec<Item>,
    /// The `seq` of each item's last change: what a catch-up sends.
    changed: HashMap<ItemId, u64>,
    /// The first id this view numbers its items from: 1, or a chat session's base (`numbered_from`).
    first_id: ItemId,
    /// A chat's earlier sessions have history before this view's items (`set_earlier`).
    earlier: bool,
    /// Whose conversation this is: a chat's user messages carry the chat extension's stamp, which the view takes out.
    conversation: Conversation,
    next_id: ItemId,
    /// Tool items by pi's `toolCallId`.
    tools: HashMap<String, ItemId>,
    /// Full tool results by `toolCallId`, for `session.tool_output`.
    outputs: HashMap<String, Value>,
    /// Image data referenced from items and tool outputs, for `session.image`.
    images: HashMap<ImageId, Image>,
    next_image: ImageId,
    /// The assistant item being streamed.
    streaming: Option<ItemId>,
    seq: u64,
    /// The `seq` of the last reset: a client from before it needs a snapshot.
    reset_seq: u64,
    /// Records received while a `get_entries` is in flight.
    pending_reset: Option<Vec<(String, Map<String, Value>)>>,
    session_name: Option<String>,
    providers: Vec<String>,
    model: Option<crate::pi::models::ModelOption>,
    thinking_level: Option<crate::pi::models::ThinkingLevel>,
    /// The messages Piton holds until pi's boundaries (`queue.rs`).
    queue: MessageQueue,
    /// Other agents' messages waiting for this pi, as the daemon last listed them.
    waiting_messages: Vec<super::WaitingMessage>,
    state: Option<ViewState>,
    /// A notice about how this pi started (secrets fnox couldn't read), not part of pi's conversation: it follows the
    /// conversation's items, and comes back after it whenever the list is rebuilt.
    startup_notice: Option<StartupNotice>,
    /// The notices about things that are wrong until they aren't, by what they're about: after the startup notice, and
    /// kept through rebuilds while they're warnings.
    kept_notices: BTreeMap<NoticeAbout, KeptNotice>,
    /// The pairs runs' verbs are picked from (`[workspace.runs.verbs]`).
    verbs: Verbs,
    run: Run,
    /// What this view saw of the current conversation that pi doesn't persist.
    seen_users: Vec<SeenUser>,
    /// Native clients' sends on their way into the view.
    arrivals: Arrivals,
    /// The agent's last message in the run so far, and the run that just settled, until the session takes it.
    closing: Closing,
    ended: Option<EndedRun>,
    run_lines: Vec<RunLine>,
    /// Lines of runs that settled while a rebuild held the records.
    held_lines: Vec<RunLine>,
    /// The compaction running, and the after counts of those this view saw end.
    compactions: Compactions,
    /// Unix milliseconds now: when a tool call starts or ends as this view sees it. Fixed in tests.
    clock: fn() -> i64,
}

/// The wall clock in Unix milliseconds.
fn wall_clock() -> i64 {
    i64::try_from(super::now_ms()).unwrap_or(i64::MAX)
}

struct StartupNotice {
    text: String,
    /// Its item in the current list, once added.
    item: Option<ItemId>,
}

/// What a kept notice is about.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum NoticeAbout {
    /// An MCP server that doesn't work, or didn't.
    McpServer(String),
    /// A process a command started that wouldn't end, by its pid and when it started.
    Process { pid: i32, started: u64 },
}

struct KeptNotice {
    level: NoticeLevel,
    text: String,
    /// Its item in the current list, once added.
    item: Option<ItemId>,
}

/// How many item ids each session of a chat's chain gets: a chat's history numbers each earlier session's items in a
/// range of its own below the newer one's (`chat_base`).
pub const CHAT_SESSION_IDS: ItemId = 1 << 32;

/// The first item id of the chain's session at `position` (0 for the first file): every earlier session's items sort
/// before a later one's, and a rotation's divider item takes the last id of the range before the session's.
pub fn chat_base(position: usize) -> ItemId {
    (position as ItemId + 1) * CHAT_SESSION_IDS
}

/// The first image id of a rebuild of a chat's earlier file whose range starts at `base`: the range's upper half. While
/// the file was live, its view numbered images from `base` and gave ids to images that never reached the file (a queued
/// message's, a tool result's first copy), so a rebuild numbering from `base` would reuse an id an app already loaded
/// another image under. The halves keep the two apart.
pub fn chat_file_images(base: ItemId) -> ImageId {
    base + CHAT_SESSION_IDS / 2
}

impl View {
    pub fn new(key: u64) -> Self {
        Self::with_id(key, ViewId::next())
    }

    /// A chat session's view: its items are numbered from `base` (`chat_base` of its file's place in the chain), so a
    /// chat's history can put the chain's earlier sessions before them.
    pub fn numbered_from(key: u64, base: ItemId) -> Self {
        let mut view = Self::new(key);
        view.first_id = base;
        view.next_id = base;
        view.next_image = base;
        view.conversation = Conversation::Chat;
        view
    }

    /// The next conversation's items (after a chat's rotation) are numbered from `base`: set before pi switches, so the
    /// rebuild that follows numbers from it. The current items keep theirs until then.
    pub fn number_next_from(&mut self, base: ItemId) {
        self.first_id = base;
    }

    fn with_id(key: u64, id: ViewId) -> Self {
        Self {
            key,
            id,
            items: Vec::new(),
            changed: HashMap::new(),
            first_id: 1,
            earlier: false,
            conversation: Conversation::Session,
            next_id: 1,
            tools: HashMap::new(),
            outputs: HashMap::new(),
            images: HashMap::new(),
            next_image: 1,
            streaming: None,
            seq: 0,
            reset_seq: 0,
            pending_reset: None,
            session_name: None,
            providers: Vec::new(),
            model: None,
            thinking_level: None,
            queue: MessageQueue::default(),
            waiting_messages: Vec::new(),
            state: None,
            startup_notice: None,
            kept_notices: BTreeMap::new(),
            verbs: Verbs::default(),
            run: Run::Idle,
            seen_users: Vec::new(),
            arrivals: Arrivals::default(),
            closing: Closing::default(),
            ended: None,
            run_lines: Vec::new(),
            held_lines: Vec::new(),
            compactions: Compactions::default(),
            clock: wall_clock,
        }
    }

    /// The run that settled since this was last asked.
    pub fn take_ended(&mut self) -> Option<EndedRun> {
        self.ended.take()
    }

    /// The pairs the next runs' verbs are picked from.
    pub fn set_verbs(&mut self, verbs: Verbs) {
        self.verbs = verbs;
    }

    /// The conversation was replaced (switch, new session, fork, clone): what this view saw of the old one goes, so it
    /// never lands in another conversation, or a copy of this one.
    pub fn forget_conversation(&mut self) {
        self.seen_users.clear();
        self.arrivals.clear();
        self.run_lines.clear();
        self.held_lines.clear();
        self.compactions.forget_conversation();
    }

    // ----- Reading -----

    #[cfg(test)]
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Where the view is now, as a client's copy names it: a `session.send` reply's point.
    pub fn point(&self) -> Value {
        json!({"view": self.id, "seq": self.seq})
    }

    /// Native clients' sends on their way into the view. A change shows once the state is published.
    pub fn arrivals_mut(&mut self) -> &mut Arrivals {
        &mut self.arrivals
    }

    /// The queue extension added a message: queued with `text`, tagged with the send it was when one matches.
    pub fn add_queued(&mut self, lane: Lane, text: String, images: Vec<super::queue::QueuedImage>) {
        let message_id = self.arrivals.queued_landed(&text);
        self.queue.add(lane, text, images, message_id);
    }

    /// The first user message's text, shortened: the session's title in lists.
    /// pi's session name, when one is set.
    pub fn session_name(&self) -> Option<&str> {
        self.session_name.as_deref()
    }

    /// Unix milliseconds of the conversation's newest message (pi's `timestamp` on user, assistant, and passed-through
    /// messages): when it last moved, whatever the daemon or pi did since.
    pub fn last_message_at(&self) -> Option<u64> {
        self.items.iter().rev().find_map(|item| match item {
            Item::User { timestamp, .. }
            | Item::Assistant { timestamp, .. }
            | Item::Other { timestamp, .. }
            | Item::AgentMessage { timestamp, .. } => timestamp.and_then(|t| u64::try_from(t).ok()),
            Item::Tool { .. }
            | Item::Summary { .. }
            | Item::Notice { .. }
            | Item::Run { .. }
            | Item::Rotation { .. }
            | Item::CarryOver { .. } => None,
        })
    }

    pub fn title(&self) -> Option<String> {
        self.session_name.clone().or_else(|| {
            self.items.iter().find_map(|item| match item {
                Item::User { content, .. } => {
                    let line = MessageText::read(&text_of(content)).first_line()?;
                    Some(shorten(&line, 80))
                }
                Item::Assistant { .. }
                | Item::Tool { .. }
                | Item::Summary { .. }
                | Item::Notice { .. }
                | Item::Run { .. }
                | Item::Other { .. }
                | Item::Rotation { .. }
                | Item::CarryOver { .. }
                | Item::AgentMessage { .. } => None,
            })
        })
    }

    /// The newest `limit` entries' items. `has_more` counts a chat's earlier sessions too (`set_earlier`).
    pub fn snapshot(&self, limit: usize) -> Value {
        let start = self.window_start(self.items.len(), limit);
        json!({
            "type": "snapshot",
            "session": self.key,
            "view": self.id,
            "seq": self.seq,
            "items": &self.items[start..],
            "has_more": start > 0 || self.earlier,
            // Where an older page starts when this one has no items (a chat's new session before its first message).
            "first_id": self.first_id,
            "state": self.state,
        })
    }

    /// Whether a chat's earlier sessions have history before this view's items: a snapshot says there's more then.
    /// Returns whether it changed: a watcher's snapshot said otherwise, so it needs a new one.
    pub fn set_earlier(&mut self, earlier: bool) -> bool {
        let changed = self.earlier != earlier;
        self.earlier = earlier;
        changed
    }

    /// The items of the newest `limit` entries before item `before`. A `before` inside a run counts the rest of the run as
    /// one entry.
    pub fn conversation_history(&self, before: ItemId, limit: usize) -> Value {
        let end = self
            .items
            .iter()
            .position(|i| i.id() >= before)
            .unwrap_or(self.items.len());
        let start = self.window_start(end, limit);
        json!({
            "type": "conversation_history",
            "session": self.key,
            "items": &self.items[start..end],
            "has_more": start > 0,
        })
    }

    fn window_start(&self, end: usize, limit: usize) -> usize {
        entries::window_start(&self.items, end, limit.clamp(1, MAX_WINDOW), MAX_ITEMS)
    }

    /// The messages that are searched (`crate::search`), oldest first.
    pub fn messages(&self) -> Vec<Message> {
        self.items
            .iter()
            .filter_map(|item| {
                let (role, timestamp, content) = match item {
                    Item::User { timestamp, content, .. } => (search::Role::User, timestamp, search::texts(content)),
                    Item::Assistant { timestamp, content, .. } => {
                        (search::Role::Agent, timestamp, search::blocks_texts(content))
                    }
                    Item::Tool { .. }
                    | Item::Summary { .. }
                    | Item::Notice { .. }
                    | Item::Run { .. }
                    | Item::Other { .. }
                    | Item::Rotation { .. }
                    | Item::CarryOver { .. }
                    | Item::AgentMessage { .. } => return None,
                };
                Some(Message {
                    item: item.id(),
                    message: search::MessageRef {
                        role,
                        at: (*timestamp)?,
                    },
                    content: content.into_iter().map(str::to_string).collect(),
                })
            })
            .collect()
    }

    /// The conversation of a pi file no pi runs (a stopped session's), numbered as its session's view would be, for
    /// reading only. `None` when it can't be read.
    pub fn stopped(key: u64, file: &std::path::Path, numbering: super::Numbering) -> Option<View> {
        let (_, modified) = search::index::stamp(file)?;
        let (conversation, first_id, earlier) = match numbering {
            super::Numbering::Session => (Conversation::Session, 1, false),
            super::Numbering::Chat { base, earlier } => (Conversation::Chat, base, earlier),
        };
        let mut view = Self::of_file(key, file, conversation, first_id)?;
        view.id = ViewId::of_file(modified);
        view.earlier = earlier;
        Some(view)
    }

    /// The view of a chat whose next session has no file yet: no items, and whether there's earlier history.
    pub fn unwritten(key: u64, numbering: super::Numbering) -> View {
        match numbering {
            super::Numbering::Session => View::new(key),
            super::Numbering::Chat { base, earlier } => {
                let mut view = View::numbered_from(key, base);
                view.earlier = earlier;
                view
            }
        }
    }

    /// The items of a chat's earlier file, as a rebuild from its entries makes them, numbered from `first_id`: the file's
    /// lines are the entries `get_entries` returns, its header aside. None when it can't be read.
    pub fn file_items(key: u64, file: &std::path::Path, first_id: ItemId) -> Value {
        match Self::of_file(key, file, Conversation::Chat, first_id) {
            Some(view) => json!(view.items),
            None => json!([]),
        }
    }

    /// The searched messages of a chat's earlier file, by the ids `file_items` gives their items.
    pub fn file_messages(key: u64, file: &std::path::Path, first_id: ItemId) -> Vec<Message> {
        Self::of_file(key, file, Conversation::Chat, first_id).map_or_else(Vec::new, |view| view.messages())
    }

    /// An image of a chat's earlier file, by the id `file_items` gave it.
    pub fn file_image(key: u64, file: &std::path::Path, first_id: ItemId, image: ImageId) -> Option<Image> {
        Self::of_file(key, file, Conversation::Chat, first_id)?
            .images
            .remove(&image)
    }

    /// A pi file's conversation rebuilt from its entries: items numbered from `first_id`, images from
    /// `chat_file_images(first_id)`. `None` when it can't be read.
    fn of_file(key: u64, file: &std::path::Path, conversation: Conversation, first_id: ItemId) -> Option<View> {
        use std::io::BufRead;
        let opened = std::fs::File::open(file).ok()?;
        let entries: Vec<Value> = std::io::BufReader::new(opened)
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str::<Value>(&line).ok())
            .filter(|entry| entry.get("type").and_then(Value::as_str) != Some("session"))
            .collect();
        let leaf = entries.iter().rev().find_map(|e| e.get("id").cloned());
        let mut data = Map::new();
        data.insert("entries".into(), Value::Array(entries));
        data.insert("leafId".into(), leaf.unwrap_or(Value::Null));
        let mut view = View::numbered_from(key, first_id);
        view.conversation = conversation;
        view.next_image = chat_file_images(first_id);
        view.begin_reset();
        view.finish_reset(&data, &[]);
        Some(view)
    }

    pub fn tool_output(&self, call_id: &str) -> Option<&Value> {
        self.outputs.get(call_id)
    }

    /// An `edit` or `write` call's change, and where its file's earlier version is: the file now, unless the call made
    /// the change. `None` for an unknown call or any other tool.
    pub fn file_change(&self, call_id: &str) -> Option<(FileChange, Before)> {
        let id = self.tools.get(call_id)?;
        let Some(Item::Tool { name, args, status, .. }) = self.items.iter().rev().find(|i| i.id() == *id) else {
            return None;
        };
        let before = match status {
            ToolStatus::Done => Before::Applied,
            ToolStatus::Pending
            | ToolStatus::Running
            | ToolStatus::Error
            | ToolStatus::Rejected
            | ToolStatus::Aborted => Before::InFile,
        };
        Some((FileChange::of_call(name, args)?, before))
    }

    /// An image of the conversation, or of a queued message.
    pub fn image(&self, id: ImageId) -> Option<Image> {
        if let Some(image) = self.images.get(&id) {
            return Some(image.clone());
        }
        self.queue.image(id).map(|i| Image {
            mime_type: Some(i.mime_type.clone()),
            data: i.data.clone(),
        })
    }

    /// The messages held until pi's boundaries. A change to them shows once the state is published.
    pub fn queue_mut(&mut self) -> &mut MessageQueue {
        &mut self.queue
    }

    /// Other agents' messages waiting for this pi, as last set.
    pub fn waiting_messages(&self) -> &[super::WaitingMessage] {
        &self.waiting_messages
    }

    /// Other agents' messages waiting for this pi. A change shows once the state is published.
    pub fn set_waiting_messages(&mut self, waiting: Vec<super::WaitingMessage>) {
        self.waiting_messages = waiting;
    }

    /// A new id for an image served with `session.image` (a queued message's).
    pub fn next_image_id(&mut self) -> ImageId {
        let id = self.next_image;
        self.next_image += 1;
        id
    }

    /// The prompt box is sent (`MessageQueue::send`): images new in an edited message get ids this view serves them under.
    pub fn send_queued(&mut self, content: super::queue::BoxContent) -> super::queue::Sent {
        let next_image = &mut self.next_image;
        self.queue.send(content, || {
            let id = *next_image;
            *next_image += 1;
            id
        })
    }

    /// What a client that has view `view` up to `seq` needs to be current: the items changed after `seq` in their final
    /// form, in list order, and the current state, in one line; or a snapshot, when its copy is of another view, ahead
    /// of this one, from before a reset, or more items changed than a window holds.
    pub fn catch_up(&self, view: ViewId, seq: u64) -> CatchUp {
        if view != self.id {
            return CatchUp::Snapshot(SnapshotReason::OtherView);
        }
        if seq > self.seq {
            return CatchUp::Snapshot(SnapshotReason::Ahead);
        }
        if seq < self.reset_seq {
            return CatchUp::Snapshot(SnapshotReason::ResetSince);
        }
        let changed: Vec<&Item> = self
            .items
            .iter()
            .filter(|item| self.changed.get(&item.id()).is_some_and(|&at| at > seq))
            .collect();
        if changed.len() > MAX_ITEMS {
            return CatchUp::Snapshot(SnapshotReason::TooMany);
        }
        let line = json!({
            "type": "catch_up",
            "session": self.key,
            "view": self.id,
            "seq": self.seq,
            "items": changed,
            "state": self.state,
        });
        CatchUp::Items(line.to_string().into())
    }

    // ----- Changing -----

    /// Numbers `change` and serializes it once for every watcher. The item it touches records the change's `seq`, for
    /// catching clients up.
    pub fn commit(&mut self, change: Change) -> Committed {
        self.seq += 1;
        let reset = match &change {
            Change::Append { item } | Change::Replace { item } => {
                self.changed.insert(item.id(), self.seq);
                false
            }
            Change::Delta { item, .. } => {
                self.changed.insert(*item, self.seq);
                false
            }
            Change::State { .. } => false,
            Change::Reset => {
                // The list was rebuilt: a client from before needs a snapshot, which has every item.
                self.reset_seq = self.seq;
                self.changed.clear();
                true
            }
        };
        let line: Arc<str> = json!({"type": "change", "session": self.key, "seq": self.seq, "change": change})
            .to_string()
            .into();
        Committed { line, reset }
    }

    /// The state to publish, when it changed.
    pub fn publish_state(&mut self, input: StateInput) -> Option<Change> {
        let state = ViewState {
            status: input.status,
            workspace: input.workspace,
            runtime: input.runtime,
            session_id: input.session_id,
            session_file: input.session_file,
            session_name: self.session_name.clone(),
            title: self.title(),
            model: self.model.clone(),
            thinking_level: self.thinking_level,
            queue: self.queue.state(input.working),
            messages: self.waiting_messages.clone(),
            question: input.question.map(Box::new),
            arriving: self.arrivals.ids(),
            run: self.run.active_verb().map(|verb| ActiveRun {
                verb: verb.to_string(),
                doing: match input.paused_for_edit {
                    true => Some(RunActivity::PausedForEdit),
                    false => self.run_activity(),
                },
            }),
            compaction: self.compactions.running().cloned(),
        };
        if self.state.as_ref() == Some(&state) {
            return None;
        }
        self.state = Some(state.clone());
        Some(Change::State { state })
    }

    /// What the run is doing now: the newest call pending or running, else the streaming message's newest block
    /// (thinking, or text); nothing between them. Looks back from the end only as far as the last user message.
    pub fn run_activity(&self) -> Option<RunActivity> {
        for item in self.items.iter().rev() {
            match item {
                Item::Tool { name, status, .. } => match status {
                    ToolStatus::Pending | ToolStatus::Running => {
                        return Some(RunActivity::Tool { name: name.clone() });
                    }
                    ToolStatus::Done | ToolStatus::Error | ToolStatus::Rejected | ToolStatus::Aborted => {}
                },
                Item::Assistant {
                    id, content, streaming, ..
                } => {
                    if !*streaming || self.streaming != Some(*id) {
                        return None;
                    }
                    let newest = content.iter().rev().find(|block| block.is_object())?;
                    return match newest.get("type").and_then(Value::as_str) {
                        Some("thinking") => Some(RunActivity::Thinking),
                        Some("text") => Some(RunActivity::Writing),
                        Some(_) | None => None,
                    };
                }
                // A batch of agent messages starts a turn as a user message does.
                Item::User { .. } | Item::Rotation { .. } | Item::AgentMessage { .. } => return None,
                Item::Summary { .. }
                | Item::Notice { .. }
                | Item::Run { .. }
                | Item::Other { .. }
                | Item::CarryOver { .. } => {}
            }
        }
        None
    }

    /// Private startup status, including names that aren't in pi's authenticated model list.
    pub(super) fn set_providers(&mut self, providers: Vec<String>) {
        self.providers = providers;
    }

    /// The provider of the session's current model, once pi said it.
    pub fn provider(&self) -> Option<&str> {
        self.model.as_ref().map(|model| model.provider.as_str())
    }

    /// The model and thinking level pi runs with, once its `get_state` said them; the level follows
    /// `thinking_level_changed` too.
    pub fn session_model(&self) -> Option<crate::pi::models::SessionModel> {
        let model = self.model.as_ref()?;
        Some(crate::pi::models::SessionModel {
            model: crate::pi::models::ModelRef::new(&model.provider, &model.id),
            thinking: self.thinking_level?,
        })
    }

    /// When the active run started (Unix ms).
    pub fn run_started_at(&self) -> Option<u64> {
        self.run.started_at()
    }

    /// From a `get_state` response.
    pub fn on_state_data(&mut self, data: &Map<String, Value>) {
        self.session_name = str_field(data, "sessionName");
        self.thinking_level =
            str_field(data, "thinkingLevel").and_then(|l| crate::pi::models::ThinkingLevel::parse(&l));
        self.model = data.get("model").and_then(crate::pi::models::ModelOption::from_pi);
    }

    /// pi's `get_available_models` data as the apps take it, with the session's current model and level as what
    /// it starts with.
    pub fn model_list(&self, data: &Value) -> Value {
        use crate::pi::models::{Defaults, ModelList, ModelOption, ModelRef, ThinkingLevel};
        let models = data
            .get("models")
            .and_then(Value::as_array)
            .map(|models| models.iter().filter_map(ModelOption::from_pi).collect())
            .unwrap_or_default();
        json!(ModelList {
            providers: self.providers.clone(),
            profiles: Default::default(),
            models,
            default: Defaults {
                model: self.model.as_ref().map(|m| ModelRef {
                    provider: m.provider.clone(),
                    id: m.id.clone(),
                }),
                thinking: self.thinking_level.unwrap_or(ThinkingLevel::Off),
            },
            // The daemon's to say (`Daemon::session_models`).
            chat_default: None,
        })
    }

    /// Sets the startup notice (a warning): changed in place when it's in the list, added at the end otherwise, or
    /// after the conversation when a rebuild is in flight.
    pub fn set_startup_notice(&mut self, text: String) -> Vec<Change> {
        let item = self.startup_notice.as_ref().and_then(|n| n.item);
        self.startup_notice = Some(StartupNotice {
            text: text.clone(),
            item,
        });
        if self.pending_reset.is_some() {
            return Vec::new();
        }
        match item {
            Some(id) => {
                if let Some(Item::Notice { text: current, .. }) = self.get_mut(id) {
                    *current = text;
                }
                self.replace(id).into_iter().collect()
            }
            None => self.push_startup_notice().into_iter().collect(),
        }
    }

    /// Adds the startup notice, when there is one, at the end of the list.
    fn push_startup_notice(&mut self) -> Option<Change> {
        let id = self.next();
        let notice = self.startup_notice.as_mut()?;
        notice.item = Some(id);
        let text = notice.text.clone();
        Some(self.push(Item::Notice {
            id,
            level: NoticeLevel::Warning,
            text,
        }))
    }

    /// Sets the MCP servers' notices from all of the session's servers: each changed in place when it's in the list,
    /// added at the end otherwise, or after the conversation when a rebuild is in flight. A server that isn't there
    /// anymore was turned off or removed in its file.
    pub fn set_mcp_servers(&mut self, servers: &[McpServer]) -> Vec<Change> {
        let gone: Vec<McpServer> = self
            .kept_notices
            .keys()
            .filter_map(|about| match about {
                NoticeAbout::McpServer(name) => Some(name),
                NoticeAbout::Process { .. } => None,
            })
            .filter(|name| !servers.iter().any(|server| server.name == **name))
            .map(|name| McpServer {
                name: name.clone(),
                file: None,
                state: McpServerState::Disabled {},
            })
            .collect();
        let mut changes = Vec::new();
        for server in servers.iter().chain(&gone) {
            let about = NoticeAbout::McpServer(server.name.clone());
            let shown = self.kept_notices.contains_key(&about);
            if let Some((level, text)) = mcp_servers::notice(server, shown) {
                changes.extend(self.keep_notice(about, level, text));
            }
        }
        changes
    }

    /// Sets the notices about the session's processes that wouldn't end, from all of them: one that isn't there anymore
    /// is gone. Returns the warnings that weren't shown before, too.
    pub fn set_survivors(&mut self, survivors: &[crate::processes::Survivor]) -> (Vec<Change>, Vec<String>) {
        let about = |s: &crate::processes::Survivor| NoticeAbout::Process {
            pid: s.pid,
            started: s.started,
        };
        let still: Vec<NoticeAbout> = survivors.iter().map(about).collect();
        let gone: Vec<(NoticeAbout, i32)> = self
            .kept_notices
            .keys()
            .filter(|shown| !still.contains(shown))
            .filter_map(|shown| match shown {
                NoticeAbout::McpServer(_) => None,
                NoticeAbout::Process { pid, .. } => Some((shown.clone(), *pid)),
            })
            .collect();
        let (mut changes, mut new) = (Vec::new(), Vec::new());
        for survivor in survivors {
            let text = survivor.warning();
            if !self.kept_notices.contains_key(&about(survivor)) {
                new.push(text.clone());
            }
            changes.extend(self.keep_notice(about(survivor), NoticeLevel::Warning, text));
        }
        for (shown, pid) in gone {
            let text = format!("Process {pid}, which Piton couldn't stop, is gone.");
            changes.extend(self.keep_notice(shown, NoticeLevel::Info, text));
        }
        (changes, new)
    }

    /// The warnings about processes that wouldn't end, for a client that attaches while they stand.
    pub fn survivor_warnings(&self) -> impl Iterator<Item = &str> {
        self.kept_notices.iter().filter_map(|(about, notice)| match about {
            NoticeAbout::McpServer(_) => None,
            NoticeAbout::Process { .. } => match notice.level {
                NoticeLevel::Warning | NoticeLevel::Error => Some(notice.text.as_str()),
                NoticeLevel::Info => None,
            },
        })
    }

    /// Sets the notice about `about`: changed in place when it's in the list, added at the end otherwise, or after the
    /// conversation when a rebuild is in flight. Nothing when it already says this.
    fn keep_notice(&mut self, about: NoticeAbout, level: NoticeLevel, text: String) -> Option<Change> {
        let shown = self.kept_notices.get(&about);
        if shown.is_some_and(|shown| shown.text == text) {
            return None;
        }
        let item = shown.and_then(|shown| shown.item);
        self.kept_notices
            .insert(about.clone(), KeptNotice { level, text, item });
        match self.pending_reset {
            Some(_) => None,
            None => self.show_kept_notice(&about),
        }
    }

    /// Shows a kept notice as it is now: in its item, or in a new one at the end.
    fn show_kept_notice(&mut self, about: &NoticeAbout) -> Option<Change> {
        let notice = self.kept_notices.get(about)?;
        let (level, text) = (notice.level, notice.text.clone());
        match notice.item {
            Some(id) => {
                if let Some(Item::Notice {
                    level: shown_level,
                    text: shown,
                    ..
                }) = self.get_mut(id)
                {
                    *shown_level = level;
                    *shown = text;
                }
                self.replace(id)
            }
            None => {
                let id = self.next();
                self.kept_notices.get_mut(about)?.item = Some(id);
                Some(self.push(Item::Notice { id, level, text }))
            }
        }
    }

    /// After a rebuild: the notices that still warn. What's fine again needs no note in a conversation read anew.
    fn push_kept_notices(&mut self) {
        self.kept_notices.retain(|_, notice| match notice.level {
            NoticeLevel::Warning | NoticeLevel::Error => true,
            NoticeLevel::Info => false,
        });
        for notice in self.kept_notices.values_mut() {
            notice.item = None;
        }
        for about in self.kept_notices.keys().cloned().collect::<Vec<_>>() {
            self.show_kept_notice(&about);
        }
    }

    /// Starts a rebuild: records are held until `finish_reset`.
    pub fn begin_reset(&mut self) {
        if self.pending_reset.is_none() {
            self.pending_reset = Some(Vec::new());
        }
    }

    pub fn reset_pending(&self) -> bool {
        self.pending_reset.is_some()
    }

    /// Gives up a rebuild (the `get_entries` failed): the held records are applied to the current list.
    pub fn cancel_reset(&mut self) -> Vec<Change> {
        let held = self.pending_reset.take().unwrap_or_default();
        let mut changes: Vec<Change> = held
            .into_iter()
            .flat_map(|(kind, record)| self.apply_record(&kind, &record, None))
            .collect();
        for line in std::mem::take(&mut self.held_lines) {
            changes.push(self.push_run_line(line));
        }
        changes
    }

    /// Rebuilds the list from a `get_entries` response. `live` are the records of pi's temporary state now (the
    /// in-progress message, running tools), applied after the persisted entries. Of the records held during the
    /// rebuild, only completions are applied (deduplicated): the in-progress state is covered by `live`.
    pub fn finish_reset(&mut self, data: &Map<String, Value>, live: &[Map<String, Value>]) -> Change {
        let held = self.pending_reset.take().unwrap_or_default();
        // A chat's next conversation numbers from its own base (`number_next_from`); otherwise ids keep rising, so a
        // client never mistakes a rebuilt item for an old one.
        self.next_id = self.next_id.max(self.first_id);
        self.next_image = self.next_image.max(self.first_id);
        self.items.clear();
        self.tools.clear();
        self.outputs.clear();
        self.images.clear();
        self.streaming = None;
        let branch = active_branch(data);
        // A completion held during the rebuild may already be in the entries; each entry absorbs one such record.
        let mut persisted: HashMap<MessageKey, usize> = HashMap::new();
        for message in branch
            .iter()
            .filter_map(|e| e.get("message").and_then(Value::as_object))
        {
            *persisted.entry(MessageKey::of(message)).or_default() += 1;
        }
        // This view's run lines go back where their runs ended: before the first message that came after. A line with no
        // message left from before it (compacted away) is dropped.
        let mut lines = std::mem::take(&mut self.run_lines);
        lines.append(&mut self.held_lines);
        let mut lines = lines.into_iter().peekable();
        let mut earlier = false;
        // A turn this view didn't see settle gets its line rebuilt from pi's timestamps (`PastTurns`).
        let mut turns = PastTurns::default();
        for entry in &branch {
            let message = entry.get("message").and_then(Value::as_object);
            let at = message.and_then(|m| m.get("timestamp")).and_then(Value::as_i64);
            if let Some(at) = at {
                while let Some(line) = lines.next_if(|line| line.ended_at < at) {
                    if earlier {
                        self.push_run_line(line);
                        turns.lined();
                    }
                }
                earlier = true;
            }
            if let (Some(message), Some(at)) = (message, at)
                && let Some(past) = turns.message(message, at)
            {
                self.push_past_line(past);
            }
            self.apply_entry(entry);
        }
        for line in lines.filter(|_| earlier) {
            self.push_run_line(line);
            turns.lined();
        }
        // The last turn, unless pi is still working on it.
        if matches!(self.run, Run::Idle)
            && let Some(past) = turns.finish()
        {
            self.push_past_line(past);
        }
        for (kind, record) in held {
            match kind.as_str() {
                "message_end" => {
                    let key = record.get("message").and_then(Value::as_object).map(MessageKey::of);
                    match key.as_ref().and_then(|k| persisted.get_mut(k)).filter(|n| **n > 0) {
                        Some(n) => *n -= 1,
                        None => {
                            self.apply_record(&kind, &record, None);
                        }
                    }
                }
                "tool_execution_end" => {
                    self.apply_record(&kind, &record, None);
                }
                _ => {}
            }
        }
        // After the conversation, before what pi is doing now.
        self.push_startup_notice();
        self.push_kept_notices();
        for record in live {
            let kind = record
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            self.apply_record(&kind, record, None);
        }
        Change::Reset
    }

    /// Applies one pi event record; returns the changes to send.
    pub fn apply(&mut self, kind: &str, record: &Map<String, Value>) -> Vec<Change> {
        // The run and the queue are followed as records arrive, even while a rebuild holds them: what pi doesn't persist
        // the rebuild puts back.
        let settled = self.follow_run(kind, record);
        self.compactions.follow(kind, record);
        if let Some(held) = &mut self.pending_reset {
            held.push((kind.to_string(), record.clone()));
            self.held_lines.extend(settled);
            return Vec::new();
        }
        self.apply_record(kind, record, settled)
    }

    /// One record into the list. `settled` is the line of a run that this record settled.
    fn apply_record(&mut self, kind: &str, record: &Map<String, Value>, settled: Option<RunLine>) -> Vec<Change> {
        match kind {
            "message_start" => self.on_message_start(record),
            "message_update" => self.on_message_update(record),
            "message_end" => match record.get("message") {
                Some(Value::Object(message)) => self.on_message(message, true),
                Some(_) | None => Vec::new(),
            },
            // A call another tool made (a `codemode` script's): that tool lists it.
            "tool_execution_start" | "tool_execution_update" | "tool_execution_end"
                if record.contains_key("parentToolCallId") =>
            {
                Vec::new()
            }
            "tool_execution_start" => self.on_tool_event(record, ToolProgress::Started((self.clock)())),
            "tool_execution_update" => {
                let partial = record.get("partialResult").cloned();
                self.on_tool_event(record, ToolProgress::Running(partial))
            }
            "tool_execution_end" => {
                let progress = ToolProgress::Finished {
                    result: record.get("result").cloned().unwrap_or(Value::Null),
                    is_error: record.get("isError").and_then(Value::as_bool) == Some(true),
                    timing: ToolTiming::ended(Some((self.clock)()), duration_ms(record)),
                };
                self.on_tool_event(record, progress)
            }
            "queue_update" | "agent_start" => Vec::new(),
            "session_info_changed" => {
                self.session_name = str_field(record, "name");
                Vec::new()
            }
            "thinking_level_changed" => {
                self.thinking_level =
                    str_field(record, "level").and_then(|l| crate::pi::models::ThinkingLevel::parse(&l));
                Vec::new()
            }
            "auto_retry_start" => {
                let text = format!(
                    "Retrying ({}/{}): {}",
                    record.get("attempt").and_then(Value::as_u64).unwrap_or(0),
                    record.get("maxAttempts").and_then(Value::as_u64).unwrap_or(0),
                    one_line(&str_field(record, "errorMessage").unwrap_or_default())
                );
                vec![self.notice(NoticeLevel::Warning, text)]
            }
            "auto_retry_end" => match record.get("success").and_then(Value::as_bool) {
                Some(false) => {
                    let text = format!(
                        "Retries failed: {}",
                        one_line(&str_field(record, "finalError").unwrap_or_default())
                    );
                    vec![self.notice(NoticeLevel::Error, text)]
                }
                Some(true) | None => Vec::new(),
            },
            "compaction_end" => match (
                record.get("aborted").and_then(Value::as_bool),
                str_field(record, "errorMessage"),
            ) {
                // pi's message already says what failed ("Compaction failed: Nothing to compact ...").
                (_, Some(error)) => vec![self.notice(NoticeLevel::Error, one_line(&error))],
                (Some(true), None) => vec![self.notice(NoticeLevel::Info, "Compaction aborted".into())],
                // A successful compaction triggers a rebuild from entries (see the session task).
                (Some(false) | None, None) => Vec::new(),
            },
            // The run line says whether it was aborted.
            "agent_settled" => {
                let mut changes = self.end_streaming();
                if let Some(line) = settled {
                    changes.push(self.push_run_line(line));
                }
                changes
            }
            "extension_error" => {
                let text = format!(
                    "Extension error ({}): {}",
                    str_field(record, "extensionPath").unwrap_or_default(),
                    one_line(&str_field(record, "error").unwrap_or_default())
                );
                vec![self.notice(NoticeLevel::Error, text)]
            }
            _ => Vec::new(),
        }
    }

    // ----- Internals -----

    /// Follows the run and the queue: a run starts, an agent message stops, the queue changes, pi delivers a queued
    /// message. When the run settles with a line, returns it to add (also kept for rebuilds).
    fn follow_run(&mut self, kind: &str, record: &Map<String, Value>) -> Option<RunLine> {
        match kind {
            "agent_start" => {
                self.arrivals.run_started();
                self.run.start(&self.verbs, std::time::Instant::now(), super::now_ms());
            }
            "message_end" => {
                let message = record.get("message").and_then(Value::as_object)?;
                if message.get("role").and_then(Value::as_str) == Some("assistant") {
                    self.run
                        .message_stopped(Stop::of(message.get("stopReason").and_then(Value::as_str)));
                    self.closing = Closing {
                        reply: text_of(message.get("content").unwrap_or(&Value::Null)),
                        error: str_field(message, "errorMessage"),
                    };
                }
            }
            // A message the queue handed pi starts: it's delivered, and says how it was queued.
            "message_start" => {
                let message = record.get("message").and_then(Value::as_object)?;
                if message.get("role").and_then(Value::as_str) != Some("user") {
                    return None;
                }
                let text = self
                    .conversation
                    .typed(&text_of(message.get("content").unwrap_or(&Value::Null)));
                let delivery = self.queue.delivered(&text)?;
                self.seen_users.push(SeenUser {
                    timestamp: message.get("timestamp").and_then(Value::as_i64),
                    text,
                    delivery: Some(delivery),
                    message_id: None,
                });
            }
            "agent_settled" => {
                self.arrivals.settled();
                let aborted = record.get("aborted").and_then(Value::as_bool) == Some(true);
                let closing = std::mem::take(&mut self.closing);
                let settled = self.run.settle(aborted, std::time::Instant::now())?;
                self.ended = Some(EndedRun {
                    outcome: settled.outcome,
                    closing,
                });
                return Some(RunLine {
                    ended_at: i64::try_from(super::now_ms()).unwrap_or(i64::MAX),
                    outcome: settled.outcome,
                    text: settled.line(),
                });
            }
            _ => {}
        }
        None
    }

    /// Adds the line of a run this view didn't see, rebuilt from its turn, with a verb pair picked for it. Not kept: a
    /// rebuild works it out again, the same.
    fn push_past_line(&mut self, turn: PastTurn) {
        let settled = turn.settled(self.verbs.pick_past(turn.started).done);
        let id = self.next();
        self.push(Item::Run {
            id,
            outcome: settled.outcome,
            text: settled.line(),
        });
    }

    /// Adds a run line's item, keeping the line for rebuilds.
    fn push_run_line(&mut self, line: RunLine) -> Change {
        let id = self.next();
        let item = Item::Run {
            id,
            outcome: line.outcome,
            text: line.text.clone(),
        };
        self.run_lines.push(line);
        self.push(item)
    }

    /// What this view saw live of the user message with `timestamp` and `content` (as the user typed it).
    fn seen_user(&self, timestamp: Option<i64>, content: &Value) -> Option<&SeenUser> {
        let text = text_of(content);
        self.seen_users
            .iter()
            .find(|d| d.timestamp == timestamp && d.text == text)
    }

    /// A live user message pi didn't take from the queue: the client's send it was, when one is on its way, kept for
    /// rebuilds.
    fn land_user(&mut self, timestamp: Option<i64>, content: &Value) {
        if self.seen_user(timestamp, content).is_some() {
            return;
        }
        let text = text_of(content);
        if let Some(message_id) = self.arrivals.item_landed(&text) {
            self.seen_users.push(SeenUser {
                timestamp,
                text,
                delivery: None,
                message_id: Some(message_id),
            });
        }
    }

    fn next(&mut self) -> ItemId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Replaces every image block in `value` (pi's `{"type": "image", "data", "mimeType"}`, at any depth) with a
    /// reference, keeping its data for `session.image`.
    fn detach_images(&mut self, value: &mut Value) {
        match value {
            Value::Object(map) => {
                let image = map.get("type").and_then(Value::as_str) == Some("image")
                    && map.get("data").is_some_and(Value::is_string);
                if !image {
                    for nested in map.values_mut() {
                        self.detach_images(nested);
                    }
                    return;
                }
                let Some(Value::String(data)) = map.remove("data") else {
                    return;
                };
                let mime_type = str_field(map, "mimeType");
                let id = self.next_image;
                self.next_image += 1;
                *value = json!({"type": "image", "image": id, "mime_type": mime_type});
                self.images.insert(id, Image { mime_type, data });
            }
            Value::Array(items) => {
                for nested in items {
                    self.detach_images(nested);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }

    fn push(&mut self, item: Item) -> Change {
        self.items.push(item.clone());
        Change::Append { item }
    }

    fn get_mut(&mut self, id: ItemId) -> Option<&mut Item> {
        self.items.iter_mut().rev().find(|i| i.id() == id)
    }

    fn replace(&self, id: ItemId) -> Option<Change> {
        self.items
            .iter()
            .rev()
            .find(|i| i.id() == id)
            .map(|item| Change::Replace { item: item.clone() })
    }

    /// A warning the daemon adds to the conversation (a sandbox block it can't offer, a grant it couldn't save).
    pub fn add_notice(&mut self, text: String) -> Vec<Change> {
        vec![self.notice(NoticeLevel::Warning, text)]
    }

    fn notice(&mut self, level: NoticeLevel, text: String) -> Change {
        let id = self.next();
        self.push(Item::Notice { id, level, text })
    }

    /// A streamed message that never got its `message_end` (pi stopped mid-stream): mark it finished.
    fn end_streaming(&mut self) -> Vec<Change> {
        let Some(id) = self.streaming.take() else {
            return Vec::new();
        };
        if let Some(Item::Assistant { streaming, .. }) = self.get_mut(id) {
            *streaming = false;
        }
        self.replace(id).into_iter().collect()
    }

    fn apply_entry(&mut self, entry: &Map<String, Value>) {
        match entry.get("type").and_then(Value::as_str).unwrap_or_default() {
            "message" => {
                if let Some(Value::Object(message)) = entry.get("message") {
                    self.on_message(message, false);
                }
            }
            "compaction" => {
                let id = self.next();
                let text = str_field(entry, "summary").unwrap_or_default();
                let tokens = self.compactions.tokens(entry);
                self.push(Item::Summary {
                    id,
                    kind: SummaryKind::Compaction { tokens },
                    text,
                });
            }
            "branch_summary" => {
                let id = self.next();
                let text = str_field(entry, "summary").unwrap_or_default();
                self.push(Item::Summary {
                    id,
                    kind: SummaryKind::Branch,
                    text,
                });
            }
            "custom_message"
                if entry.get("display").and_then(Value::as_bool) == Some(true)
                    && let Some(carried) = carry_over(entry) =>
            {
                let id = self.next();
                self.push(Item::CarryOver {
                    id,
                    exchanges: carried.exchanges,
                    ended: carried.ended,
                });
            }
            "custom_message"
                if entry.get("display").and_then(Value::as_bool) == Some(true)
                    && let Some(batch) = agent_messages(entry) =>
            {
                let id = self.next();
                let timestamp = entry_timestamp(entry);
                self.push(Item::AgentMessage {
                    id,
                    messages: batch.messages,
                    timestamp,
                });
            }
            "custom_message" if entry.get("display").and_then(Value::as_bool) == Some(true) => {
                let id = self.next();
                let timestamp = entry_timestamp(entry);
                let mut message = Value::Object(entry.clone());
                self.detach_images(&mut message);
                self.push(Item::Other {
                    id,
                    role: "custom".into(),
                    timestamp,
                    message,
                });
            }
            // Model, thinking-level, label, session info, usage, context edits, custom state: not shown.
            _ => {}
        }
    }

    fn on_message_start(&mut self, record: &Map<String, Value>) -> Vec<Change> {
        let Some(Value::Object(message)) = record.get("message") else {
            return Vec::new();
        };
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            // Other roles are added at their `message_end`, which carries the complete message.
            return Vec::new();
        }
        let timestamp = message.get("timestamp").and_then(Value::as_i64);
        let mut changes = self.end_streaming();
        let id = self.next();
        self.streaming = Some(id);
        changes.push(self.push(Item::Assistant {
            id,
            timestamp,
            content: Vec::new(),
            streaming: true,
            stop_reason: None,
            error: None,
            model: str_field(message, "model"),
        }));
        changes
    }

    fn on_message_update(&mut self, record: &Map<String, Value>) -> Vec<Change> {
        let Some(id) = self.streaming else {
            return Vec::new();
        };
        let Some(Value::Object(event)) = record.get("assistantMessageEvent") else {
            return Vec::new();
        };
        let Some(index) = event.get("contentIndex").and_then(Value::as_u64).map(|i| i as usize) else {
            return Vec::new();
        };
        let kind = event.get("type").and_then(Value::as_str).unwrap_or_default();
        let mut tool_call: Option<Value> = None;
        {
            let Some(Item::Assistant { content, .. }) = self.get_mut(id) else {
                return Vec::new();
            };
            while content.len() <= index {
                content.push(Value::Null);
            }
            match kind {
                "text_start" => content[index] = json!({"type": "text", "text": ""}),
                "thinking_start" => content[index] = json!({"type": "thinking", "thinking": ""}),
                "text_delta" | "thinking_delta" => {
                    let (field, key) = match kind {
                        "text_delta" => (DeltaField::Text, "text"),
                        _ => (DeltaField::Thinking, "thinking"),
                    };
                    let delta = event
                        .get("delta")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    if let Value::Object(block) = &mut content[index] {
                        let current = block.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
                        block.insert(key.into(), Value::String(current + &delta));
                    }
                    return vec![Change::Delta {
                        item: id,
                        index,
                        field,
                        text: delta,
                    }];
                }
                "text_end" | "thinking_end" => {
                    let key = if kind == "text_end" { "text" } else { "thinking" };
                    if let (Some(Value::String(text)), Value::Object(block)) =
                        (event.get("content"), &mut content[index])
                    {
                        block.insert(key.into(), Value::String(text.clone()));
                    }
                }
                "toolcall_start" => {
                    content[index] = json!({
                        "type": "toolCall",
                        "id": event.get("id").cloned().unwrap_or(Value::Null),
                        "name": event.get("toolName").cloned().unwrap_or(Value::Null),
                        "arguments": {},
                    });
                }
                "toolcall_end" => {
                    if let Some(call) = event.get("toolCall") {
                        content[index] = call.clone();
                        tool_call = Some(call.clone());
                    }
                }
                // Argument deltas and provider-level events: the final block replaces them.
                _ => return Vec::new(),
            }
        }
        let mut changes: Vec<Change> = self.replace(id).into_iter().collect();
        if let Some(call) = tool_call {
            changes.extend(self.ensure_tool(&call, Some(id)));
        }
        changes
    }

    /// A complete message: a `message_end` (`live`) or a persisted entry.
    fn on_message(&mut self, message: &Map<String, Value>, live: bool) -> Vec<Change> {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let timestamp = message.get("timestamp").and_then(Value::as_i64);
        let mut message = message.clone();
        for value in message.values_mut() {
            self.detach_images(value);
        }
        let message = &message;
        match role.as_str() {
            "system" => Vec::new(),
            "user" => {
                let id = self.next();
                let content = self
                    .conversation
                    .typed_content(message.get("content").cloned().unwrap_or(Value::Null));
                if live {
                    self.land_user(timestamp, &content);
                }
                let (delivery, message_id) = match self.seen_user(timestamp, &content) {
                    Some(seen) => (seen.delivery, seen.message_id.clone()),
                    None => (None, None),
                };
                vec![self.push(Item::User {
                    id,
                    timestamp,
                    content,
                    delivery,
                    message_id,
                })]
            }
            "assistant" => {
                let content: Vec<Value> = match message.get("content") {
                    Some(Value::Array(blocks)) => blocks.clone(),
                    Some(_) | None => Vec::new(),
                };
                let stop_reason = str_field(message, "stopReason");
                let error = str_field(message, "errorMessage").map(|e| one_line(&e));
                let model = str_field(message, "model");
                let mut changes = Vec::new();
                let id = match self.streaming.filter(|_| live) {
                    Some(id) => {
                        self.streaming = None;
                        if let Some(Item::Assistant {
                            content: c,
                            streaming,
                            stop_reason: s,
                            error: e,
                            model: m,
                            ..
                        }) = self.get_mut(id)
                        {
                            *c = content.clone();
                            *streaming = false;
                            *s = stop_reason;
                            *e = error;
                            *m = model;
                        }
                        changes.extend(self.replace(id));
                        id
                    }
                    None => {
                        let id = self.next();
                        changes.push(self.push(Item::Assistant {
                            id,
                            timestamp,
                            content: content.clone(),
                            streaming: false,
                            stop_reason,
                            error,
                            model,
                        }));
                        id
                    }
                };
                for block in &content {
                    if block.get("type").and_then(Value::as_str) == Some("toolCall") {
                        changes.extend(self.ensure_tool(block, Some(id)));
                    }
                }
                changes
            }
            "toolResult" => {
                let Some(call_id) = str_field(message, "toolCallId") else {
                    return Vec::new();
                };
                // `details` too: a rebuilt `codemode` call keeps its calls, a `read` its line count.
                let mut result = json!({"content": message.get("content").cloned().unwrap_or(Value::Null)});
                if let (Some(details), Value::Object(map)) = (message.get("details"), &mut result) {
                    map.insert("details".into(), details.clone());
                }
                let progress = ToolProgress::Finished {
                    result,
                    is_error: message.get("isError").and_then(Value::as_bool) == Some(true),
                    // The result's `timestamp` is taken when it's made, at the call's end (`docs/pi-findings.md`).
                    timing: ToolTiming::ended(message.get("timestamp").and_then(Value::as_i64), duration_ms(message)),
                };
                let mut changes = Vec::new();
                if !self.tools.contains_key(&call_id) {
                    let call = json!({"id": call_id, "name": str_field(message, "toolName"), "arguments": {}});
                    changes.extend(self.ensure_tool(&call, None));
                }
                changes.extend(self.set_tool(&call_id, progress));
                changes
            }
            "compactionSummary" | "branchSummary" => {
                let id = self.next();
                let kind = if role == "compactionSummary" {
                    SummaryKind::Compaction {
                        tokens: self.compactions.tokens(message),
                    }
                } else {
                    SummaryKind::Branch
                };
                vec![self.push(Item::Summary {
                    id,
                    kind,
                    text: str_field(message, "summary").unwrap_or_default(),
                })]
            }
            "custom" if message.get("display").and_then(Value::as_bool) != Some(true) => Vec::new(),
            "custom" if let Some(carried) = carry_over(message) => {
                let id = self.next();
                vec![self.push(Item::CarryOver {
                    id,
                    exchanges: carried.exchanges,
                    ended: carried.ended,
                })]
            }
            "custom" if let Some(batch) = agent_messages(message) => {
                let id = self.next();
                vec![self.push(Item::AgentMessage {
                    id,
                    messages: batch.messages,
                    timestamp,
                })]
            }
            _ => {
                let id = self.next();
                vec![self.push(Item::Other {
                    id,
                    role,
                    timestamp,
                    message: Value::Object(message.clone()),
                })]
            }
        }
    }

    /// Adds the tool item for a `toolCall` block if it isn't in the list yet.
    fn ensure_tool(&mut self, call: &Value, message: Option<ItemId>) -> Vec<Change> {
        let Some(call_id) = call.get("id").and_then(Value::as_str).map(str::to_string) else {
            return Vec::new();
        };
        if let Some(&existing) = self.tools.get(&call_id) {
            // Learned the arguments or the message later (a call first seen from its execution events).
            let args = call.get("arguments").cloned();
            let result = self.outputs.get(&call_id).cloned();
            if let Some(Item::Tool {
                name,
                args: a,
                kind,
                view,
                actions,
                status,
                message: m,
                ..
            }) = self.get_mut(existing)
            {
                if let Some(args) = args.filter(|a| a.as_object().is_some_and(|o| !o.is_empty())) {
                    *a = args;
                    // Its kind again, from the arguments now known, with what its result gave it.
                    **kind = ToolKind::of(name, a);
                    if let Some(result) = &result {
                        kind.with_result(a, result, *status);
                    }
                    *actions = ToolAction::all(name, kind, view.as_deref());
                }
                if m.is_none() {
                    *m = message;
                }
            }
            return self.replace(existing).into_iter().collect();
        }
        let id = self.next();
        self.tools.insert(call_id.clone(), id);
        let name = call.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
        let args = call.get("arguments").cloned().unwrap_or(Value::Null);
        let kind = ToolKind::of(&name, &args);
        vec![self.push(Item::Tool {
            id,
            call_id,
            message,
            actions: ToolAction::all(&name, &kind, None),
            kind: Box::new(kind),
            view: None,
            name,
            args,
            status: ToolStatus::Pending,
            preview: None,
            truncated: false,
            timing: ToolTiming::default(),
            summary: None,
        })]
    }

    fn on_tool_event(&mut self, record: &Map<String, Value>, progress: ToolProgress) -> Vec<Change> {
        let Some(call_id) = str_field(record, "toolCallId") else {
            return Vec::new();
        };
        let mut changes = Vec::new();
        if !self.tools.contains_key(&call_id) {
            let call = json!({
                "id": call_id,
                "name": record.get("toolName").cloned().unwrap_or(Value::Null),
                "arguments": record.get("args").cloned().unwrap_or(Value::Null),
            });
            changes.extend(self.ensure_tool(&call, self.streaming));
        }
        changes.extend(self.set_tool(&call_id, progress));
        changes
    }

    fn set_tool(&mut self, call_id: &str, progress: ToolProgress) -> Vec<Change> {
        let Some(&id) = self.tools.get(call_id) else {
            return Vec::new();
        };
        // The status, the result (partial or final), the preview's text (a final result's without its status prefix),
        // and what the event says of when it ran.
        let (status, result, preview, timing) = match progress {
            ToolProgress::Started(at) => (
                ToolStatus::Running,
                None,
                None,
                Some(ToolTiming {
                    started_at: Some(at),
                    duration_ms: None,
                }),
            ),
            ToolProgress::Running(partial) => {
                let preview = partial.as_ref().map(|r| {
                    let content = r.get("content").unwrap_or(r);
                    tool_call::preview(&tool_call::text_of(content), tool_call::has_image(content))
                });
                (ToolStatus::Running, partial, preview, None)
            }
            ToolProgress::Finished {
                mut result,
                is_error,
                timing,
            } => {
                let content = result.get("content").unwrap_or(&result);
                let text = tool_call::text_of(content);
                let (outcome, shown) = tool_call::finished(&text, is_error);
                let preview = tool_call::preview(shown, tool_call::has_image(content));
                self.detach_images(&mut result);
                (outcome.into(), Some(result), Some(preview), Some(timing))
            }
        };
        if let Some(result) = &result
            && Self::finished(status)
        {
            let result = result.clone();
            // `tool_execution_end` and the `toolResult` message both carry the result: keep one copy of its images.
            if let Some(old) = self.outputs.insert(call_id.to_string(), result) {
                let mut stale = Vec::new();
                image_refs(&old, &mut stale);
                for id in stale {
                    self.images.remove(&id);
                }
            }
        }
        if let Some(Item::Tool {
            args,
            kind,
            view,
            status: s,
            preview: p,
            truncated: t,
            timing: when,
            summary,
            actions,
            name,
            ..
        }) = self.get_mut(id)
        {
            // A finished tool stays finished: late `running` updates from a rebuild don't move it back.
            if !(Self::finished(*s) && !Self::finished(status)) {
                *s = status;
            }
            // What's known of when it ran is kept: the live start, then the end's duration (from the event, or the
            // persisted result in a rebuild), whichever says it first.
            if let Some(timing) = timing {
                when.started_at = when.started_at.or(timing.started_at);
                when.duration_ms = when.duration_ms.or(timing.duration_ms);
            }
            if let Some(result) = &result {
                kind.with_result(args, result, *s);
                // A view the result declares; a later result without one keeps it.
                if let Some(declared) = ToolView::of(result.get("details")) {
                    *view = Some(Box::new(declared));
                }
                // What it did, now its result says more (a script's calls, a review's signoff).
                *actions = ToolAction::all(name, kind, view.as_deref());
                // As a view: a later result that says less (the persisted copy after the event's) keeps it.
                if Self::finished(*s)
                    && let Some(said) = tool_call::summary(name, kind, args, result)
                {
                    *summary = Some(said);
                }
            }
            if let Some((text, truncated)) = preview {
                *p = Some(text);
                *t = truncated;
            }
        }
        self.replace(id).into_iter().collect()
    }

    fn finished(status: ToolStatus) -> bool {
        match status {
            ToolStatus::Done | ToolStatus::Error | ToolStatus::Rejected | ToolStatus::Aborted => true,
            ToolStatus::Pending | ToolStatus::Running => false,
        }
    }
}

/// What identifies a message across pi's event stream and its persisted entries. Not the timestamp alone: messages queued
/// together (follow-ups, parallel tool results) share a millisecond.
#[derive(PartialEq, Eq, Hash)]
struct MessageKey {
    role: Option<String>,
    timestamp: Option<i64>,
    tool_call: Option<String>,
    content: String,
}

impl MessageKey {
    fn of(message: &Map<String, Value>) -> Self {
        Self {
            role: str_field(message, "role"),
            timestamp: message.get("timestamp").and_then(Value::as_i64),
            tool_call: str_field(message, "toolCallId"),
            content: message.get("content").map(Value::to_string).unwrap_or_default(),
        }
    }
}

/// The entries on the active branch, root first: follow `parentId` from `leafId`.
fn active_branch(data: &Map<String, Value>) -> Vec<Map<String, Value>> {
    let entries: Vec<&Map<String, Value>> = match data.get("entries") {
        Some(Value::Array(entries)) => entries.iter().filter_map(Value::as_object).collect(),
        Some(_) | None => return Vec::new(),
    };
    let by_id: HashMap<&str, &Map<String, Value>> = entries
        .iter()
        .filter_map(|e| e.get("id").and_then(Value::as_str).map(|id| (id, *e)))
        .collect();
    let mut branch = Vec::new();
    let mut cursor = data.get("leafId").and_then(Value::as_str);
    let mut guard = 0;
    while let Some(id) = cursor {
        let Some(entry) = by_id.get(id) else { break };
        branch.push((*entry).clone());
        cursor = entry.get("parentId").and_then(Value::as_str);
        guard += 1;
        if guard > entries.len() {
            break;
        }
    }
    branch.reverse();
    branch
}

/// The ids of the image references in `value`, at any depth.
fn image_refs(value: &Value, out: &mut Vec<ImageId>) {
    match value {
        Value::Object(map) => match (
            map.get("type").and_then(Value::as_str),
            map.get("image").and_then(Value::as_u64),
        ) {
            (Some("image"), Some(id)) => out.push(id),
            (Some(_) | None, Some(_) | None) => map.values().for_each(|v| image_refs(v, out)),
        },
        Value::Array(items) => items.iter().for_each(|v| image_refs(v, out)),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

use tool_call::text_of;

fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max).collect();
    format!("{}…", cut.trim_end())
}

fn str_field(map: &Map<String, Value>, key: &str) -> Option<String> {
    map.get(key).and_then(Value::as_str).map(str::to_string)
}

/// An error pi or a provider reported, as one line: its line breaks and the whitespace around them are one space, so an
/// upstream message that ends in a newline inside its wrapper reads "failed)", not "failed" then ")" on its own line.
/// The space before a closing bracket and after an opening one goes.
fn one_line(text: &str) -> String {
    let joined = text
        .trim()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    joined
        .replace(" )", ")")
        .replace(" ]", "]")
        .replace("( ", "(")
        .replace("[ ", "[")
}

fn entry_timestamp(entry: &Map<String, Value>) -> Option<i64> {
    entry.get("timestamp").and_then(Value::as_i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(v: Value) -> (String, Map<String, Value>) {
        let map = v.as_object().unwrap().clone();
        (map["type"].as_str().unwrap().to_string(), map)
    }

    fn apply_all(view: &mut View, records: Vec<Value>) -> Vec<Change> {
        records
            .into_iter()
            .flat_map(|r| {
                let (k, m) = rec(r);
                view.apply(&k, &m)
            })
            .collect()
    }

    fn entries(list: Vec<Value>) -> Map<String, Value> {
        let leaf = list.last().and_then(|e| e["id"].as_str()).map(str::to_string);
        json!({"entries": list, "leafId": leaf}).as_object().unwrap().clone()
    }

    /// A tool-using turn from pi 1.3.0's event stream (shape from docs/pi-findings.md).
    fn tool_turn() -> Vec<Value> {
        vec![
            json!({"type":"message_start","message":{"role":"system","content":"","timestamp":1}}),
            json!({"type":"message_end","message":{"role":"system","content":"","timestamp":1}}),
            json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":"run it"}],"timestamp":2}}),
            json!({"type":"message_end","message":{"role":"user","content":[{"type":"text","text":"run it"}],"timestamp":2}}),
            json!({"type":"message_start","message":{"role":"assistant","content":[],"timestamp":3,"model":"m"}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"text_start","contentIndex":0}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"Run"}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"ning"}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_start","contentIndex":1,"id":"c1","toolName":"bash"}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_end","contentIndex":1,"toolCall":{"type":"toolCall","id":"c1","name":"bash","arguments":{"command":"ls"}}}}),
            json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"Running"},{"type":"toolCall","id":"c1","name":"bash","arguments":{"command":"ls"}}],"timestamp":3,"stopReason":"toolUse"}}),
            json!({"type":"tool_execution_start","toolCallId":"c1","toolName":"bash","args":{"command":"ls"}}),
            json!({"type":"tool_execution_update","toolCallId":"c1","toolName":"bash","args":{},"partialResult":{"content":[{"type":"text","text":"a"}]}}),
            json!({"type":"tool_execution_end","toolCallId":"c1","toolName":"bash","result":{"content":[{"type":"text","text":"a\nb"}]},"isError":false}),
            json!({"type":"message_start","message":{"role":"toolResult","toolCallId":"c1","content":[{"type":"text","text":"a\nb"}],"timestamp":4}}),
            json!({"type":"message_end","message":{"role":"toolResult","toolCallId":"c1","toolName":"bash","content":[{"type":"text","text":"a\nb"}],"isError":false,"timestamp":4}}),
            json!({"type":"agent_settled","aborted":false}),
        ]
    }

    #[test]
    fn live_turn_builds_user_assistant_tool() {
        let mut view = View::new(1);
        let changes = apply_all(&mut view, tool_turn());
        assert!(
            changes
                .iter()
                .any(|c| matches!(c, Change::Delta { text, .. } if text == "ning"))
        );
        let snap = view.snapshot(50);
        let items = snap["items"].as_array().unwrap();
        let kinds: Vec<&str> = items.iter().map(|i| i["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["user", "assistant", "tool"]);
        assert_eq!(items[1]["streaming"], false);
        assert_eq!(items[1]["content"][0]["text"], "Running");
        assert_eq!(items[2]["call_id"], "c1");
        assert_eq!(items[2]["message"], items[1]["id"]);
        assert_eq!(items[2]["status"], "done");
        assert_eq!(items[2]["preview"], "a\nb");
        assert_eq!(items[2]["kind"]["command"], "ls");
        assert_eq!(view.tool_output("c1").unwrap()["content"][0]["text"], "a\nb");
        assert_eq!(view.title().as_deref(), Some("run it"));
        // The newest message's time: the assistant's (the tool result is a tool item, which carries none).
        assert_eq!(view.last_message_at(), Some(3));
    }

    /// A call's time: live, its start as the view saw it and its duration from the end event; rebuilt from entries, the
    /// persisted result's end less its duration; unknown without a duration. And its result in a few words.
    #[test]
    fn tool_items_carry_their_timing_and_summary() {
        let mut view = View::new(1);
        view.clock = || 1_000;
        let mut turn = tool_turn();
        turn[12] = json!({"type":"tool_execution_end","toolCallId":"c1","toolName":"bash","result":{"content":[{"type":"text","text":"a\nCommand exited with code 2"}]},"isError":true,"durationMs":1834.6});
        apply_all(&mut view, turn);
        let tool = &view.snapshot(50)["items"][2];
        assert_eq!(tool["started_at"], 1_000, "seen live");
        assert_eq!(tool["duration_ms"], 1_835);
        assert_eq!(tool["summary"], "exit 2");

        let msg =
            |id: &str, parent: Option<&str>, m: Value| json!({"type":"message","id":id,"parentId":parent,"message":m});
        let data = entries(vec![
            msg(
                "e1",
                None,
                json!({"role":"assistant","content":[
                    {"type":"toolCall","id":"r","name":"read","arguments":{"path":"a.rs"}},
                    {"type":"toolCall","id":"e","name":"edit","arguments":{"path":"a.rs","edits":[{"oldText":"a\nb\n","newText":"a\nc\nd\n"}]}},
                    {"type":"toolCall","id":"o","name":"web","arguments":{"url":"u"}}],"timestamp":1}),
            ),
            msg(
                "e2",
                Some("e1"),
                json!({"role":"toolResult","toolCallId":"r","toolName":"read","content":[{"type":"text","text":"1\n2\n3"}],"isError":false,"durationMs":40,"timestamp":5_000}),
            ),
            msg(
                "e3",
                Some("e2"),
                json!({"role":"toolResult","toolCallId":"e","toolName":"edit","content":[{"type":"text","text":"ok"}],"isError":false,"durationMs":7,"timestamp":5_100}),
            ),
            msg(
                "e4",
                Some("e3"),
                json!({"role":"toolResult","toolCallId":"o","toolName":"web","content":[{"type":"text","text":"page"}],"isError":false,"timestamp":5_200}),
            ),
        ]);
        let mut view = View::new(1);
        view.begin_reset();
        view.finish_reset(&data, &[]);
        let snap = view.snapshot(50);
        let items = snap["items"].as_array().unwrap();
        let tools: Vec<&Value> = items.iter().filter(|i| i["type"] == "tool").collect();
        assert_eq!(
            (&tools[0]["started_at"], &tools[0]["duration_ms"]),
            (&json!(4_960), &json!(40))
        );
        assert_eq!(tools[0]["summary"], "3 lines");
        assert_eq!(tools[1]["summary"], "+2 −1");
        assert!(tools[2].get("started_at").is_none(), "no duration, no time");
        assert!(tools[2].get("summary").is_none());
    }

    #[test]
    fn an_empty_conversation_has_no_last_message() {
        let mut view = View::new(1);
        assert_eq!(view.last_message_at(), None);
        view.add_notice("started".into());
        assert_eq!(
            view.last_message_at(),
            None,
            "the daemon's notices aren't the conversation's"
        );
    }

    #[test]
    fn rebuild_from_entries_matches_and_dedupes() {
        let msg =
            |id: &str, parent: Option<&str>, m: Value| json!({"type":"message","id":id,"parentId":parent,"message":m});
        let data = entries(vec![
            json!({"type":"model_change","id":"e0","parentId":null}),
            msg(
                "e1",
                Some("e0"),
                json!({"role":"user","content":"run it","timestamp":2}),
            ),
            msg(
                "e2",
                Some("e1"),
                json!({"role":"assistant","content":[{"type":"text","text":"Running"},{"type":"toolCall","id":"c1","name":"bash","arguments":{"command":"ls"}}],"timestamp":3}),
            ),
            msg(
                "e3",
                Some("e2"),
                json!({"role":"toolResult","toolCallId":"c1","toolName":"bash","content":[{"type":"text","text":"out"}],"isError":true,"timestamp":4}),
            ),
        ]);
        let mut view = View::new(1);
        view.begin_reset();
        // A completion that arrived while get_entries was in flight, already in the entries: not added twice.
        let held = data["entries"][2]["message"].clone();
        let (k, m) = rec(json!({"type":"message_end","message":held}));
        assert!(view.apply(&k, &m).is_empty(), "held during the rebuild");
        assert!(matches!(view.finish_reset(&data, &[]), Change::Reset));
        let snap = view.snapshot(50);
        let items = snap["items"].as_array().unwrap();
        let kinds: Vec<&str> = items.iter().map(|i| i["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["user", "assistant", "tool"]);
        assert_eq!(items[2]["status"], "error");
    }

    /// The startup notice (secrets fnox couldn't read) follows the loaded conversation, including when fnox's warning
    /// arrives while the conversation is still loading, stays after it through later rebuilds, and changes in place.
    #[test]
    fn startup_notice_follows_the_conversation() {
        let loaded = entries(vec![
            json!({"type":"message","id":"e1","parentId":null,"message":{"role":"user","content":"hi","timestamp":1}}),
        ]);
        let kinds = |view: &View| -> Vec<String> {
            view.snapshot(50)["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["type"].as_str().unwrap().to_string())
                .collect()
        };
        let mut view = View::new(1);
        view.begin_reset();
        assert!(
            view.set_startup_notice("one".into()).is_empty(),
            "waits for the conversation"
        );
        view.finish_reset(&loaded, &[]);
        assert_eq!(kinds(&view), ["user", "notice"]);
        let changes = view.set_startup_notice("two".into());
        assert!(
            matches!(&changes[..], [Change::Replace { item: Item::Notice { text, level: NoticeLevel::Warning, .. } }] if text == "two")
        );
        view.begin_reset();
        view.finish_reset(&loaded, &[]);
        assert_eq!(kinds(&view), ["user", "notice"]);
        assert_eq!(view.snapshot(50)["items"][1]["text"], "two");
        // After the conversation is loaded: appended at the end.
        let mut view = View::new(1);
        view.begin_reset();
        view.finish_reset(&loaded, &[]);
        let changes = view.set_startup_notice("late".into());
        assert!(matches!(
            &changes[..],
            [Change::Append {
                item: Item::Notice { .. }
            }]
        ));
        assert_eq!(kinds(&view), ["user", "notice"]);
    }

    /// A broken MCP server's notice is added once, changes in place, and follows the conversation through a rebuild
    /// while it warns; a server that works never adds one.
    #[test]
    fn mcp_notices_change_in_place() {
        let report = |state: &str| -> Vec<McpServer> {
            serde_json::from_str(&format!(
                r#"[{{"name":"chat","state":{state}}},{{"name":"fine","state":{{"kind":"connected","tools":1}}}}]"#
            ))
            .unwrap()
        };
        let failed = |retry: &str| report(&format!(r#"{{"kind":"failed","error":"down","retry":"{retry}"}}"#));
        let count = |view: &View| view.snapshot(50)["items"].as_array().unwrap().len();
        let mut view = View::new(1);
        view.begin_reset();
        assert!(
            view.set_mcp_servers(&failed("background")).is_empty(),
            "waits for the conversation"
        );
        view.finish_reset(&entries(vec![]), &[]);
        assert_eq!(count(&view), 1);
        assert!(
            view.set_mcp_servers(&failed("background")).is_empty(),
            "nothing changed"
        );
        let changes = view.set_mcp_servers(&failed("on_prompt"));
        assert!(matches!(
            &changes[..],
            [Change::Replace {
                item: Item::Notice {
                    level: NoticeLevel::Warning,
                    ..
                }
            }]
        ));
        view.begin_reset();
        view.finish_reset(&entries(vec![]), &[]);
        assert_eq!(count(&view), 1);
        let changes = view.set_mcp_servers(&report(r#"{"kind":"connected","tools":1}"#));
        assert!(matches!(
            &changes[..],
            [Change::Replace {
                item: Item::Notice {
                    level: NoticeLevel::Info,
                    ..
                }
            }]
        ));
        view.begin_reset();
        view.finish_reset(&entries(vec![]), &[]);
        assert_eq!(count(&view), 0);
        // Turned off in its file: a later report doesn't have it.
        view.set_mcp_servers(&failed("by_hand"));
        let changes = view.set_mcp_servers(&[]);
        assert!(matches!(
            &changes[..],
            [Change::Replace {
                item: Item::Notice {
                    level: NoticeLevel::Info,
                    ..
                }
            }]
        ));
    }

    /// A process that wouldn't end is warned about once, through a rebuild, until it's gone.
    #[test]
    fn a_surviving_process_warns_until_it_is_gone() {
        let survivor = crate::processes::Survivor {
            session: 1,
            pid: 48701,
            started: 5,
            name: "swiftpm-testing-helper".into(),
            command: Some("swift test".into()),
        };
        let count = |view: &View| view.snapshot(50)["items"].as_array().unwrap().len();
        let mut view = View::new(1);
        let (changes, new) = view.set_survivors(std::slice::from_ref(&survivor));
        assert_eq!((changes.len(), new.len()), (1, 1));
        assert_eq!(view.survivor_warnings().collect::<Vec<_>>(), new);
        assert!(new[0].contains("48701"), "{new:?}");
        let (changes, new) = view.set_survivors(std::slice::from_ref(&survivor));
        assert_eq!((changes.len(), new.len()), (0, 0), "already shown");
        view.begin_reset();
        view.finish_reset(&entries(vec![]), &[]);
        assert_eq!(count(&view), 1, "kept through a rebuild");
        assert!(view.set_mcp_servers(&[]).is_empty(), "it isn't a server's");
        let (changes, new) = view.set_survivors(&[]);
        assert!(new.is_empty());
        assert_eq!(view.survivor_warnings().count(), 0);
        assert!(matches!(
            &changes[..],
            [Change::Replace {
                item: Item::Notice {
                    level: NoticeLevel::Info,
                    ..
                }
            }]
        ));
        view.begin_reset();
        view.finish_reset(&entries(vec![]), &[]);
        assert_eq!(count(&view), 0);
    }

    fn state_now(view: &mut View) -> Option<ViewState> {
        view.publish_state(StateInput {
            status: SessionStatus::Working,
            working: true,
            paused_for_edit: false,
            workspace: "/w".into(),
            runtime: SessionRuntime::Host,
            session_id: None,
            session_file: None,
            question: None,
        });
        view.state.clone()
    }

    fn user_end(text: &str, timestamp: i64) -> Value {
        json!({"type":"message_end","message":{"role":"user","content":[{"type":"text","text":text}],"timestamp":timestamp}})
    }

    fn user_start(text: &str, timestamp: i64) -> Value {
        json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":text}],"timestamp":timestamp}})
    }

    fn assistant_end(stop: &str) -> Value {
        json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"ok"}],"timestamp":5,"stopReason":stop}})
    }

    /// Queues `text` in `lane`, as the extension's `add` does.
    fn queued(view: &mut View, lane: Lane, text: &str) {
        view.queue_mut().add(lane, text.into(), Vec::new(), None);
    }

    /// The hand-off at `boundary`, as the extension's `next` asks for it.
    fn hand_off(view: &mut View, boundary: super::super::queue::Boundary) -> Option<String> {
        use super::super::queue::{Ended, Next};
        match view.queue_mut().next(boundary, Ended::Normally) {
            Next::HandOver(h) => Some(h.text),
            Next::WaitForEdit | Next::Nothing => None,
        }
    }

    fn kinds(view: &View) -> Vec<(String, Value)> {
        view.snapshot(50)["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| (i["type"].as_str().unwrap().to_string(), i["delivery"].clone()))
            .collect()
    }

    /// A run names its active verb in the state while it works, and an abort ends it with a line instead of a notice.
    #[test]
    fn a_run_shows_its_verb_then_its_line() {
        let mut view = View::new(1);
        view.set_verbs(Verbs::new(false, &[["Cooking spaghetti".into(), "Cooked".into()]]));
        apply_all(&mut view, vec![json!({"type":"agent_start"})]);
        assert_eq!(
            state_now(&mut view).unwrap().run,
            Some(ActiveRun {
                verb: "Cooking spaghetti".into(),
                doing: None,
            })
        );
        // What it's doing: thinking, then writing, then the tool it called.
        let doing = |view: &mut View| state_now(view).and_then(|s| s.run).and_then(|r| r.doing);
        apply_all(
            &mut view,
            vec![
                json!({"type":"message_start","message":{"role":"assistant","content":[],"timestamp":3}}),
                json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_start","contentIndex":0}}),
            ],
        );
        assert_eq!(view.run_activity(), Some(RunActivity::Thinking));
        apply_all(
            &mut view,
            vec![json!({"type":"message_update","assistantMessageEvent":{"type":"text_start","contentIndex":1}})],
        );
        assert_eq!(doing(&mut view), Some(RunActivity::Writing));
        apply_all(
            &mut view,
            vec![
                json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"thinking","thinking":""},{"type":"text","text":"x"},{"type":"toolCall","id":"c1","name":"bash","arguments":{"command":"ls"}}],"timestamp":3}}),
                json!({"type":"tool_execution_start","toolCallId":"c1","toolName":"bash","args":{"command":"ls"}}),
            ],
        );
        assert_eq!(doing(&mut view), Some(RunActivity::Tool { name: "bash".into() }));
        let changes = apply_all(&mut view, vec![json!({"type":"agent_settled","aborted":true})]);
        assert!(matches!(
            &changes[..],
            [Change::Append { item: Item::Run { outcome: Outcome::Aborted, text, .. } }] if text == "Aborted"
        ));
        assert_eq!(state_now(&mut view).unwrap().run, None);
        // A run done in under a second has its line too, in milliseconds; a failed one has its own.
        let quick = apply_all(
            &mut view,
            vec![
                json!({"type":"agent_start"}),
                assistant_end("stop"),
                json!({"type":"agent_settled","aborted":false}),
            ],
        );
        assert!(quick.iter().any(|c| matches!(
            c,
            Change::Append { item: Item::Run { outcome: Outcome::Done, text, .. } }
                if text.ends_with("ms") || text.ends_with("no time")
        )));
        let failed = apply_all(
            &mut view,
            vec![
                json!({"type":"agent_start"}),
                assistant_end("error"),
                json!({"type":"agent_settled","aborted":false}),
            ],
        );
        assert!(matches!(
            &failed[..],
            [
                _,
                Change::Append {
                    item: Item::Run {
                        outcome: Outcome::Failed,
                        ..
                    }
                }
            ]
        ));
    }

    /// A retry (pi's order, docs/pi-findings.md): the error is retried within one run, which ends as the retry did.
    #[test]
    fn a_retry_stays_one_run() {
        let mut view = View::new(1);
        let changes = apply_all(
            &mut view,
            vec![
                json!({"type":"agent_start"}),
                assistant_end("error"),
                json!({"type":"agent_end","willRetry":true}),
                json!({"type":"agent_start"}),
                assistant_end("stop"),
                json!({"type":"agent_end","willRetry":false}),
                json!({"type":"agent_settled","aborted":false}),
            ],
        );
        let line = |outcome: Outcome| {
            changes
                .iter()
                .filter(|c| matches!(c, Change::Append { item: Item::Run { outcome: o, .. } } if *o == outcome))
                .count()
        };
        // Done, Failed, Aborted: one line, as the retry ended, and no Failed line.
        assert_eq!(
            [line(Outcome::Done), line(Outcome::Failed), line(Outcome::Aborted)],
            [1, 0, 0]
        );
    }

    /// A message the queue handed pi says how it was queued when it starts; a direct prompt says nothing, and so does a
    /// queued message's text sent again as a prompt after it was removed.
    #[test]
    fn queued_messages_say_how_they_were_queued() {
        use super::super::queue::Boundary;
        let mut view = View::new(1);
        apply_all(
            &mut view,
            vec![
                json!({"type":"agent_start"}),
                user_start("slow", 1),
                user_end("slow", 1),
            ],
        );
        queued(&mut view, Lane::Steer, "steer me");
        queued(&mut view, Lane::FollowUp, "follow me");
        queued(&mut view, Lane::FollowUp, "removed");
        let removed = view.queue_mut().messages()[2].id;
        view.queue_mut().remove(removed).unwrap();
        apply_all(&mut view, vec![assistant_end("stop")]);
        assert_eq!(hand_off(&mut view, Boundary::TurnEnd).as_deref(), Some("steer me"));
        apply_all(
            &mut view,
            vec![
                user_start("steer me", 2),
                user_end("steer me", 2),
                assistant_end("stop"),
            ],
        );
        assert_eq!(hand_off(&mut view, Boundary::AgentEnd).as_deref(), Some("follow me"));
        apply_all(
            &mut view,
            vec![
                user_start("follow me", 2),
                user_end("follow me", 2),
                assistant_end("stop"),
                json!({"type":"agent_settled","aborted":false}),
                user_start("removed", 4),
                user_end("removed", 4),
            ],
        );
        let users: Vec<Value> = kinds(&view)
            .into_iter()
            .filter(|(k, _)| k == "user")
            .map(|(_, d)| d)
            .collect();
        assert_eq!(
            users,
            vec![Value::Null, json!("steer"), json!("follow_up"), Value::Null]
        );
        assert!(view.queue_mut().messages().is_empty());
    }

    /// A client's send is listed as arriving until the view shows it: as the user item it starts (kept through a
    /// rebuild), or as the queue entry the extension adds during a run.
    #[test]
    fn a_send_is_tagged_where_it_lands() {
        use super::super::arrivals::Answer;
        let mut view = View::new(1);
        view.arrivals_mut().written("m1".into(), "hi".into());
        assert_eq!(state_now(&mut view).unwrap().arriving, ["m1"]);
        view.arrivals_mut().answered("m1", Answer::Started);
        apply_all(
            &mut view,
            vec![json!({"type":"agent_start"}), user_start("hi", 1), user_end("hi", 1)],
        );
        assert!(state_now(&mut view).unwrap().arriving.is_empty());
        let tagged = |view: &View| -> Vec<Value> {
            view.snapshot(50)["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|i| i["type"] == "user")
                .map(|i| i["message_id"].clone())
                .collect()
        };
        assert_eq!(tagged(&view), [json!("m1")]);

        view.arrivals_mut().written("m2".into(), "later".into());
        view.arrivals_mut().answered("m2", Answer::Handled);
        view.add_queued(Lane::FollowUp, "later".into(), Vec::new());
        let state = state_now(&mut view).unwrap();
        assert!(state.arriving.is_empty());
        assert_eq!(state.queue.messages[0].message_ids, ["m2"]);

        let message = json!({"type":"message","id":"e1","parentId":null,"message":{"role":"user","content":[{"type":"text","text":"hi"}],"timestamp":1}});
        view.begin_reset();
        view.finish_reset(&entries(vec![message]), &[]);
        assert_eq!(tagged(&view), [json!("m1")], "rebuilt");
    }

    /// A queued message shows in the state until it's delivered.
    #[test]
    fn the_state_shows_the_queue() {
        use super::super::queue::{Boundary, EntryState};
        let mut view = View::new(1);
        queued(&mut view, Lane::FollowUp, "later");
        let state = state_now(&mut view).unwrap();
        assert_eq!(state.queue.messages.len(), 1);
        assert_eq!(state.queue.messages[0].state, EntryState::Waiting);
        hand_off(&mut view, Boundary::Settled);
        assert_eq!(
            state_now(&mut view).unwrap().queue.messages[0].state,
            EntryState::Sending
        );
        apply_all(&mut view, vec![user_start("later", 1)]);
        assert!(state_now(&mut view).unwrap().queue.messages.is_empty());
    }

    /// In a chat, pi's user messages carry the chat extension's stamp: a queued message stamped at its hand-off is still
    /// recognized as delivered, and every user message, live or rebuilt, shows as the user typed it. A session's view
    /// shows a stamp-like first line as it is.
    #[test]
    fn a_chat_shows_and_delivers_its_messages_without_the_stamp() {
        use super::super::queue::Boundary;
        let stamp = "[2026-12-15 20:21 +03:00, <1 min since the last message]";
        let mut view = View::numbered_from(1, chat_base(0));
        let first = format!("{stamp}\ngo");
        apply_all(
            &mut view,
            vec![
                json!({"type":"agent_start"}),
                user_start(&first, 1),
                user_end(&first, 1),
            ],
        );
        queued(&mut view, Lane::Steer, "also");
        assert_eq!(hand_off(&mut view, Boundary::TurnEnd).as_deref(), Some("also"));
        let steer = format!("{stamp}\nalso");
        apply_all(&mut view, vec![user_start(&steer, 2), user_end(&steer, 2)]);
        assert!(view.queue_mut().messages().is_empty(), "delivered");
        let users = |view: &View| -> Vec<(Value, Value)> {
            view.snapshot(50)["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|i| i["type"] == "user")
                .map(|i| (i["content"][0]["text"].clone(), i["delivery"].clone()))
                .collect()
        };
        let shown = vec![(json!("go"), Value::Null), (json!("also"), json!("steer"))];
        assert_eq!(users(&view), shown);
        let message = |id: &str, parent: Option<&str>, text: &str, at: i64| json!({"type":"message","id":id,"parentId":parent,"message":{"role":"user","content":[{"type":"text","text":text}],"timestamp":at}});
        view.begin_reset();
        view.finish_reset(
            &entries(vec![
                message("e1", None, &first, 1),
                message("e2", Some("e1"), &steer, 2),
            ]),
            &[],
        );
        assert_eq!(users(&view), shown, "rebuilt");
        let mut session = View::new(1);
        apply_all(&mut session, vec![user_end(&first, 1)]);
        assert_eq!(users(&session), vec![(json!(first), Value::Null)]);
    }

    /// In a chat, a skill's request has the stamp before it: it still shows by its command, live and rebuilt.
    #[test]
    fn a_chat_shows_a_skill_by_its_command() {
        let stamp = "[2026-12-15 20:21 +03:00, <1 min since the last message]";
        for (typed, sent) in crate::session::skill_request::cases() {
            let stamped = format!("{stamp}\n{sent}");
            let mut view = View::numbered_from(1, chat_base(0));
            apply_all(
                &mut view,
                vec![
                    json!({"type":"agent_start"}),
                    user_start(&stamped, 1),
                    user_end(&stamped, 1),
                ],
            );
            assert_eq!(view.snapshot(50)["items"][0]["content"][0]["text"], json!(typed));
            view.begin_reset();
            let entry = json!({"type":"message","id":"e1","parentId":null,"message":{"role":"user","content":[{"type":"text","text":stamped}],"timestamp":1}});
            view.finish_reset(&entries(vec![entry]), &[]);
            assert_eq!(
                view.snapshot(50)["items"][0]["content"][0]["text"],
                json!(typed),
                "rebuilt"
            );
        }
    }

    /// A user's message says which references its text has, as blocks or a string, and its session is named by their labels.
    #[test]
    fn a_users_message_has_its_references() {
        let sent = "Fix [file: cli/src/main.rs] now";
        for content in [json!([{"type": "text", "text": sent}]), json!(sent)] {
            let mut view = View::new(1);
            apply_all(
                &mut view,
                vec![json!({"type":"message_end","message":{"role":"user","content":content,"timestamp":1}})],
            );
            assert_eq!(
                view.snapshot(50)["items"][0]["content"],
                json!([{"type": "text", "text": sent, "references": [
                    {"written": "[file: cli/src/main.rs]", "reference": {"kind": "file", "path": "cli/src/main.rs"}},
                ]}])
            );
            assert_eq!(view.title().as_deref(), Some("Fix src/main.rs now"));
        }
    }

    /// Tags and run lines survive a rebuild of the same conversation (compaction), and none carry over to another one.
    #[test]
    fn what_pi_doesnt_persist_survives_rebuilds_but_not_a_switch() {
        let mut view = View::new(1);
        apply_all(
            &mut view,
            vec![json!({"type":"agent_start"}), user_start("go", 1), user_end("go", 1)],
        );
        queued(&mut view, Lane::Steer, "also");
        hand_off(&mut view, super::super::queue::Boundary::TurnEnd);
        apply_all(
            &mut view,
            vec![
                user_start("also", 2),
                user_end("also", 2),
                json!({"type":"agent_settled","aborted":true}),
            ],
        );
        let later = i64::try_from(crate::session::now_ms()).unwrap() + 60_000;
        let message = |id: &str, parent: Option<&str>, text: &str, at: i64| json!({"type":"message","id":id,"parentId":parent,"message":{"role":"user","content":[{"type":"text","text":text}],"timestamp":at}});
        let same = entries(vec![
            message("e1", None, "go", 1),
            message("e2", Some("e1"), "also", 2),
            message("e3", Some("e2"), "next", later),
        ]);
        view.begin_reset();
        view.finish_reset(&same, &[]);
        let rebuilt = kinds(&view);
        assert_eq!(
            rebuilt,
            vec![
                ("user".into(), Value::Null),
                ("user".into(), json!("steer")),
                ("run".into(), Value::Null),
                ("user".into(), Value::Null),
            ],
            "the line goes back before the first message after its run"
        );
        // Rebuilt again: still there, once.
        view.begin_reset();
        view.finish_reset(&same, &[]);
        assert_eq!(kinds(&view), rebuilt);
        // A switch to a fork (the same messages): nothing carries over.
        view.forget_conversation();
        view.begin_reset();
        view.finish_reset(&same, &[]);
        assert!(kinds(&view).iter().all(|(k, d)| k == "user" && d.is_null()));
    }

    /// A conversation loaded from pi's entries has no tags (pi persists none), and its runs' lines are rebuilt from the
    /// turns: from a user message to its turn's last message, a verb pair picked by the turn's start (the same on every
    /// rebuild). A steer mid-run stays in its run; a turn under a second reads in milliseconds; one still running gets
    /// none.
    #[test]
    fn loaded_history_rebuilds_its_run_lines() {
        let msg =
            |id: &str, parent: Option<&str>, m: Value| json!({"type":"message","id":id,"parentId":parent,"message":m});
        let data = entries(vec![
            msg("e1", None, json!({"role":"user","content":"hi","timestamp":1_000})),
            msg(
                "e2",
                Some("e1"),
                json!({"role":"assistant","content":[{"type":"toolCall","id":"c","name":"bash","arguments":{"command":"ls"}}],"timestamp":2_000,"stopReason":"toolUse"}),
            ),
            msg(
                "e3",
                Some("e2"),
                json!({"role":"user","content":"also this","timestamp":3_000}),
            ),
            msg(
                "e4",
                Some("e3"),
                json!({"role":"toolResult","toolCallId":"c","toolName":"bash","content":"ok","isError":false,"timestamp":4_000}),
            ),
            msg(
                "e5",
                Some("e4"),
                json!({"role":"assistant","content":[{"type":"text","text":"done"}],"timestamp":64_000,"stopReason":"stop"}),
            ),
            msg(
                "e6",
                Some("e5"),
                json!({"role":"user","content":"quick","timestamp":70_000}),
            ),
            msg(
                "e7",
                Some("e6"),
                json!({"role":"assistant","content":[{"type":"text","text":"ok"}],"timestamp":70_500,"stopReason":"stop"}),
            ),
            msg(
                "e8",
                Some("e7"),
                json!({"role":"user","content":"stop it","timestamp":80_000}),
            ),
            msg(
                "e9",
                Some("e8"),
                json!({"role":"assistant","content":[],"timestamp":95_000,"stopReason":"aborted"}),
            ),
        ]);
        let mut view = View::new(1);
        view.begin_reset();
        view.finish_reset(&data, &[]);
        let types: Vec<String> = kinds(&view).into_iter().map(|(k, _)| k).collect();
        assert_eq!(
            types,
            [
                "user",
                "assistant",
                "tool",
                "user",
                "assistant",
                "run",
                "user",
                "assistant",
                "run",
                "user",
                "assistant",
                "run"
            ]
        );
        let runs: Vec<Value> = view.snapshot(50)["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["type"] == "run")
            .cloned()
            .collect();
        assert!(runs[0]["text"].as_str().unwrap().ends_with(" in 1m 3s"), "{}", runs[0]);
        assert_eq!(runs[0]["outcome"], "done");
        assert!(runs[1]["text"].as_str().unwrap().ends_with(" in 500ms"), "{}", runs[1]);
        assert_eq!(
            (&runs[2]["text"], &runs[2]["outcome"]),
            (&json!("Aborted"), &json!("aborted"))
        );
        // The same pair again on a rebuild.
        let first = runs[0]["text"].clone();
        view.begin_reset();
        view.finish_reset(&data, &[]);
        let again = view.snapshot(50)["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["type"] == "run")
            .cloned();
        assert_eq!(again.map(|r| r["text"].clone()), Some(first));
        // While pi still works on the last turn, it gets no line yet.
        let mut working = View::new(1);
        apply_all(&mut working, vec![json!({"type":"agent_start"})]);
        working.begin_reset();
        working.finish_reset(&data, &[]);
        assert_eq!(kinds(&working).last().unwrap().0, "assistant");
    }

    /// A run that settles while a rebuild holds the records still gets its line, after the rebuilt list.
    #[test]
    fn a_run_settling_during_a_rebuild_keeps_its_line() {
        let mut view = View::new(1);
        apply_all(
            &mut view,
            vec![json!({"type":"agent_start"}), user_start("go", 1), user_end("go", 1)],
        );
        view.begin_reset();
        apply_all(&mut view, vec![json!({"type":"agent_settled","aborted":true})]);
        view.finish_reset(
            &entries(vec![json!({"type":"message","id":"e1","parentId":null,"message":{"role":"user","content":[{"type":"text","text":"go"}],"timestamp":1}})]),
            &[],
        );
        assert_eq!(kinds(&view).last().unwrap().0, "run");
        // Given up instead, the held line is added to the list as it was.
        let mut view = View::new(1);
        apply_all(&mut view, vec![json!({"type":"agent_start"})]);
        view.begin_reset();
        apply_all(&mut view, vec![json!({"type":"agent_settled","aborted":true})]);
        let changes = view.cancel_reset();
        assert!(matches!(
            changes.last(),
            Some(Change::Append { item: Item::Run { .. } })
        ));
    }

    /// An error pi or a provider reported reads as one line: a provider's message ending in a newline inside its wrapper
    /// doesn't leave the closing bracket alone on a line.
    #[test]
    fn errors_read_as_one_line() {
        assert_eq!(
            one_line("server error (status 502, upstream said: upstream request failed\n)"),
            "server error (status 502, upstream said: upstream request failed)"
        );
        assert_eq!(one_line("  first\n\n  second  \n"), "first second");
        assert_eq!(one_line("spaces  inside  stay"), "spaces  inside  stay");
    }

    /// Compaction as pi 1.3.0 reports it (docs/pi-findings.md): a failure is a notice with pi's own message; a success
    /// leaves a `compaction` entry the rebuild shows as a summary.
    #[test]
    fn compaction() {
        let mut view = View::new(1);
        let changes = apply_all(
            &mut view,
            vec![
                json!({"type":"compaction_start","reason":"manual"}),
                json!({"type":"compaction_end","reason":"manual","aborted":false,"willRetry":false,"errorMessage":"Compaction failed: Nothing to compact (session too small)"}),
            ],
        );
        assert!(
            matches!(&changes[..], [Change::Append { item: Item::Notice { text, .. } }] if text == "Compaction failed: Nothing to compact (session too small)")
        );
        let ok = apply_all(
            &mut view,
            vec![
                json!({"type":"compaction_end","reason":"manual","aborted":false,"willRetry":false,"result":{"summary":"s"}}),
            ],
        );
        assert!(ok.is_empty(), "a success waits for the rebuild");
        let data = entries(vec![
            json!({"type":"message","id":"e1","parentId":null,"message":{"role":"user","content":"one","timestamp":1}}),
            json!({"type":"compaction","id":"e2","parentId":"e1","summary":"we talked","firstKeptEntryId":"e1"}),
        ]);
        view.begin_reset();
        view.finish_reset(&data, &[]);
        let snap = view.snapshot(50);
        assert_eq!(snap["items"][1]["type"], "summary");
        assert_eq!(snap["items"][1]["kind"], "compaction");
        assert_eq!(snap["items"][1]["text"], "we talked");
        assert!(snap["items"][1].get("tokens").is_none(), "no count in the entry");
    }

    /// A running compaction is in the state from its start to its end, also while a rebuild holds the records; its
    /// summary carries the tokens before from pi's entry and after from the `compaction_end` this view saw.
    #[test]
    fn compaction_runs_in_the_state_and_its_summary_has_tokens() {
        let mut view = View::new(1);
        assert_eq!(state_now(&mut view).unwrap().compaction, None);
        apply_all(&mut view, vec![json!({"type":"compaction_start","reason":"threshold"})]);
        let state = serde_json::to_value(state_now(&mut view).unwrap()).unwrap();
        assert_eq!(state["compaction"], json!({"reason": "threshold"}));
        let result =
            json!({"summary":"we talked","firstKeptEntryId":"e1","tokensBefore":150000,"estimatedTokensAfter":32000});
        apply_all(
            &mut view,
            vec![
                json!({"type":"compaction_end","reason":"threshold","aborted":false,"willRetry":false,"result":result}),
            ],
        );
        assert_eq!(state_now(&mut view).unwrap().compaction, None);
        let data = entries(vec![
            json!({"type":"message","id":"e1","parentId":null,"message":{"role":"user","content":"one","timestamp":1}}),
            json!({"type":"compaction","id":"e2","parentId":"e1","summary":"we talked","firstKeptEntryId":"e1","tokensBefore":150000}),
        ]);
        view.begin_reset();
        // A manual compaction starts while the rebuild holds the records: the state still shows it.
        apply_all(&mut view, vec![json!({"type":"compaction_start","reason":"manual"})]);
        assert_eq!(
            state_now(&mut view).unwrap().compaction.map(|c| c.reason),
            Some(super::super::compaction::CompactionReason::Manual)
        );
        view.finish_reset(&data, &[]);
        let snap = view.snapshot(50);
        assert_eq!(snap["items"][1]["tokens"], json!({"before": 150000, "after": 32000}));
        // Another conversation's rebuild knows only what its entry says.
        view.forget_conversation();
        view.begin_reset();
        view.finish_reset(&data, &[]);
        assert_eq!(view.snapshot(50)["items"][1]["tokens"], json!({"before": 150000}));
    }

    /// Follow-ups queued together reach pi in one millisecond: each is its own message, live and across a rebuild.
    #[test]
    fn messages_sharing_a_timestamp_are_all_kept() {
        let user = |text: &str| json!({"role":"user","content":[{"type":"text","text":text}],"timestamp":7});
        let mut view = View::new(1);
        apply_all(
            &mut view,
            vec![
                json!({"type":"message_end","message":user("second")}),
                json!({"type":"message_end","message":user("third")}),
            ],
        );
        assert_eq!(view.snapshot(50)["items"].as_array().unwrap().len(), 2);

        // During a rebuild: "second" is already in the entries, "third" arrives only as an event.
        let data = entries(vec![
            json!({"type":"message","id":"e1","parentId":null,"message":user("second")}),
        ]);
        view.begin_reset();
        apply_all(
            &mut view,
            vec![
                json!({"type":"message_end","message":user("second")}),
                json!({"type":"message_end","message":user("third")}),
            ],
        );
        view.finish_reset(&data, &[]);
        let texts: Vec<String> = view.snapshot(50)["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["content"][0]["text"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(texts, ["second", "third"]);
    }

    #[test]
    fn rebuild_applies_live_in_progress_message() {
        let mut view = View::new(1);
        view.begin_reset();
        let live: Vec<Map<String, Value>> = [
            json!({"type":"message_start","message":{"role":"assistant","content":[],"timestamp":9}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"text_start","contentIndex":0}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"hal"}}),
        ]
        .into_iter()
        .map(|v| v.as_object().unwrap().clone())
        .collect();
        view.finish_reset(&entries(vec![]), &live);
        let snap = view.snapshot(50);
        assert_eq!(snap["items"][0]["streaming"], true);
        assert_eq!(snap["items"][0]["content"][0]["text"], "hal");
        // Later deltas continue the same item.
        apply_all(
            &mut view,
            vec![
                json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"f"}}),
            ],
        );
        assert_eq!(view.snapshot(50)["items"][0]["content"][0]["text"], "half");
    }

    #[test]
    fn active_branch_skips_abandoned_entries() {
        let msg = |id: &str, parent: Option<&str>, text: &str, ts: i64| json!({"type":"message","id":id,"parentId":parent,"message":{"role":"user","content":text,"timestamp":ts}});
        let mut data = entries(vec![
            msg("a", None, "one", 1),
            msg("b", Some("a"), "abandoned", 2),
            msg("c", Some("a"), "two", 3),
        ]);
        data.insert("leafId".into(), json!("c"));
        let mut view = View::new(1);
        view.begin_reset();
        view.finish_reset(&data, &[]);
        let texts: Vec<String> = view.snapshot(50)["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["content"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(texts, ["one", "two"]);
    }

    fn commit_all(view: &mut View, records: Vec<Value>) {
        for change in apply_all(view, records) {
            view.commit(change);
        }
    }

    fn caught_up(view: &View, id: ViewId, seq: u64) -> Value {
        match view.catch_up(id, seq) {
            CatchUp::Items(line) => serde_json::from_str(&line).unwrap(),
            CatchUp::Snapshot(reason) => panic!("a snapshot: {reason}"),
        }
    }

    fn ids(line: &Value) -> Vec<u64> {
        line["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_u64().unwrap())
            .collect()
    }

    #[test]
    fn catching_up_sends_what_changed_in_its_final_form() {
        let mut view = View::new(1);
        let id = view.id;
        commit_all(&mut view, tool_turn());
        let seq = view.seq();
        let current = caught_up(&view, id, seq);
        assert_eq!(current["type"], "catch_up");
        assert_eq!(current["view"], json!(id));
        assert_eq!(current["seq"], seq);
        assert!(ids(&current).is_empty(), "nothing changed since");

        // A second turn: its user message, an assistant message streaming deltas, then finishing.
        let user = json!({"type":"message_end","message":{"role":"user","content":"again","timestamp":5}});
        let start = json!({"type":"message_start","message":{"role":"assistant","content":[],"timestamp":6}});
        let text = json!({"type":"message_update","assistantMessageEvent":{"type":"text_start","contentIndex":0}});
        let delta = |d: &str| json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":d}});
        commit_all(&mut view, vec![user, start, text, delta("he"), delta("llo")]);
        let line = caught_up(&view, id, seq);
        assert_eq!(line["seq"], view.seq());
        let items = line["items"].as_array().unwrap();
        assert_eq!(items.len(), 2, "the new user and assistant items, once each: {items:?}");
        assert_eq!(items[0]["type"], "user");
        assert_eq!(items[1]["content"][0]["text"], "hello", "the deltas applied");
        assert_eq!(items[1]["streaming"], true);

        // An earlier item changing again comes in list order, before the newer ones.
        let before_state = view.seq();
        let state = view
            .publish_state(StateInput {
                status: SessionStatus::Idle,
                working: false,
                paused_for_edit: false,
                workspace: "/w".into(),
                runtime: SessionRuntime::Host,
                session_id: None,
                session_file: None,
                question: None,
            })
            .unwrap();
        view.commit(state);
        let only_state = caught_up(&view, id, before_state);
        assert!(ids(&only_state).is_empty(), "a state change touches no item");
        assert_eq!(only_state["state"]["status"], "idle");
        let tool = view.items.iter().find(|i| matches!(i, Item::Tool { .. })).unwrap().id();
        let first = view.items[0].id();
        let changes = view.set_tool(
            "c1",
            ToolProgress::Finished {
                result: json!({"content": "again"}),
                is_error: false,
                timing: ToolTiming::default(),
            },
        );
        assert_eq!(changes.len(), 1);
        for change in changes {
            view.commit(change);
        }
        let all = ids(&caught_up(&view, id, seq));
        assert_eq!(all.len(), 3);
        assert_eq!(all[0], tool, "list order: {all:?}");
        assert!(!all.contains(&first));
    }

    #[test]
    fn catching_up_needs_a_snapshot_for_another_view_a_reset_or_too_much() {
        let mut view = View::new(1);
        let id = view.id;
        commit_all(&mut view, tool_turn());
        let seq = view.seq();
        let snapshot = |catch_up: CatchUp| match catch_up {
            CatchUp::Snapshot(reason) => Some(reason),
            CatchUp::Items(_) => None,
        };
        assert_eq!(
            snapshot(view.catch_up(ViewId::new(id.0 + 1), seq)),
            Some(SnapshotReason::OtherView)
        );
        assert_eq!(snapshot(view.catch_up(id, seq + 1)), Some(SnapshotReason::Ahead));
        let reset = view.commit(Change::Reset);
        assert!(reset.reset);
        assert_eq!(snapshot(view.catch_up(id, seq)), Some(SnapshotReason::ResetSince));
        assert_eq!(
            snapshot(view.catch_up(id, view.seq())),
            None,
            "from the reset on, it catches up"
        );
        for n in 0..=MAX_ITEMS {
            let notice = json!({"type":"extension_error","extensionPath":"x","error":format!("{n}")});
            commit_all(&mut view, vec![notice]);
        }
        assert_eq!(snapshot(view.catch_up(id, seq + 1)), Some(SnapshotReason::TooMany));
        // The snapshot it gets is of this view, so the next catch-up works.
        assert_eq!(view.snapshot(50)["view"], json!(id));
    }

    #[test]
    fn views_are_never_the_same() {
        assert_ne!(View::new(1).id, View::new(1).id);
    }

    /// A call's kind goes on the wire, its arguments don't; a finished `read` counts its lines.
    #[test]
    fn tool_items_carry_their_kind() {
        let mut view = View::new(1);
        apply_all(&mut view, tool_turn());
        let tool = &view.snapshot(50)["items"][2];
        assert_eq!(tool["kind"], json!({"type": "bash", "command": "ls"}));
        assert!(tool.get("args").is_none(), "{tool}");

        let mut view = View::new(1);
        apply_all(
            &mut view,
            vec![
                json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"toolCall","id":"r1","name":"read","arguments":{"path":"a.rs"}}],"timestamp":3}}),
                json!({"type":"tool_execution_end","toolCallId":"r1","toolName":"read","result":{"content":[{"type":"text","text":"a\nb"}]},"isError":false}),
            ],
        );
        assert_eq!(
            view.snapshot(50)["items"][1]["kind"],
            json!({"type": "read", "path": "a.rs", "lines": 2})
        );
    }

    /// A result's status prefix decides its status over pi's error flag and leaves the preview, live and rebuilt.
    #[test]
    fn status_prefixes_decide_and_are_not_shown() {
        let call = |id: &str| json!({"type":"toolCall","id":id,"name":"edit","arguments":{"path":"a","edits":[]}});
        let assistant = json!({"role":"assistant","content":[call("a"), call("r"), call("x")],"timestamp":3});
        let result = |id: &str, text: &str, is_error: bool| json!({"role":"toolResult","toolCallId":id,"toolName":"edit","content":[{"type":"text","text":text}],"isError":is_error,"timestamp":4});
        let results = [
            result("a", "[accepted] User approved the edit.", false),
            result("r", "[rejected] User rejected the edit.", false),
            result("x", "[aborted] Stopped.", true),
        ];
        let check = |view: &View| {
            let snap = view.snapshot(50);
            let tools: Vec<(String, String)> = snap["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|i| i["type"] == "tool")
                .map(|i| {
                    (
                        i["status"].as_str().unwrap().into(),
                        i["preview"].as_str().unwrap().into(),
                    )
                })
                .collect();
            assert_eq!(
                tools,
                [
                    ("done".into(), "User approved the edit.".into()),
                    ("rejected".into(), "User rejected the edit.".into()),
                    ("aborted".into(), "Stopped.".into()),
                ]
            );
        };
        let mut live = View::new(1);
        let mut records = vec![json!({"type":"message_end","message":assistant})];
        records.extend(results.iter().map(|r| json!({"type":"message_end","message":r})));
        apply_all(&mut live, records);
        check(&live);
        // A late `running` update doesn't move a rejected call back.
        apply_all(
            &mut live,
            vec![json!({"type":"tool_execution_start","toolCallId":"r","toolName":"edit","args":{}})],
        );
        check(&live);

        let mut list = vec![json!({"type":"message","id":"e1","parentId":null,"message":assistant})];
        for (i, r) in results.iter().enumerate() {
            let parent = list.last().unwrap()["id"].clone();
            list.push(json!({"type":"message","id":format!("e{}", i + 2),"parentId":parent,"message":r}));
        }
        let mut rebuilt = View::new(1);
        rebuilt.begin_reset();
        rebuilt.finish_reset(&entries(list), &[]);
        check(&rebuilt);
    }

    /// A `codemode` script's calls aren't items: pi 1.5.2 marks their events with `parentToolCallId`. The script's call
    /// lists them from `details.calls`, live and from its persisted result, each with the view the script carried for
    /// it (`details.views`): a review's report, and its signoff in the actions.
    #[test]
    fn codemode_lists_its_calls_and_they_are_not_items() {
        let call = json!({"type":"toolCall","id":"cm","name":"codemode","arguments":{"code":"await tools.bash({command:'ls'})"}});
        let assistant = json!({"role":"assistant","content":[call],"timestamp":3});
        let details = json!({
            "calls":[
                {"id":"cm/1","name":"bash","args":"{\"command\":\"ls\"}","status":"ok","durationMs":5},
                {"id":"cm/2","name":"review_task","args":"{}","status":"ok"}],
            "views":{"cm/2":{"type":"review","findings":[],"signoff":"blocked"}}});
        let content = json!([{"type":"text","text":"Script completed"}]);
        let mut view = View::new(1);
        apply_all(
            &mut view,
            vec![
                json!({"type":"message_end","message":assistant}),
                json!({"type":"tool_execution_start","toolCallId":"cm","toolName":"codemode","args":call["arguments"]}),
                json!({"type":"tool_execution_start","toolCallId":"cm/1","toolName":"bash","args":{"command":"ls"},"parentToolCallId":"cm"}),
                json!({"type":"tool_execution_update","toolCallId":"cm","toolName":"codemode","args":{},"partialResult":{"content":[],"details":{"calls":[{"id":"cm/1","name":"bash","args":"{}","status":"running"}]}}}),
                json!({"type":"tool_execution_end","toolCallId":"cm/1","toolName":"bash","result":{"content":[]},"isError":false,"parentToolCallId":"cm"}),
            ],
        );
        let items = view.snapshot(50)["items"].clone();
        assert_eq!(
            items.as_array().unwrap().len(),
            2,
            "the nested call isn't an item: {items}"
        );
        assert_eq!(items[1]["kind"]["calls"][0]["status"], "running");
        assert!(view.tool_output("cm/1").is_none());
        apply_all(
            &mut view,
            vec![
                json!({"type":"tool_execution_end","toolCallId":"cm","toolName":"codemode","result":{"content":content,"details":details},"isError":false}),
            ],
        );
        let expected = json!([
            {"name":"bash","args":"{\"command\":\"ls\"}","status":"done","duration_ms":5},
            {"name":"review_task","args":"{}","status":"done","view":{"type":"review","findings":[],"signoff":"blocked"}}]);
        let actions = json!([{"type":"ran"},{"type":"reviewed","signoff":"blocked"}]);
        assert_eq!(view.snapshot(50)["items"][1]["kind"]["calls"], expected);
        assert_eq!(view.snapshot(50)["items"][1]["actions"], actions);

        let result = json!({"role":"toolResult","toolCallId":"cm","toolName":"codemode","content":content,"details":details,"isError":false,"timestamp":4});
        let mut rebuilt = View::new(1);
        rebuilt.begin_reset();
        rebuilt.finish_reset(
            &entries(vec![
                json!({"type":"message","id":"e1","parentId":null,"message":assistant}),
                json!({"type":"message","id":"e2","parentId":"e1","message":result}),
            ]),
            &[],
        );
        assert_eq!(rebuilt.snapshot(50)["items"][1]["kind"]["calls"], expected);
        assert_eq!(rebuilt.snapshot(50)["items"][1]["actions"], actions);
    }

    /// A view the result declares goes on the item, live and rebuilt, and stays through a later result without one; an
    /// invalid one is no view.
    #[test]
    fn tool_items_carry_the_view_their_result_declares() {
        let call = json!({"type":"toolCall","id":"rv","name":"review","arguments":{"target":{"kind":"uncommitted"}}});
        let assistant = json!({"role":"assistant","content":[call],"timestamp":3});
        let finding = json!({"id":"F1","title":"T","severity":"note","problem":"P","useCase":"U","impact":"I","resolution":"R","userDecision":null});
        let details = json!({"view":{"type":"review","findings":[finding],"signoff":"approved"}});
        let content = json!([{"type":"text","text":"## Review findings"}]);
        let mut view = View::new(1);
        apply_all(
            &mut view,
            vec![
                json!({"type":"message_end","message":assistant}),
                json!({"type":"tool_execution_end","toolCallId":"rv","toolName":"review","result":{"content":content,"details":details},"isError":false}),
            ],
        );
        let item = &view.snapshot(50)["items"][1];
        assert_eq!(item["view"]["type"], "review");
        assert_eq!(item["view"]["findings"][0]["use_case"], "U");
        assert_eq!(
            item["kind"]["type"], "other",
            "the kind stays: the view is drawn in its place"
        );
        // The `toolResult` message after the end, without details: the view stays.
        apply_all(
            &mut view,
            vec![
                json!({"type":"message_end","message":{"role":"toolResult","toolCallId":"rv","toolName":"review","content":content,"isError":false,"timestamp":4}}),
            ],
        );
        assert_eq!(view.snapshot(50)["items"][1]["view"]["signoff"], "approved");

        let result = json!({"role":"toolResult","toolCallId":"rv","toolName":"review","content":content,"details":details,"isError":false,"timestamp":4});
        let mut rebuilt = View::new(1);
        rebuilt.begin_reset();
        rebuilt.finish_reset(
            &entries(vec![
                json!({"type":"message","id":"e1","parentId":null,"message":assistant}),
                json!({"type":"message","id":"e2","parentId":"e1","message":result}),
            ]),
            &[],
        );
        assert_eq!(rebuilt.snapshot(50)["items"][1]["view"]["type"], "review");

        let mut invalid = View::new(1);
        apply_all(
            &mut invalid,
            vec![
                json!({"type":"message_end","message":assistant}),
                json!({"type":"tool_execution_end","toolCallId":"rv","toolName":"review","result":{"content":content,"details":{"view":{"type":"review","signoff":"approved"}}},"isError":false}),
            ],
        );
        assert!(invalid.snapshot(50)["items"][1].get("view").is_none());
    }

    /// An edit's or write's change for `session.tool_diff`: against the file now until the call made it.
    #[test]
    fn file_changes_of_calls() {
        let mut view = View::new(1);
        let edit = json!({"type":"toolCall","id":"e","name":"edit","arguments":{"path":"a.rs","edits":[{"oldText":"a","newText":"b"}]}});
        let bash = json!({"type":"toolCall","id":"b","name":"bash","arguments":{"command":"ls"}});
        apply_all(
            &mut view,
            vec![json!({"type":"message_end","message":{"role":"assistant","content":[edit, bash],"timestamp":3}})],
        );
        assert!(matches!(
            view.file_change("e"),
            Some((FileChange::Edit { .. }, Before::InFile))
        ));
        assert!(view.file_change("b").is_none());
        assert!(view.file_change("nope").is_none());
        apply_all(
            &mut view,
            vec![
                json!({"type":"tool_execution_end","toolCallId":"e","toolName":"edit","result":{"content":[{"type":"text","text":"ok"}]},"isError":false}),
            ],
        );
        assert!(matches!(
            view.file_change("e"),
            Some((FileChange::Edit { .. }, Before::Applied))
        ));
    }

    /// A user message with a pasted screenshot and a tool that returned an image, from a live turn and from entries.
    fn image_turn() -> Vec<Value> {
        let user = json!({"role":"user","content":[{"type":"text","text":"look"},{"type":"image","mimeType":"image/png","data":"AAAA"}],"timestamp":2});
        let result = json!({"content":[{"type":"image","mimeType":"image/jpeg","data":"BBBB"}]});
        vec![
            json!({"type":"message_end","message":user}),
            json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"toolCall","id":"c1","name":"read","arguments":{"path":"a.png"}}],"timestamp":3}}),
            json!({"type":"tool_execution_end","toolCallId":"c1","toolName":"read","result":result,"isError":false}),
            json!({"type":"message_end","message":{"role":"toolResult","toolCallId":"c1","toolName":"read","content":result["content"],"isError":false,"timestamp":4}}),
        ]
    }

    #[test]
    fn images_are_references_fetched_on_demand() {
        let mut view = View::new(1);
        let changes = apply_all(&mut view, image_turn());
        let wire: String = changes.iter().map(|c| json!(c).to_string()).collect();
        assert!(
            !wire.contains("AAAA") && !wire.contains("BBBB"),
            "changes carry no image data"
        );
        let snap = view.snapshot(50);
        assert!(!snap.to_string().contains("AAAA"), "snapshots carry no image data");
        let block = &snap["items"][0]["content"][1];
        assert_eq!(block["type"], "image");
        assert_eq!(block["mime_type"], "image/png");
        let id = block["image"].as_u64().unwrap();
        assert_eq!(view.image(id).unwrap().data, "AAAA");

        let output = view.tool_output("c1").unwrap().clone();
        assert!(
            !output.to_string().contains("BBBB"),
            "tool output carries no image data"
        );
        let tool_image = output["content"][0]["image"].as_u64().unwrap();
        assert_eq!(view.image(tool_image).unwrap().data, "BBBB");
        assert_eq!(view.images.len(), 2, "the tool result's second copy replaced the first");
        assert_eq!(
            snap["items"][2]["truncated"], true,
            "an image-only output offers the full output"
        );

        // A rebuild from entries drops the old images and refers to the new ones.
        let entry = json!({"type":"message","id":"e1","parentId":null,"message":image_turn()[0]["message"]});
        view.begin_reset();
        view.finish_reset(&entries(vec![entry]), &[]);
        assert!(view.image(id).is_none());
        let rebuilt = view.snapshot(50)["items"][0]["content"][1]["image"].as_u64().unwrap();
        assert_eq!(view.image(rebuilt).unwrap().data, "AAAA");
        assert_eq!(view.images.len(), 1);
    }

    /// A chat's images are numbered in their file's range, live and after a rotation, and an earlier file's rebuild
    /// serves its own under ids no live view of the file gave out.
    #[test]
    fn a_chats_images_are_numbered_in_their_files_range() {
        let mut view = View::numbered_from(1, chat_base(0));
        // A queued message's image takes an id the file never holds.
        let queued = view.next_image_id();
        apply_all(&mut view, image_turn());
        let snap = view.snapshot(50);
        let user_image = snap["items"][0]["content"][1]["image"].as_u64().unwrap();
        let tool_image = view.tool_output("c1").unwrap()["content"][0]["image"].as_u64().unwrap();
        let live = [queued, user_image, tool_image];
        assert!(
            live.iter()
                .all(|&id| id >= chat_base(0) && id < chat_file_images(chat_base(0))),
            "in the range's lower half: {live:?}"
        );

        // The chat rotates: the next conversation's images number from the next base.
        view.number_next_from(chat_base(1));
        view.begin_reset();
        view.finish_reset(
            &entries(vec![
                json!({"type":"message","id":"n1","parentId":null,"message":image_turn()[0]["message"]}),
            ]),
            &[],
        );
        let next = view.snapshot(50)["items"][0]["content"][1]["image"].as_u64().unwrap();
        assert!(next >= chat_base(1), "{next}");

        // The earlier file, rebuilt from its entries.
        let turn = image_turn();
        let lines = [
            json!({"type":"session","id":"s"}),
            json!({"type":"message","id":"e1","parentId":null,"message":turn[0]["message"]}),
            json!({"type":"message","id":"e2","parentId":"e1","message":turn[1]["message"]}),
            json!({"type":"message","id":"e3","parentId":"e2","message":turn[3]["message"]}),
        ];
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.jsonl");
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&file, text).unwrap();
        let items = View::file_items(1, &file, chat_base(0));
        let mut rebuilt = Vec::new();
        image_refs(&items, &mut rebuilt);
        assert_eq!(rebuilt.len(), 1, "the user's image; the tool result's is in its output");
        for id in &rebuilt {
            assert!(
                !live.contains(id),
                "a rebuilt id names no image the live view gave out: {id}"
            );
            assert!(*id >= chat_file_images(chat_base(0)) && *id < chat_base(1), "{id}");
        }
        assert_eq!(
            View::file_image(1, &file, chat_base(0), rebuilt[0]).unwrap().data,
            "AAAA"
        );
        assert!(View::file_image(1, &file, chat_base(0), user_image).is_none());
    }

    /// A conversation of `count` exchanges in a pi file, its last assistant message only a tool call.
    fn conversation_file(dir: &std::path::Path, count: i64) -> PathBuf {
        let file = dir.join("conversation.jsonl");
        let mut lines = vec![json!({"type":"session","id":"s","cwd":"/p"})];
        let mut parent = Value::Null;
        let mut push = |id: String, message: Value| {
            lines.push(json!({"type":"message","id":id,"parentId":parent,"message":message}));
            parent = json!(id);
        };
        for n in 0..count {
            push(
                format!("u{n}"),
                json!({"role":"user","timestamp":n * 10,"content":format!("question {n}")}),
            );
            push(
                format!("a{n}"),
                json!({"role":"assistant","timestamp":n * 10 + 1,"stopReason":"stop",
                    "content":[{"type":"thinking","thinking":"hm"},{"type":"text","text":format!("answer {n}")}]}),
            );
        }
        push(
            "last".into(),
            json!({"role":"assistant","timestamp":count * 10,"stopReason":"toolUse",
                "content":[{"type":"toolCall","id":"c","name":"bash","arguments":{"command":"ls"}}]}),
        );
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        std::fs::write(&file, text).unwrap();
        file
    }

    #[test]
    fn a_stopped_sessions_file_is_read_as_its_view() {
        let dir = tempfile::tempdir().unwrap();
        let file = conversation_file(dir.path(), 3);
        let view = View::stopped(7, &file, crate::session::Numbering::Session).unwrap();
        let snapshot = view.snapshot(2);
        assert_eq!(snapshot["state"], Value::Null, "no pi, no state");
        assert_eq!(snapshot["has_more"], true);
        let first = snapshot["items"][0]["id"].as_u64().unwrap();
        let page = view.conversation_history(first, 50);
        assert_eq!(page["items"][0]["content"], "question 0");
        assert_eq!(page["has_more"], false);
        // A client coming back keeps its copy while the file is as it was.
        let id = ViewId::new(snapshot["view"].as_u64().unwrap());
        let again = View::stopped(7, &file, crate::session::Numbering::Session).unwrap();
        assert_eq!(caught_up(&again, id, 0)["items"], json!([]));
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        let opened = std::fs::File::options().write(true).open(&file).unwrap();
        opened.set_modified(later).unwrap();
        let changed = View::stopped(7, &file, crate::session::Numbering::Session).unwrap();
        assert!(matches!(
            changed.catch_up(id, 0),
            CatchUp::Snapshot(SnapshotReason::OtherView)
        ));
        let missing = dir.path().join("missing.jsonl");
        assert!(View::stopped(7, &missing, crate::session::Numbering::Session).is_none());
    }

    #[test]
    fn the_searched_messages_are_what_was_said() {
        let dir = tempfile::tempdir().unwrap();
        let file = conversation_file(dir.path(), 2);
        let view = View::stopped(7, &file, crate::session::Numbering::Session).unwrap();
        let said: Vec<(search::Role, i64, String)> = view
            .messages()
            .into_iter()
            .map(|m| (m.message.role, m.message.at, m.content.join("|")))
            .collect();
        assert_eq!(
            said,
            [
                (search::Role::User, 0, "question 0".to_string()),
                (search::Role::Agent, 1, "answer 0".to_string()),
                (search::Role::User, 10, "question 1".to_string()),
                (search::Role::Agent, 11, "answer 1".to_string()),
                // It says nothing: nothing in it matches.
                (search::Role::Agent, 20, String::new()),
            ]
        );
    }

    /// A chat's earlier file is served whole, however long: a page is cut to its limit by the chat's history.
    #[test]
    fn an_earlier_files_items_and_messages_share_their_ids() {
        let dir = tempfile::tempdir().unwrap();
        let file = conversation_file(dir.path(), 300);
        let items = View::file_items(1, &file, chat_base(0));
        let items = items.as_array().unwrap();
        assert!(items.len() > MAX_ITEMS, "{}", items.len());
        assert_eq!(items[0]["content"], "question 0");
        let messages = View::file_messages(1, &file, chat_base(0));
        for message in messages.iter().take(3) {
            let item = items.iter().find(|i| i["id"] == json!(message.item)).unwrap();
            assert_eq!(item["timestamp"], json!(message.message.at));
        }
    }

    /// Writes the protocol fixtures the Swift client decodes (`apps/packages/PitonKit/Tests/Fixtures`), so a protocol
    /// change that the Swift types don't follow fails PitonKit's tests. Fails here when the committed fixtures are
    /// stale; regenerate with `PITON_WRITE_FIXTURES=1 cargo test fixtures`.
    #[test]
    fn fixtures() {
        use crate::{
            launch::SessionRuntime,
            session::{LiveInfo, SessionStatus},
        };
        // A default the user changed, with a note of two lines.
        let kinds = crate::session::flag::FlagKinds::new(
            toml::from_str("on_hold = { name = \"On Hold\", short = \"Hold\", color = \"yellow\" }").unwrap(),
        );
        let on_hold = || {
            Some(kinds.shown(crate::session::flag::KeptFlag {
                kind: "on_hold".to_string().try_into().unwrap(),
                note: crate::session::flag::Note::of("waiting for the review\nthen merge").unwrap(),
            }))
        };
        // A fixed view id and clock, so the fixtures don't change with the time.
        let mut view = View::with_id(7, ViewId::new(1_700_000_000_000_000));
        view.clock = || 1_700_000_000_000;
        let mut lines: Vec<String> = Vec::new();
        let state = |status, question| StateInput {
            status,
            working: false,
            paused_for_edit: false,
            workspace: "/Users/me/Projects/app".into(),
            runtime: SessionRuntime::Sandbox,
            session_id: Some("01a1-session".into()),
            session_file: Some("/Users/me/.config/pi/agent/sessions/--app--/s.jsonl".into()),
            question,
        };
        let command = crate::agent::command_question::CommandQuestion {
            command: "sh cli/tests/probe/protected.sh".into(),
            asker: crate::session::question::Asker::Agent {
                reason: Some("it starts a sandbox of its own".into()),
            },
            refusals: vec!["process-exec /Users/me/.local/bin/piton".into()],
            note: None,
            writable_vars: vec![
                crate::launch::env::WritableVars {
                    source: Some("/Users/me/Projects/app/mise.toml".into()),
                    names: vec!["RUST_LOG".into()],
                },
                crate::launch::env::WritableVars {
                    source: None,
                    names: vec!["PATH".into()],
                },
            ],
            runtime: crate::agent::command_question::Target::Sandbox,
            widening: crate::agent::command_question::Widening::All,
            files: crate::agent::block::ScopeFiles {
                project: "/Users/me/Projects/app/.piton/config.local.toml".into(),
                global: "/Users/me/.config/piton/config.toml".into(),
            },
        };
        let question = crate::session::question::Shown {
            id: "piton:command:3".into(),
            question: command.question(),
            deadline: Some(1_700_000_600_000),
            waiting: 1,
        };
        let snapshot_before = view.snapshot(50).to_string();
        // pi's state: a reasoning model (its levels from its capabilities) at `high`.
        view.on_state_data(
            json!({"sessionName": null, "thinkingLevel": "high", "model": {
                "provider": "anthropic", "id": "claude-sonnet-4", "name": "Claude Sonnet 4", "reasoning": true,
                "thinkingLevelMap": {"minimal": null}
            }})
            .as_object()
            .unwrap(),
        );
        // A run with a pair of its own, and a steer pi delivered after the tool call: the state names the active verb,
        // the user message says how it was queued, and the run's line (aborted) ends it.
        view.set_verbs(Verbs::new(false, &[["Cooking spaghetti".into(), "Cooked".into()]]));
        let steered = [
            json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":"also this"}],"timestamp":5}}),
            json!({"type":"message_end","message":{"role":"user","content":[{"type":"text","text":"also this"}],"timestamp":5}}),
        ];
        let turn = tool_turn().into_iter().filter(|r| r["type"] != "agent_settled");
        let run = std::iter::once(json!({"type":"agent_start"})).chain(turn);
        // Queued in the daemon's queue and handed over at the turn's end; and a follow-up with an image, waiting.
        view.queue_mut()
            .add(super::super::queue::Lane::Steer, "also this".into(), Vec::new(), None);
        let image = view.next_image_id();
        view.queue_mut().add(
            super::super::queue::Lane::FollowUp,
            "and then this in [file: src/auth/login.rs]".into(),
            vec![super::super::queue::QueuedImage {
                id: image,
                mime_type: "image/png".into(),
                data: "AAAA".into(),
            }],
            None,
        );
        view.queue_mut().next(
            super::super::queue::Boundary::TurnEnd,
            super::super::queue::Ended::Normally,
        );
        for record in run.chain(steered) {
            let (k, m) = rec(record);
            for change in view.apply(&k, &m) {
                lines.push(view.commit(change).line.to_string());
            }
        }
        // A client that has the turn up to its assistant item's first delta, caught up after the rest.
        let caught_up_from = lines
            .iter()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .find(|l| l["change"]["op"] == "delta")
            .and_then(|l| l["seq"].as_u64())
            .unwrap();
        // pi compacts as the run goes on: the state says so, with why.
        let (k, m) = rec(json!({"type":"compaction_start","reason":"threshold"}));
        view.apply(&k, &m);
        if let Some(change) = view.publish_state(state(SessionStatus::NeedsInput, Some(question))) {
            lines.push(view.commit(change).line.to_string());
        }
        for notice in [
            json!({"type":"auto_retry_start","attempt":1,"maxAttempts":3,"errorMessage":"529 overloaded"}),
            json!({"type":"agent_settled","aborted":true}),
        ] {
            let (k, m) = rec(notice);
            for change in view.apply(&k, &m) {
                lines.push(view.commit(change).line.to_string());
            }
        }
        let catch_up = match view.catch_up(view.id, caught_up_from) {
            CatchUp::Items(line) => line.to_string(),
            CatchUp::Snapshot(reason) => panic!("the fixture's catch-up got a snapshot: {reason}"),
        };
        let snapshot_after_turn = view.snapshot(50).to_string();
        lines.push(view.commit(Change::Reset).line.to_string());
        let info = LiveInfo {
            key: 7,
            id: Some("01a1-session".into()),
            file: Some("/Users/me/.config/pi/agent/sessions/--app--/s.jsonl".into()),
            workspace: "/Users/me/Projects/app.workers/fix-login".into(),
            relation: crate::project::Relation::Worker {
                source: "/Users/me/Projects/app".into(),
                name: "fix-login".into(),
            },
            runtime: SessionRuntime::Sandbox,
            status: SessionStatus::Working,
            active_at: 1_700_000_000_000,
            clients: 2,
            pid: Some(4242),
            title: Some("run it".into()),
        };
        let project_ref = |id, path: &str| crate::project::identity::ProjectRef {
            id: crate::project::identity::ProjectId(id),
            name: path.rsplit('/').next().unwrap().into(),
            path: path.into(),
        };
        let app_project = || project_ref(1, "/Users/me/Projects/app");
        // The session list in every state: a live session, a draft, one creating, a failed one with a new worker's
        // protected-files question, a stopped one, and a failed resume.
        let (entries, chat_session) = {
            use crate::session::{
                Lifecycle, PendingWorkerStatus, Placement, Record, Run, SessionEntry, Step, StepError, WorkerPlacement,
            };
            let file = || std::path::PathBuf::from("/s.jsonl");
            let record = |key, placement| Record {
                reviewers: Default::default(),
                gates: Default::default(),
                started_by: Default::default(),
                key,
                owner: Default::default(),
                project: "/Users/me/Projects/app".into(),
                runtime: SessionRuntime::Sandbox,
                title: Some("Fix login".into()),
                item: None,
                placement,
                created_at: 1,
                updated_at: 2,
                message_at: None,
                model: None,
            };
            let worker = |name: &str, lifecycle| Placement::Worker {
                worker: WorkerPlacement::Active {
                    name: name.into(),
                    lifecycle,
                },
            };
            let pending = |status| Placement::Worker {
                worker: WorkerPlacement::Pending {
                    status,
                    choice: Default::default(),
                },
            };
            let source = |lifecycle| Placement::Source { lifecycle };
            // The daemon says which have a draft in their box.
            let typed = |entry: Option<SessionEntry>| entry.map(|entry| SessionEntry { draft: true, ..entry });
            let mut talked = record(7, worker("fix-login", Lifecycle::Live { file: file() }));
            talked.message_at = Some(1_700_000_000_500);
            let mut live = typed(SessionEntry::of(&talked, None, Some(info.clone())));
            // Other agents' messages its pi doesn't have yet (the daemon counts them).
            if let Some(live) = live.as_mut() {
                live.messages_waiting = 2;
                live.unread = true;
                live.flag = on_hold();
                live.previews = Some(crate::previews::PreviewsMark {
                    newest: crate::previews::RevisionRef {
                        preview: 3,
                        revision: 2,
                    },
                    unseen: true,
                    changes: 4,
                });
            }
            let mut drafted = record(8, pending(PendingWorkerStatus::Creating { step: Step::Title }));
            drafted.title = None;
            drafted.item = Some(crate::relations::TrackerItem {
                id: "github:me/app#12".parse().unwrap(),
                reference: Some("#12".into()),
                title: "Fix login".into(),
                url: None,
            });
            let draft = typed(SessionEntry::of(&drafted, None, None));
            let creating = typed(SessionEntry::of(
                &record(
                    9,
                    source(Lifecycle::Creating {
                        run: Run::first(crate::pi::models::ModelChoice::new(
                            Some(crate::pi::models::ModelRef::new("anthropic", "claude-sonnet-4")),
                            Some(crate::pi::models::ThinkingLevel::High),
                        )),
                        step: Step::Launch,
                    }),
                ),
                None,
                None,
            ));
            let blocked = crate::project::update::Blocked {
                into: crate::project::update::UpdateTarget::NewWorker {
                    source: "/Users/me/Projects/app".into(),
                    worker: "/Users/me/Projects/app.workers/fix-login".into(),
                },
                upstream: "origin/main".into(),
                target: crate::project::update::Sha::try_from("a".repeat(40)).unwrap(),
                files: vec![".pi/settings.json".into()],
            };
            let failed = typed(SessionEntry::of(
                &record(
                    10,
                    pending(PendingWorkerStatus::Failed {
                        step: Step::Worker,
                        error: StepError::Worker {
                            refusal: crate::project::WorkerRefusal::ProtectedFilesUpdate(blocked),
                        },
                    }),
                ),
                None,
                None,
            ));
            // On a workflow entity whose work is done.
            let stopped = SessionEntry::of(
                &record(11, worker("done", Lifecycle::Stopped { file: file() })),
                None,
                None,
            )
            .map(|entry| SessionEntry {
                stage: Some(crate::relations::ShownStage::Ready),
                ..entry
            });
            let failed_resume = SessionEntry::of(
                &record(
                    12,
                    source(Lifecycle::Failed {
                        run: Run::Resume { file: file() },
                        step: Step::Launch,
                        error: StepError::TimedOut {
                            step: Step::Launch,
                            after_secs: 60,
                        },
                    }),
                ),
                None,
                None,
            );
            // Three whose worker's deletion goes on, failed, or left files (the daemon says so over their own state).
            let in_deletion = |key, name: &str, state| {
                let record = record(key, worker(name, Lifecycle::Stopped { file: file() }));
                SessionEntry::of(&record, None, None).map(|entry| SessionEntry { state, ..entry })
            };
            let deleting = in_deletion(14, "going", crate::session::ListedState::Deleting);
            let delete_failed = in_deletion(
                15,
                "kept",
                crate::session::ListedState::DeleteFailed {
                    message: "can't move /Users/me/Projects/app.workers/kept aside: Permission denied".into(),
                },
            );
            let clear_failed = in_deletion(
                16,
                "left",
                crate::session::ListedState::ClearFailed {
                    message: "what's left is in /Users/me/Projects/app.workers/.deleted/left-1: Permission denied"
                        .into(),
                },
            );
            // The project chat's session: live in the source, its owner the chat; listed only in the chat's entry.
            let mut chatting = record(13, source(Lifecycle::Live { file: file() }));
            chatting.owner = crate::session::Owner::Chat { chat: 2 };
            chatting.title = None;
            chatting.message_at = Some(1_793_350_000_000);
            // The daemon says whose project each is.
            let in_app = |entry: Option<SessionEntry>| {
                entry.map(|entry| SessionEntry {
                    project: Some(app_project()),
                    ..entry
                })
            };
            let chat_session = in_app(SessionEntry::of(&chatting, None, Some(info.clone())));
            (
                [
                    live,
                    draft,
                    creating,
                    failed,
                    stopped,
                    failed_resume,
                    deleting,
                    delete_failed,
                    clear_failed,
                ]
                .into_iter()
                .map(|entry| in_app(entry).unwrap())
                .collect::<Vec<_>>(),
                chat_session,
            )
        };
        let files: Vec<(&str, String)> = vec![
            ("snapshot-empty.json", snapshot_before),
            ("snapshot.json", view.snapshot(50).to_string()),
            ("snapshot-turn.json", snapshot_after_turn),
            ("catch-up.json", catch_up),
            ("snapshot-images.json", {
                let mut images = View::with_id(8, ViewId::new(1_700_000_000_000_001));
                apply_all(&mut images, image_turn());
                images.snapshot(50).to_string()
            }),
            (
                "image.json",
                json!({"type":"reply","id":"c9","ok":true,"data":Image { mime_type: Some("image/png".into()), data: "AAAA".into() }}).to_string(),
            ),
            ("conversation-history.json", view.conversation_history(3, 50).to_string()),
            (
                // A chat's history across a rotation: the earlier session's message, the divider with its reason, and
                // the next session's carry-over.
                "chat-history.json",
                json!({
                    "type": "conversation_history",
                    "session": 1,
                    "items": [
                        Item::User {
                            id: chat_base(0) + 1,
                            timestamp: Some(1_793_340_000_000),
                            content: json!("remember solarized"),
                            delivery: None,
                            message_id: None,
                        },
                        Item::Rotation {
                            id: chat_base(1) - 1,
                            started_at: 1_793_350_000_000,
                            reason: Some(crate::chat::Rotation::Clear),
                        },
                        Item::Rotation {
                            id: chat_base(2) - 1,
                            started_at: 1_793_360_000_000,
                            reason: None,
                        },
                        Item::CarryOver {
                            id: chat_base(2),
                            exchanges: vec![Exchange {
                                user: "remember solarized".into(),
                                assistant: "Saved.".into(),
                            }],
                            ended: Some(1_793_340_000_500),
                        },
                        // Other agents' messages, delivered together: a question, an answer naming its question, and
                        // the daemon's notice about a child, from that child.
                        Item::AgentMessage {
                            id: chat_base(2) + 1,
                            timestamp: Some(1_793_360_000_100),
                            messages: {
                                use crate::messages::{From, ShownKind, ShownMessage};
                                vec![
                                    ShownMessage {
                                        id: 41,
                                        kind: ShownKind::Question,
                                        from: From {
                                            name: "#12 Fix login".into(),
                                            session: Some(87),
                                            chat: None,
                                        },
                                        text: "auth.rs or session.rs?".into(),
                                        sent_at: Some(1_793_350_000_000),
                                    },
                                    ShownMessage {
                                        id: 43,
                                        kind: ShownKind::Reply { to: 40 },
                                        from: From {
                                            name: "Epic 10".into(),
                                            session: Some(5),
                                            chat: Some(2),
                                        },
                                        text: "auth.rs".into(),
                                        sent_at: Some(1_793_355_000_000),
                                    },
                                    ShownMessage {
                                        id: 44,
                                        kind: ShownKind::Notice,
                                        from: From {
                                            name: "#12 Fix login".into(),
                                            session: Some(87),
                                            chat: None,
                                        },
                                        text: "Done.".into(),
                                        sent_at: None,
                                    },
                                ]
                            },
                        },
                    ],
                    "has_more": false,
                })
                .to_string(),
            ),
            ("snapshot-compacted.json", {
                // Two compactions: one this view saw end (its estimate after), and one from before (its count before
                // only).
                let mut compacted = View::with_id(9, ViewId::new(1_700_000_000_000_002));
                apply_all(
                    &mut compacted,
                    vec![
                        json!({"type":"compaction_start","reason":"manual"}),
                        json!({"type":"compaction_end","reason":"manual","aborted":false,"willRetry":false,"result":
                            {"summary":"We fixed the login.","firstKeptEntryId":"e3","tokensBefore":150000,"estimatedTokensAfter":32000}}),
                    ],
                );
                compacted.begin_reset();
                compacted.finish_reset(
                    &tests::entries(vec![
                        json!({"type":"message","id":"e1","parentId":null,"message":{"role":"user","content":"fix login","timestamp":1}}),
                        json!({"type":"compaction","id":"e2","parentId":"e1","summary":"We looked at the login.","firstKeptEntryId":"e1","tokensBefore":90000}),
                        json!({"type":"message","id":"e3","parentId":"e2","message":{"role":"user","content":"go on","timestamp":2}}),
                        json!({"type":"compaction","id":"e4","parentId":"e3","summary":"We fixed the login.","firstKeptEntryId":"e3","tokensBefore":150000}),
                        json!({"type":"branch_summary","id":"e5","parentId":"e4","summary":"Tried another way.","fromId":"e3"}),
                    ]),
                    &[],
                );
                compacted.snapshot(50).to_string()
            }),
            ("entries.json", entries_fixture()),
            ("changes.jsonl", lines.join("\n")),
            ("context.json", {
                use crate::{
                    relations::ShownStage,
                    session::{context::*, limits::WindowNow},
                };
                // A full context: an Epic with two PRs and two children, a History of three items, a diff, stats,
                // limits from another session, a sandbox with fnox, two apps and an attached client, and a failed
                // forge read.
                let linked = |reference: Option<&str>, title: &str, url: Option<&str>, session, stage| LinkedWork {
                    reference: reference.map(str::to_string),
                    title: title.into(),
                    url: url.map(str::to_string),
                    session,
                    stage,
                };
                let full = SessionContext {
                    work: Some(Work {
                        current: Some(CurrentItem {
                            item: WorkItem {
                                reference: Some("#514".into()),
                                title: "Add a context panel".into(),
                                url: Some("https://github.com/me/app/issues/514".into()),
                            },
                            blocked_by: vec![linked(Some("#500"), "Keep the relations", Some("https://github.com/me/app/issues/500"), Some(9), Some(ShownStage::Implementing))],
                            blocks: vec![linked(None, "Tidy up", None, None, Some(ShownStage::Blocked)), linked(Some("#530"), "Show it on the phone", Some("https://github.com/me/app/issues/530"), None, None)],
                            plan: Some("https://github.com/me/app/issues/514#issuecomment-1".into()),
                            pull_request: None,
                            children: vec![
                                WorkChild {
                                    work: linked(Some("#531"), "Read the relations", Some("https://github.com/me/app/issues/531"), None, Some(ShownStage::Shipped)),
                                    progress: ChildProgress::Done,
                                    pull_request: Some(PullRequest {
                                        number: 570,
                                        url: "https://github.com/me/app/pull/570".into(),
                                        state: Some(PullState::Merged),
                                        checks: None,
                                    }),
                                },
                                WorkChild {
                                    work: linked(Some("#532"), "Draw the panel", None, None, None),
                                    progress: ChildProgress::Open,
                                    pull_request: None,
                                },
                            ],
                        }),
                        branch: Some(BranchRow::Working {
                            name: "514-context".into(),
                            target: "main".into(),
                        }),
                        history: Some(WorkHistory {
                            items: vec![
                                HistoryItem {
                                    work: linked(Some("#500"), "First", Some("https://github.com/me/app/issues/500"), None, Some(ShownStage::Shipped)),
                                    pull_requests: vec![PullRequest {
                                        number: 501,
                                        url: "https://github.com/me/app/pull/501".into(),
                                        state: Some(PullState::Merged),
                                        checks: None,
                                    }],
                                    state: HistoryState::Finished {
                                        changed_at: Some(1_793_000_000_000),
                                    },
                                },
                                HistoryItem {
                                    work: linked(Some("#510"), "Second", None, None, Some(ShownStage::Ready)),
                                    pull_requests: vec![],
                                    state: HistoryState::Open,
                                },
                                HistoryItem {
                                    work: linked(Some("#514"), "Add a context panel", Some("https://github.com/me/app/issues/514"), None, Some(ShownStage::Implementing)),
                                    pull_requests: vec![
                                        PullRequest {
                                            number: 560,
                                            url: "https://github.com/me/app/pull/560".into(),
                                            state: Some(PullState::Merged),
                                            checks: None,
                                        },
                                        PullRequest {
                                            number: 563,
                                            url: "https://github.com/me/app/pull/563".into(),
                                            state: Some(PullState::Open),
                                            checks: Some(Checks::Passing),
                                        },
                                    ],
                                    state: HistoryState::Current,
                                },
                            ],
                            tasks: 3,
                            pull_requests: 3,
                        }),
                    }),
                    diff: Some(crate::project::diff::Diff {
                        base: "main".into(),
                        added: 412,
                        removed: 88,
                        files: 12,
                        uncommitted: 3,
                        listed: vec![crate::project::diff::FileDiff {
                            path: "src/a.rs".into(),
                            added: 201,
                            removed: 20,
                        }],
                        ahead: 4,
                        behind: 2,
                    }),
                    context: Some(ContextUse {
                        tokens: Some(412_000),
                        window: 1_000_000,
                        percent: Some(41.2),
                        total_tokens: 1_900_000,
                        cost: 4.12,
                        tool_calls: 86,
                        zone: Some(Zone::Normal),
                    }),
                    limits: Some(LimitsUse {
                        provider: "claude-code".into(),
                        five_hour: Some(WindowNow::Reset { at: 1_793_359_800 }),
                        weekly: Some(WindowNow::Used {
                            used: 81,
                            resets_at: Some(1_793_588_400),
                            zone: Zone::Warning,
                        }),
                        at: 1_793_350_000_000,
                        from_session: 9,
                        scope: Some("CLAUDE_CODE_OAUTH_TOKEN · ~/.config/fnox/config.toml".into()),
                    }),
                    project_apps: vec![
                        crate::project_apps::ShownProjectApp {
                            name: "web".into(),
                            state: crate::project_apps::State::Ready,
                            since: 1_793_350_000_000,
                            host: false,
                            address: Some("http://localhost:5173".into()),
                            opens: true,
                            output: None,
                            update: Some(crate::project_apps::ShownUpdate {
                                update: crate::xcode_app::Update::Reloaded {
                                    views: vec!["Card".into(), "Row".into()],
                                },
                                at: 1_793_350_020_000,
                            }),
                        },
                        crate::project_apps::ShownProjectApp {
                            name: "dev".into(),
                            state: crate::project_apps::State::Failed {
                                step: crate::project_apps::Step::Start,
                                reason: "its command ended with exit code 1".into(),
                            },
                            since: 1_793_350_030_000,
                            host: true,
                            address: None,
                            opens: false,
                            output: Some("error: Piton Dev didn't build".into()),
                            update: None,
                        },
                    ],
                    environment: Environment {
                        runtime: RuntimeDetails::Sandbox {
                            profile: "standard".into(),
                            presets: vec!["swift".into(), "rust".into()],
                        },
                        clients: vec![
                            ClientKind::App {
                                device: crate::config::Device::Mac,
                                name: Some("Studio".into()),
                            },
                            ClientKind::App {
                                device: crate::config::Device::Iphone,
                                name: None,
                            },
                            ClientKind::Attached,
                        ],
                        fnox: Fnox::On {
                            secrets: vec!["CLAUDE_CODE_OAUTH_TOKEN".into()],
                        },
                        mcp: crate::session::mcp_servers::shown(
                            &serde_json::from_str::<Vec<McpServer>>(
                                r#"[
                                    {"name":"github","file":"/Users/me/Projects/app/.piton/mcp.json","state":{"kind":"failed","error":"MCP request timed out after 60000ms","retry":"background"}},
                                    {"name":"linear","state":{"kind":"opening"}},
                                    {"name":"notes","state":{"kind":"disabled"}},
                                    {"name":"piton","state":{"kind":"connected","tools":7}},
                                    {"name":"radius","state":{"kind":"needs_sign_in","provider":"radius"}},
                                    {"name":"sentry","state":{"kind":"dropped"}},
                                    {"name":"slack","state":{"kind":"needs_sign_in"}}
                                ]"#,
                            )
                            .unwrap(),
                        ),
                    },
                    checked_at: Some(1_793_350_060_000),
                    problems: vec![Problem {
                        during: crate::session::context::During::Read,
                        role: crate::tracker::ListedRole::Forge,
                        message: "timed out".into(),
                    }],
                };
                json!([
                    {"type": "context", "session": 7, "context": full},
                    {"type": "context", "session": 8, "context": SessionContext::default()},
                ])
                .to_string()
            }),
            ("drafts.json", {
                use crate::{
                    daemon::{DraftAnswer, DraftNow, NewSessionDraft, ShownDraft, ShownDrafts},
                    session::{Draft, DraftKey, DraftTarget},
                };
                let key = |key: &str| DraftKey::parse(key).unwrap();
                let new = ShownDraft::NewSession(NewSessionDraft {
                    project: app_project(),
                    draft: Draft {
                        key: key("new-1"),
                        text: MessageText::read("/task #12 Fix login in [file: src/auth/login.rs] "),
                        images: vec![crate::session::attachments::Attachment {
                            id: "0f3a".into(),
                            mime_type: crate::session::attachments::ImageType::Png,
                            size: 2048,
                        }],
                        target: DraftTarget::NewSession {
                            project: crate::project::identity::ProjectOnHost {
                                id: app_project().id,
                                host: "0123456789abcdef0123456789abcdef".into(),
                            },
                            checkout: crate::session::NewCheckout::NewWorker,
                            runtime: SessionRuntime::Sandbox,
                            item: Some(crate::relations::TrackerItem {
                                id: "github:me/app#12".parse().unwrap(),
                                reference: Some("#12".into()),
                                title: "Fix login".into(),
                                url: None,
                            }),
                            choice: Default::default(),
                            gates: Default::default(),
                        },
                        updated_at: 6,
                    },
                });
                let typed = |text: &str| {
                    ShownDraft::Session(Draft {
                        key: key("composer-7"),
                        text: MessageText::read(text),
                        images: Vec::new(),
                        target: DraftTarget::Session { session: 7 },
                        updated_at: 4,
                    })
                };
                // As `apps/drafts.rs` sends them: all, then one that changed, and one that's gone.
                let mut all = json!(ShownDrafts {
                    drafts: vec![typed("and then"), new],
                    revision: 12,
                });
                all["type"] = json!("drafts");
                let change = |now, revision| DraftAnswer { now, revision }.in_reply(json!({"type": "draft"}));
                let changed = DraftNow::Draft(Box::new(typed("and then look")));
                let gone = DraftNow::Gone {
                    draft: Some(key("composer-7")),
                    session: Some(7),
                };
                json!([all, change(changed, 13), change(gone, 14)]).to_string()
            }),
            (
                "sessions.json",
                json!({"type":"sessions","sessions":entries,
                // Epic #10, headed by its chat 3, with its own earlier session 7, its Task #12's session 8, and parent
                // Task #13 (no chat yet) with its own session 9 and its subtask's session 10, nested.
                "groups": [crate::session::groups::SessionGroup {
                    parent: crate::session::groups::GroupParent {
                        id: "github:me/app#10".into(),
                        reference: Some("#10".into()),
                        title: "Login rework".into(),
                        kind: crate::relations::ParentKind::Epic,
                    },
                    chat: Some(3),
                    created_at: 1_793_330_000_000,
                    children: vec![
                        crate::session::groups::GroupChild::Session { session: 7 },
                        crate::session::groups::GroupChild::Session { session: 8 },
                        crate::session::groups::GroupChild::Group {
                            group: Box::new(crate::session::groups::SessionGroup {
                                parent: crate::session::groups::GroupParent {
                                    id: "github:me/app#13".into(),
                                    reference: Some("#13".into()),
                                    title: "Sessions API".into(),
                                    kind: crate::relations::ParentKind::Task,
                                },
                                chat: None,
                                created_at: 1,
                                children: vec![
                                    crate::session::groups::GroupChild::Session { session: 9 },
                                    crate::session::groups::GroupChild::Session { session: 10 },
                                ],
                            }),
                        },
                    ],
                }],
                // The Assistant (never used), a favorite project's chat running in session 11, and Epic #10's.
                "chats": [
                    crate::daemon::ChatEntry {
                        chat: 1,
                        subject: crate::chat::ChatSubject::App,
                        created_at: 1,
                        name: "Assistant".into(),
                        parent: None,
                        session: None,
                        message_at: None,
                        favorite: false,
                        gates: Default::default(),
                        // It follows the default, which names nothing: pi's.
                        models: crate::chat::models::ChatModelsView {
                            chosen: crate::chat::models::ChatModels::Default,
                            default: Default::default(),
                        },
                    },
                    crate::daemon::ChatEntry {
                        chat: 2,
                        subject: crate::chat::ChatSubject::Project { project: app_project() },
                        created_at: 1,
                        name: "app's agent".into(),
                        parent: None,
                        session: chat_session.clone(),
                        message_at: Some(1_793_350_000_000),
                        favorite: true,
                        gates: Default::default(),
                        // The user picked a level for this chat: its sessions keep it, whatever the default is.
                        models: crate::chat::models::ChatModelsView {
                            chosen: crate::chat::models::ChatModels::Own {
                                choice: crate::pi::models::ModelChoice {
                                    thinking: Some(crate::pi::models::ThinkingLevel::High),
                                    ..Default::default()
                                },
                            },
                            default: crate::pi::models::ModelChoice {
                                thinking: Some(crate::pi::models::ThinkingLevel::Low),
                                ..Default::default()
                            },
                        },
                    },
                    crate::daemon::ChatEntry {
                        chat: 3,
                        subject: crate::chat::ChatSubject::Parent {
                            project: app_project(),
                            item: crate::relations::TrackerItem {
                                id: "github:me/app#10".parse().unwrap(),
                                reference: Some("#10".into()),
                                title: "Login rework".into(),
                                url: None,
                            },
                        },
                        created_at: 1_793_330_000_000,
                        name: "Login rework".into(),
                        parent: Some(crate::relations::ParentKind::Epic),
                        session: None,
                        message_at: Some(1_793_340_000_000),
                        favorite: false,
                        models: crate::chat::models::ChatModelsView {
                            chosen: crate::chat::models::ChatModels::Default,
                            default: crate::pi::models::ModelChoice {
                                thinking: Some(crate::pi::models::ThinkingLevel::Low),
                                ..Default::default()
                            },
                        },
                        // Driven unattended: the user let this Epic's chat submit and ship on its own.
                        gates: Some(crate::session::gates::Gates {
                            plan: false,
                            submit: false,
                            ship: false,
                        }),
                    },
                ]})
                .to_string(),
            ),
            (
                "project-open.json",
                json!([
                    crate::daemon::ProjectOpen::Ready {
                        project: crate::daemon::OpenedProject {
                            defaults: Default::default(),
                            project: app_project(),
                            host: "0123456789abcdef0123456789abcdef".into(),
                            workflows: crate::daemon::WorkflowsState::Ready,
                            tracker: crate::daemon::TrackerState::Available,
                            first_open: false,
                        },
                    },
                    crate::daemon::ProjectOpen::Ready {
                        project: crate::daemon::OpenedProject {
                            defaults: Default::default(),
                            project: project_ref(2, "/Users/me/Projects/new"),
                            host: "0123456789abcdef0123456789abcdef".into(),
                            workflows: crate::daemon::WorkflowsState::NotSetUp,
                            tracker: crate::daemon::TrackerState::None,
                            first_open: true,
                        },
                    },
                ])
                .to_string(),
            ),
            (
                "projects.json",
                json!(crate::daemon::Projects {
                    favorites: vec![crate::daemon::ProjectEntry {
                        path: "/Users/me/Projects/app".into(),
                        name: "app".into(),
                        state: crate::daemon::ProjectState::Available,
                    }],
                    recent: vec![crate::daemon::ProjectEntry {
                        path: "/Users/me/old".into(),
                        name: "old".into(),
                        state: crate::daemon::ProjectState::Unavailable {
                            reason: "/Users/me/old isn't in a configured project folder".into(),
                        },
                    }],
                })
                .to_string(),
            ),
            (
                "project-sessions.json",
                json!(crate::daemon::ProjectHistory {
                    sessions: vec![
                        crate::daemon::ProjectHistoryEntry::Session {
                            key: 11,
                            title: Some("Fix login".into()),
                            checkout: crate::session::ListedCheckout::Worker { name: "fix-login".into() },
                            updated_at: 5,
                            flag: None,
                        },
                        crate::daemon::ProjectHistoryEntry::Archived {
                            key: 14,
                            title: Some("Old work".into()),
                            worker: "old-work".into(),
                            updated_at: 4,
                            flag: on_hold(),
                        },
                        crate::daemon::ProjectHistoryEntry::File {
                            file: "/Users/me/.config/pi/agent/sessions/--app--/old.jsonl".into(),
                            title: None,
                            checkout: crate::session::ListedCheckout::Source,
                            updated_at: 3,
                        },
                        crate::daemon::ProjectHistoryEntry::Chat {
                            chat: 4,
                            name: "Endless chats".into(),
                            parent: Some(crate::relations::ParentKind::Epic),
                            updated_at: 2,
                            flag: None,
                        },
                    ],
                    has_more: true,
                })
                .to_string(),
            ),
            (
                "worker-delete-check.json",
                json!(crate::daemon::DeleteCheckReply::Ready(Box::new(crate::daemon::DeleteCheck {
                    worker: crate::daemon::DeleteCheckWorker {
                        name: "fix-login".into(),
                        path: "/Users/me/Projects/app.workers/fix-login".into(),
                        label: Some("Fix login".into()),
                    },
                    sessions: vec![
                        crate::daemon::DeleteCheckSession {
                            key: 7,
                            title: Some("Fix login".into()),
                            now: crate::daemon::SessionNow::Working,
                            fate: crate::daemon::SessionFate::Archived,
                            flag: on_hold(),
                            unsent: None,
                            conversation: None,
                            newest: None,
                        },
                        crate::daemon::DeleteCheckSession {
                            key: 11,
                            title: None,
                            now: crate::daemon::SessionNow::Stopped,
                            fate: crate::daemon::SessionFate::Archived,
                            flag: None,
                            unsent: None,
                            conversation: None,
                            newest: None,
                        },
                        crate::daemon::DeleteCheckSession {
                            key: 15,
                            title: None,
                            now: crate::daemon::SessionNow::Stopped,
                            fate: crate::daemon::SessionFate::Removed,
                            flag: None,
                            unsent: Some(crate::project::deletion::SeenPrompt { session: 15, content: "8899aabbccddeeff".into() }),
                            conversation: None,
                            newest: None,
                        },
                    ],
                    chat: Some(crate::daemon::DeleteCheckChat {
                        chat: 4,
                        name: "Fix login".into(),
                        now: crate::daemon::SessionNow::Idle,
                        fate: crate::daemon::ChatFate::History,
                        flag: None,
                        session: None,
                    }),
                    leftovers: crate::project::Leftovers {
                        review: Some(crate::project::UnpublishedReview {
                            number: 12,
                            work: "rebase",
                        }),
                        changes: crate::project::Found::Listed {
                            first: vec![
                                crate::project::ChangedFile {
                                    path: "src/login.rs".into(),
                                    change: crate::project::FileChange::Changed,
                                },
                                crate::project::ChangedFile {
                                    path: "docs/sign-in.md".into(),
                                    change: crate::project::FileChange::Renamed {
                                        from: "docs/login.md".into(),
                                    },
                                },
                            ],
                            total: 5,
                        },
                        commits: crate::project::Found::Unreadable {
                            message: "bad object HEAD".into(),
                        },
                        fingerprint: String::new(),
                        edits: String::new(),
                    },
                    children: vec![crate::daemon::DeleteCheckChild {
                        worker: crate::daemon::DeleteCheckWorker {
                            name: "oauth".into(),
                            path: "/Users/me/Projects/app.workers/oauth".into(),
                            label: Some("OAuth".into()),
                        },
                        reference: Some("#13".into()),
                        unfinished: true,
                        sessions: vec![crate::daemon::DeleteCheckSession {
                            key: 21,
                            title: Some("OAuth".into()),
                            now: crate::daemon::SessionNow::NeedsInput,
                            fate: crate::daemon::SessionFate::Archived,
                            flag: None,
                            unsent: None,
                            conversation: None,
                            newest: None,
                        }],
                        chat: None,
                        leftovers: crate::project::Leftovers {
                            review: None,
                            changes: crate::project::Found::Listed {
                                first: Vec::new(),
                                total: 0,
                            },
                            commits: crate::project::Found::Listed {
                                first: vec![crate::project::UnpushedCommit {
                                    hash: "abc1234".into(),
                                    subject: "Add OAuth".into(),
                                }],
                                total: 1,
                            },
                            fingerprint: String::new(),
                            edits: String::new(),
                        },
                    }],
                    seen: crate::project::deletion::DeleteSeen {
                        contents: crate::project::deletion::SeenContents {
                            folder: crate::project::deletion::FolderOnDisk::made_up(171981172, 1_767_254_400_123_456_789),
                            sessions: vec![
                                crate::project::deletion::SeenSession {
                                    key: 7,
                                    conversation: Some("/Users/me/.pi/agent/sessions/app/7.jsonl".into()),
                                    newest: Some(1_767_254_400_000),
                                },
                                crate::project::deletion::SeenSession {
                                    key: 15,
                                    conversation: None,
                                    newest: None,
                                },
                            ],
                            unsent: vec![crate::project::deletion::SeenPrompt {
                                session: 15,
                                content: "8899aabbccddeeff".into(),
                            }],
                            chat: Some(crate::project::deletion::SeenChat { chat: 4, session: Some(9) }),
                            busy: vec![7],
                            flagged: Vec::new(),
                            work: crate::project::deletion::SeenWork {
                                leftovers: "0123456789abcdef".into(),
                                edits: "00112233445566ff".into(),
                                working: true,
                            },
                        },
                        children: vec![crate::project::deletion::SeenWorker {
                            path: "/Users/me/Projects/app.workers/oauth".into(),
                            contents: crate::project::deletion::SeenContents {
                                folder: crate::project::deletion::FolderOnDisk::made_up(171981173, 1_767_254_401_123_456_789),
                                sessions: vec![crate::project::deletion::SeenSession {
                                    key: 21,
                                    conversation: Some("/Users/me/.pi/agent/sessions/app/21.jsonl".into()),
                                    newest: Some(1_767_254_400_000),
                                }],
                                unsent: Vec::new(),
                                chat: None,
                                busy: vec![21],
                                flagged: Vec::new(),
                                work: crate::project::deletion::SeenWork {
                                    leftovers: "fedcba9876543210".into(),
                                    edits: "ff66554433221100".into(),
                                    working: false,
                                },
                            },
                        }],
                    },
                })))
                .to_string(),
            ),
            (
                "project-workers.json",
                json!({"workers": [crate::daemon::ProjectWorker {
                    id: crate::project::identity::FolderId(4),
                    name: "fix-login".into(),
                    path: "/Users/me/Projects/app.workers/fix-login".into(),
                    label: "Fix login".into(),
                    item_id: Some("github:me/app#12".into()),
                    base: crate::project::Base::Recorded { branch: "main".into() },
                }]})
                .to_string(),
            ),
            (
                "notification.json",
                json!({"type": "notification", "notification": crate::notifications::LocalNotification::from(
                    crate::notifications::Notification {
                        host: "0123456789abcdef0123456789abcdef".into(),
                        session: 7,
                        chat: Some(3),
                        at: 5,
                        title: "Fix login".into(),
                        subtitle: "app · #12".into(),
                        message: crate::notifications::Message {
                            body: "Worker wasn't deleted: no".into(),
                            action: crate::notifications::Action::Open,
                        },
                    }
                )})
                .to_string(),
            ),
            (
                "daemon.json",
                json!({"type": "daemon", "state": crate::apps::DaemonState {
                    // Fixed: the real one changes with every commit.
                    version: "0.1.0 (abc1234)".into(),
                    host_id: "0123456789abcdef0123456789abcdef".into(),
                    keep_awake: true,
                    push_notifications: true,
                    badge: 3,
                    awake: true,
                    sessions: 2,
                    logging: crate::logging::State {
                        policy: crate::logging::Policy::Debug {
                            expiration: crate::logging::Expiration::Until { unix_ms: 1234 },
                        },
                        default: crate::logging::Mode::Info,
                    },
                    settings: {
                        use crate::apps::{
                            AppliesInfo, SettingEffectiveOption, SettingEntryInfo, SettingInfo, SettingLocation, SettingOptionSource,
                            SettingOverridden, SettingPlace, SettingsSection, ValueType,
                        };
                        use crate::config::{DeviceSection, Scope, Sharing};
                        let setting = |scope, key: &str, value, placement, value_type, applies| SettingInfo {
                            key: key.to_string(),
                            scope,
                            value,
                            location: SettingLocation::File { placement },
                            value_type,
                            applies,
                            place: SettingPlace { section: SettingsSection::Projects, subsection: "Projects", advanced: false, widget: None },
                            title: "Folders",
                            description: None,
                            warning: None,
                            sorted: None,
                        };
                        // Settings > Workspace and Workflows as the daemon lists them, from files that set some, and General's
                        // Login Shell and backups.
                        let workspace = {
                            use crate::integrations::{IntegrationState, Integrations, OffReason};
                            let dir = tempfile::tempdir().unwrap();
                            let paths = crate::config::Paths { home: dir.path().to_path_buf(), global: dir.path().join("piton") };
                            std::fs::create_dir_all(&paths.global).unwrap();
                            std::fs::write(
                                paths.global.join("config.host.toml"),
                                "[workspace.runs.verbs]\ncustom = [[\"Brewing coffee\", \"Brewed coffee\"], [\"Herding cats\", \"Herded cats\"]]\n\
                                 [workspace.widgets.context.zones]\nwarning = 75\n",
                            )
                            .unwrap();
                            std::fs::write(
                                paths.global.join("config.client.toml"),
                                "[workspace.widgets]\nshown = [\"limits\", { name = \"work\", extended = true }, \"diff\"]\n",
                            )
                            .unwrap();
                            let off = || IntegrationState::Off(OffReason::Disabled);
                            let tools = Integrations { mise: off(), fnox: off(), fnox_daemon: Default::default(), tailscale: off() };
                            crate::apps::SettingsSnapshot::new(&paths, &tools)
                                .info(crate::config::Device::Mac)
                                .into_iter()
                                .filter(|setting| {
                                    matches!(setting.place.section, SettingsSection::Workspace | SettingsSection::Workflows)
                                        || matches!(setting.key.as_str(), "daemon.login_shell" | "backups.folder")
                                })
                                .collect::<Vec<_>>()
                        };
                        let mut settings = vec![
                            SettingInfo {
                                place: SettingPlace { section: SettingsSection::General, subsection: "Daemon", advanced: false, widget: None },
                                title: "Keep Mac Awake",
                                ..setting(Scope::Host, "daemon.keep_awake", json!(true), Some(Sharing::Local), ValueType::Bool, AppliesInfo::Live)
                            },
                            SettingInfo {
                                sorted: Some(vec![0]),
                                ..setting(Scope::Host, "projects.folders", json!(["~/Projects"]), Some(Sharing::Shared), ValueType::TextList { merge: crate::apps::SettingMerge::Whole }, AppliesInfo::Live)
                            },
                            SettingInfo {
                                place: SettingPlace { section: SettingsSection::Pi, subsection: "Command", advanced: false, widget: None },
                                title: "Arguments",
                                ..setting(Scope::Host, "pi.args", json!("-v --name 'two words'"), Some(Sharing::Shared), ValueType::CommandLine, AppliesInfo::Live)
                            },
                            setting(
                                Scope::Host,
                                "logging.default_level",
                                json!("info"),
                                None,
                                ValueType::Choice {
                                    options: {
                                        const LEVELS: [crate::config::Choice; 2] =
                                            [crate::config::Choice::plain("info"), crate::config::Choice::described("debug", "Every request")];
                                        &LEVELS
                                    },
                                },
                                AppliesInfo::Live,
                            ),
                            setting(Scope::Host, "approvals.timeout", json!("never"), Some(Sharing::Shared), ValueType::Duration { never: true }, AppliesInfo::Live),
                            setting(Scope::Host, "pi.stop.kill_after", json!("3s"), None, ValueType::Duration { never: false }, AppliesInfo::Live),
                            setting(
                                Scope::Project,
                                "chats.assistant.context_budget",
                                json!("window"),
                                None,
                                ValueType::IntegerOrWord {
                                    min: 10_000,
                                    max: 1_000_000,
                                    step: 10_000,
                                    unit: Some("tokens"),
                                    start: 100_000,
                                    number_title: "Tokens",
                                    word: crate::config::Choice { title: Some("Model's Window"), ..crate::config::Choice::plain("window") },
                                },
                                AppliesInfo::Live,
                            ),
                            setting(
                                Scope::Host,
                                "logging.file",
                                json!("/Users/me/.local/state/piton/logs/daemon/current.log"),
                                None,
                                ValueType::Text,
                                AppliesInfo::Restart { pending: false },
                            ),
                            SettingInfo {
                                location: SettingLocation::Devices {
                                    sections: [(DeviceSection::Default, json!("Inter")), (DeviceSection::Ipad, json!("Berkeley Mono"))].into(),
                                    section: Some(DeviceSection::Default),
                                },
                                ..setting(Scope::Client, crate::apps::TEXT_FONT, json!("Inter"), None, ValueType::Text, AppliesInfo::Live)
                            },
                            SettingInfo {
                                location: SettingLocation::Devices { sections: Default::default(), section: None },
                                ..setting(Scope::Client, crate::apps::CODE_FONT, json!(null), None, ValueType::Text, AppliesInfo::Live)
                            },
                            SettingInfo {
                                location: SettingLocation::Devices {
                                    sections: [(DeviceSection::Mac, json!("midnight"))].into(),
                                    section: Some(DeviceSection::Mac),
                                },
                                ..setting(Scope::Client, "appearance.dark_palette", json!("midnight"), None, ValueType::Text, AppliesInfo::Live)
                            },
                            SettingInfo {
                                location: SettingLocation::Entries {
                                    entries: vec![SettingEntryInfo {
                                        entry: ".build".into(),
                                        value: json!(".build"),
                                        placement: Sharing::Shared,
                                        overridden: SettingOverridden::No,
                                        options: Vec::new(),
                                    }],
                                },
                                ..setting(Scope::Project, "workers.clone.skipped_paths", json!([".build"]), None, ValueType::TextList { merge: crate::apps::SettingMerge::PerEntry }, AppliesInfo::Live)
                            },
                            SettingInfo {
                                location: SettingLocation::Entries {
                                    entries: vec![
                                        SettingEntryInfo {
                                            entry: "~/x".into(),
                                            value: json!("write"),
                                            placement: Sharing::Local,
                                            overridden: SettingOverridden::No,
                                            options: Vec::new(),
                                        },
                                        SettingEntryInfo {
                                            entry: "~/x".into(),
                                            value: json!("read"),
                                            placement: Sharing::Shared,
                                            overridden: SettingOverridden::Whole,
                                            options: Vec::new(),
                                        },
                                    ],
                                },
                                ..setting(
                                    Scope::Project,
                                    "sandbox.filesystem",
                                    json!({ "~/x": "write" }),
                                    None,
                                    ValueType::Map { values: &crate::config::FileAccess::CHOICES, placeholder: "~/path" },
                                    AppliesInfo::Live,
                                )
                            },
                            SettingInfo {
                                location: SettingLocation::Entries {
                                    entries: vec![
                                        SettingEntryInfo {
                                            entry: "pi-claude-code".into(),
                                            value: json!({ "name": "pi-claude-code", "login": "token" }),
                                            placement: Sharing::Local,
                                            overridden: SettingOverridden::No,
                                            options: vec![SettingEffectiveOption {
                                                key: "login",
                                                set: Some("token".into()),
                                                value: "token".into(),
                                                source: SettingOptionSource::Local,
                                            }],
                                        },
                                        SettingEntryInfo {
                                            entry: "pi-claude-code".into(),
                                            value: json!({ "name": "pi-claude-code", "login": "keychain" }),
                                            placement: Sharing::Shared,
                                            overridden: SettingOverridden::Options { keys: vec!["login".into()] },
                                            options: vec![SettingEffectiveOption {
                                                key: "login",
                                                set: Some("keychain".into()),
                                                value: "token".into(),
                                                source: SettingOptionSource::Local,
                                            }],
                                        },
                                    ],
                                },
                                ..setting(
                                    Scope::Project,
                                    "sandbox.presets",
                                    json!([{ "name": "pi-claude-code", "login": "token" }]),
                                    None,
                                    ValueType::ChoiceList { choices: &crate::config::Preset::CHOICES },
                                    AppliesInfo::Live,
                                )
                            },
                            SettingInfo {
                                place: SettingPlace { section: SettingsSection::Sessions, subsection: "Defaults", advanced: false, widget: None },
                                title: "Models",
                                ..setting(
                                    Scope::Project,
                                    "sessions.defaults.models",
                                    json!({ "kind": "profile", "name": "work", "choice": { "model": "p/a", "thinking": "high", "reviewers": [{ "kind": "follow" }] } }),
                                    Some(Sharing::Shared),
                                    ValueType::Models,
                                    AppliesInfo::Live,
                                )
                            },
                            SettingInfo {
                                location: SettingLocation::Entries {
                                    entries: vec![SettingEntryInfo {
                                        entry: "work".into(),
                                        value: json!({ "model": "p/a", "thinking": "high", "reviewers": [{ "kind": "follow" }] }),
                                        placement: Sharing::Shared,
                                        overridden: SettingOverridden::No,
                                        options: Vec::new(),
                                    }],
                                },
                                place: SettingPlace { section: SettingsSection::Sessions, subsection: "Model Profiles", advanced: false, widget: None },
                                title: "Profiles",
                                ..setting(
                                    Scope::Project,
                                    "models.profiles",
                                    json!({ "work": { "model": "p/a", "thinking": "high", "reviewers": [{ "kind": "follow" }] } }),
                                    None,
                                    ValueType::ModelProfiles,
                                    AppliesInfo::Live,
                                )
                            },
                            SettingInfo {
                                location: SettingLocation::Entries {
                                    entries: vec![SettingEntryInfo {
                                        entry: "on_hold".into(),
                                        value: json!({ "name": "On Hold", "short": "Hold", "color": "yellow" }),
                                        placement: Sharing::Shared,
                                        overridden: SettingOverridden::No,
                                        options: Vec::new(),
                                    }],
                                },
                                place: SettingPlace { section: SettingsSection::Sessions, subsection: "Flags", advanced: false, widget: None },
                                title: "Flags",
                                ..setting(
                                    Scope::Host,
                                    "sessions.flags",
                                    json!({ "on_hold": { "name": "On Hold", "short": "Hold", "color": "yellow" } }),
                                    None,
                                    ValueType::Flags {
                                        colors: &crate::session::flag::FlagColor::CHOICES,
                                        priorities: &crate::session::flag::FlagPriority::CHOICES,
                                        defaults: &crate::session::flag::DEFAULTS,
                                    },
                                    AppliesInfo::Live,
                                )
                            },
                            SettingInfo {
                                warning: Some("tailscale is enabled ([integrations.tailscale] enabled = true) but \"tailscale\" isn't installed".into()),
                                place: SettingPlace { section: SettingsSection::Connection, subsection: "Tailscale", advanced: false, widget: None },
                                title: "Tailscale",
                                description: Some("Serve the apps on this Mac's tailnet addresses"),
                                ..setting(Scope::Host, "integrations.tailscale.enabled", json!(true), Some(Sharing::Shared), ValueType::Bool, AppliesInfo::Restart { pending: false })
                            },
                            SettingInfo {
                                place: SettingPlace { section: SettingsSection::Connection, subsection: "Tailscale", advanced: true, widget: None },
                                title: "Port",
                                ..setting(Scope::Host, "integrations.tailscale.port", json!(9000), Some(Sharing::Shared), ValueType::Integer { min: 1, max: 65535, step: 1, unit: None }, AppliesInfo::Restart { pending: true })
                            },
                        ];
                        settings.extend(workspace);
                        settings
                    },
                    settings_sections: crate::apps::settings_sections(crate::config::Device::Mac),
                    session_flags: kinds.offered(),
                    status_labels: crate::session::status_labels::StatusLabels::new(
                        toml::from_str("ready = \"Your turn\"").unwrap(),
                    ),
                    // Every block field, a sequence written in another spelling (read back canonically), and `false`.
                    keyboard_shortcuts: toml::from_str::<crate::config::model_client_file_for_tests::ClientFile>(
                        "[[keyboard.shortcuts]]\nbindings = { \"command+k\" = \"app.open_command_palette\", \"command+p\" = false }\n\n\
                         [[keyboard.shortcuts]]\ncontext = [\"session_list\"]\ndevice = \"ipad\"\n\
                         bindings = { j = \"app.select_next_session\", \"Command+J x\" = \"app.stop_session\", h = \"app.flag_session_as.on_hold\" }\n\n\
                         [[keyboard.shortcuts]]\ncontext = [\"picker\", \"project_picker\"]\n\
                         bindings = { return = { project = \"project_picker.choose_project\", folder = false } }\n",
                    )
                    .unwrap()
                    .keyboard
                    .shortcuts,
                    // The built-in theme with Midnight for dark, and a theme whose selection can't be used, listed.
                    theme: {
                        let catalog = crate::config::ThemeCatalog::new([(
                            "neon".to_string(),
                            "name = \"Neon\"\n[palettes.day]\nname = \"Day\"\nappearance = \"light\"\n".to_string(),
                        )])
                        .unwrap();
                        // Overrides in effect for Piton with Midnight: one for every theme (per device), one for Piton,
                        // one for Midnight; Neon's waits in the file, unlisted.
                        let appearance: crate::config::AppearanceGroup = toml::from_str(
                            "mode = \"system\"\ndark_palette = \"midnight\"\n\
                             [tokens]\n\"space.m\" = { default = 12, mac = 14 }\n\
                             [overrides.piton.tokens]\n\"control.icon.weight\" = \"bold\"\n\
                             [overrides.piton.palettes.midnight]\n\"color.accent.fg\" = \"#7AE7FF\"\n\
                             [overrides.neon.palettes.day]\n\"color.accent.fg\" = \"#0055FF\"\n",
                        )
                        .unwrap();
                        let resolved = crate::config::resolve_theme(
                            &catalog,
                            &appearance.selection(crate::config::Device::Mac),
                            crate::config::Device::Mac,
                        );
                        crate::apps::ThemeState {
                            customizations: crate::apps::theme_customizations(
                                &appearance,
                                resolved.as_ref().unwrap(),
                                crate::config::Device::Mac,
                            ),
                            resolved: resolved.map_err(|e| e.to_string()),
                            contrast: vec!["Night: labels and hints reads at 3.1:1 (needs 4.5:1)".to_string()],
                            themes: catalog.summaries(),
                            tokens: crate::apps::theme_tokens(),
                        }
                    },
                    settings_error: None,
                    backup_problem: Some("Today's backup in /Volumes/Backup failed: the folder isn't there".into()),
                    credential_refresh: crate::daemon::CredentialRefresh::Waiting {
                        secrets: crate::daemon::CredentialSecrets::Named {
                            names: vec!["GITHUB_TOKEN".into()],
                        },
                        sessions: vec![crate::daemon::CredentialSession {
                            session: 2,
                            title: Some("Fix login".into()),
                            status: SessionStatus::Working,
                        }],
                    },
                }})
                .to_string(),
            ),
            (
                "credentials.json",
                json!({
                    "list": crate::daemon::CredentialListing::Ready {
                        secrets: vec![crate::daemon::CredentialInUse {
                            secret: "GITHUB_TOKEN".into(),
                            sessions: vec![1, 2],
                        }],
                        sessions: vec![
                            crate::daemon::CredentialSession {
                                session: 1,
                                title: Some("Add search".into()),
                                status: SessionStatus::Idle,
                            },
                            crate::daemon::CredentialSession {
                                session: 2,
                                title: None,
                                status: SessionStatus::NeedsInput,
                            },
                        ],
                    },
                    "own": crate::daemon::CredentialListing::Ready { secrets: vec![], sessions: vec![] },
                    "off": crate::daemon::CredentialListing::FnoxOff,
                    "busy": crate::daemon::CredentialReply::Busy {
                        sessions: vec![crate::daemon::CredentialSession {
                            session: 2,
                            title: None,
                            status: SessionStatus::Working,
                        }],
                    },
                    "done": crate::daemon::CredentialReply::Done(crate::daemon::CredentialOutcome {
                        restarted: vec![1],
                        failed: vec![crate::daemon::CredentialFailed {
                            session: 2,
                            message: "launch: pi exited".into(),
                        }],
                    }),
                    "ended": crate::daemon::CredentialRefresh::Ended(crate::daemon::CredentialOutcome {
                        restarted: vec![1, 2],
                        failed: vec![],
                    }),
                    "restarting": crate::daemon::CredentialRefresh::Restarting,
                    "canceled": crate::daemon::CredentialRefresh::Canceled,
                    "none": crate::daemon::CredentialRefresh::None,
                })
                .to_string(),
            ),
            (
                "restart.json",
                json!({
                    "restarted": crate::daemon::Restarted::Restarted,
                    "unfinished": crate::daemon::Restarted::Unfinished(crate::session::Unfinished {
                        working: true,
                        needs_input: false,
                        queued: 2,
                    }),
                })
                .to_string(),
            ),
            (
                // Durations as `runs::human` words them, for PitonKit's own (a running call's time ticks on the client).
                "durations.json",
                Value::Array(
                    [0, 4, 59, 60, 63, 3_600, 30_420, 86_400, 183_600]
                        .map(|secs| json!([secs, crate::session::runs::human(std::time::Duration::from_secs(secs))]))
                        .to_vec(),
                )
                .to_string(),
            ),
            (
                // A session's previews, one page's data, and what the conversation has of a shown revision.
                "previews.json",
                {
                    use crate::{
                        previews::{
                            Content, Preview, Revision, Variant,
                            comments::{Comment, CommentState, SizeName, ViewSize},
                        },
                        target::{Bounds, Element, Target},
                    };
                    let comment = |number, target, state| Comment {
                        number,
                        revision: 1,
                        variant: 0,
                        size: ViewSize {
                            name: SizeName::Mobile,
                            width: 390.0,
                            height: 844.0,
                        },
                        target,
                        text: "Bigger".into(),
                        at: 1_700_000_010_000,
                        state,
                    };
                    let at = 1_700_000_020_000;
                    let save = Target::Element(Element {
                        on: crate::target::ElementOn::Page {
                            tag: "button".into(),
                            selector: "#save".into(),
                        },
                        value: None,
                        role: Some("button".into()),
                        name: Some("Save".into()),
                        test_id: Some("save".into()),
                        text: Some("Save".into()),
                        bounds: Bounds {
                            x: 8.0,
                            y: 16.5,
                            width: 80.0,
                            height: 32.0,
                        },
                    });
                    let point = Target::Position {
                        on: crate::target::Surface::Page,
                        x: 12.0,
                        y: 300.0,
                    };
                    let variant = |name: &str| Variant {
                        name: name.into(),
                        content: Content::Page,
                    };
                    let shown = crate::session::tool_view::ToolView::Preview {
                        preview: 3,
                        revision: 2,
                        title: "Settings page".into(),
                        variants: vec!["Cards".into(), "List".into()],
                    };
                    json!({
                        "previews": [Preview {
                            id: 3,
                            title: "Settings page".into(),
                            seen: 1,
                            revisions: vec![
                                Revision {
                                    number: 1,
                                    at: 1_700_000_000_000,
                                    variants: vec![variant("Cards")],
                                },
                                Revision {
                                    number: 2,
                                    at: 1_700_000_060_000,
                                    variants: vec![variant("Cards"), variant("List")],
                                },
                            ],
                            comments: vec![
                                comment(
                                    1,
                                    save,
                                    CommentState::Answered {
                                        at,
                                        revision: 2,
                                        text: "Made it 20% wider".into(),
                                    },
                                ),
                                comment(2, point.clone(), CommentState::Sent { at }),
                                comment(3, point, CommentState::Draft),
                            ],
                        }],
                        "page": {"data": "PHA+SGk8L3A+"},
                        "view": shown,
                        "action": ToolAction::Showed { title: "Settings page".into() },
                        "subject": crate::session::question::Subject::Preview {
                            preview: 3,
                            revision: 2,
                            title: "Settings page".into(),
                        },
                    })
                    .to_string()
                },
            ),
            (
                // A search's results, one for each place a session is found in, and what Find and locating a message answer.
                "search.json",
                {
                    use crate::daemon::{ResultPlace, SearchResult, SearchResults};
                    let result = |place, role, project: Option<&str>| SearchResult {
                        session: 7,
                        place,
                        title: project.map(|_| "Test builds".into()),
                        project: project.map(|path| project_ref(3, path)),
                        message: search::MessageRef {
                            role,
                            at: 1_700_000_000_000,
                        },
                        text: "…get signing past the firewall?".into(),
                    };
                    let file = ResultPlace::File {
                        file: "/s/old.jsonl".into(),
                        resumable: true,
                    };
                    json!({
                        "results": SearchResults {
                            results: vec![
                                result(ResultPlace::Session, search::Role::User, Some("/p/app")),
                                result(ResultPlace::Chat { chat: 3 }, search::Role::Agent, None),
                                result(ResultPlace::Archived, search::Role::User, Some("/p/app")),
                                result(file, search::Role::Agent, Some("/p/app")),
                            ],
                            words: vec!["firewall".into(), "sign".into()],
                            more: true,
                            reading: false,
                        },
                        "matches": [crate::daemon::Match { item: 4, count: 2 }],
                    })
                    .to_string()
                },
            ),
            (
                // What a prompt box offers of the project's agents, a message that references two, and where one is found.
                "agents.json",
                {
                    use crate::{
                        daemon::{FoundSession, ResultPlace},
                        messages::{
                            Recipient,
                            agents::{AgentEntry, AgentKind, AgentName, AgentState},
                        },
                        relations::TrackerItem,
                    };
                    let item = |reference: &str, title: &str| TrackerItem {
                        id: format!("github:o/r{reference}").parse().unwrap(),
                        reference: Some(reference.into()),
                        title: title.into(),
                        url: None,
                    };
                    let agent = |address, kind, name: &str, state| AgentEntry {
                        address,
                        kind,
                        name: AgentName::of(name),
                        item: None,
                        worker: None,
                        state,
                    };
                    let chat = |chat| Recipient::Chat { chat };
                    let session = |session| Recipient::Session { session };
                    let written = "Ask [agent: #12 Fix login, session:87] and [agent: Offline, chat:4]";
                    json!({
                        "agents": [
                            agent(chat(1), AgentKind::ProjectChat, "kiddo's agent", AgentState::Idle),
                            AgentEntry {
                                item: Some(item("#9", "Offline")),
                                ..agent(chat(4), AgentKind::ParentChat, "Offline", AgentState::Stopped)
                            },
                            agent(session(5), AgentKind::Thread, "Pricing", AgentState::Stopped),
                            AgentEntry {
                                item: Some(item("#12", "Fix login")),
                                worker: Some("12-fix-login".into()),
                                ..agent(session(87), AgentKind::Session, "#12 Fix login", AgentState::Working)
                            },
                        ],
                        "composed": MessageText::read(written),
                        "references": written_in(written),
                        "found": FoundSession {
                            session: 87,
                            place: ResultPlace::Archived,
                            title: Some("Fix login".into()),
                            project: Some(project_ref(5, "/p/kiddo")),
                        },
                    })
                    .to_string()
                },
            ),
            (
                // The names `[keyboard]` takes, for PitonKit to check against its own context, action, modifier, and
                // key enums.
                "keyboard.json",
                json!({
                    "contexts": crate::config::KEYBOARD_CONTEXTS,
                    "row_kinds": crate::config::KEYBOARD_ROW_KINDS
                        .iter()
                        .map(|(context, kinds)| (*context, *kinds))
                        .collect::<std::collections::BTreeMap<_, _>>(),
                    "actions": crate::config::KEYBOARD_ACTIONS,
                    // What each action does, and the context it runs in, from its name.
                    "descriptions": crate::config::KEYBOARD_ACTIONS
                        .iter()
                        .map(|name| {
                            let action = crate::config::ActionName::parse(name).unwrap();
                            (
                                (*name).to_string(),
                                json!({"context": action.context(), "description": action.description()}),
                            )
                        })
                        .collect::<serde_json::Map<String, Value>>(),
                    "modifiers": crate::config::Modifier::ALL.map(crate::config::Modifier::name),
                    "keys": crate::config::KEY_NAMES,
                })
                .to_string(),
            ),
            // One question of each shape: pi's dialogs, a change, and a form with every field.
            ("questions.json", questions_fixture()),
            (
                // Code as it travels: every meaning in order, a run of each; and a diff with marks.
                "code.json",
                json!({
                    "meanings": crate::code::Meaning::ALL.map(crate::code::Meaning::name),
                    "code": crate::code::Highlighted {
                        lines: vec![
                            crate::code::Meaning::ALL
                                .iter()
                                .map(|meaning| crate::code::Run {
                                    text: meaning.name().to_string(),
                                    meaning: Some(*meaning),
                                })
                                .collect(),
                            Vec::new(),
                            vec![crate::code::Run {
                                text: "plain é👋".to_string(),
                                meaning: None,
                            }],
                        ],
                    },
                    "diff": crate::code::diff(
                        &crate::code::Highlighted::plain("a\nb\nc\nlet x = 1;\nd\n"),
                        &crate::code::Highlighted::plain("a\nb\nc\nlet x = 2;\nlet y = 3;\nd\n"),
                        1,
                    ),
                })
                .to_string(),
            ),
            (
                "replies.jsonl",
                [
                    json!({"type":"reply","id":"r1","ok":true,"data":{}}),
                    json!({"type":"reply","id":2,"ok":true,"data":{"session":entries[1]}}),
                    json!({"type":"reply","id":"r3","ok":false,"error":"no live session 9"}),
                    json!({"type":"reply","id":"r4","ok":false,"error":"that question was already answered or expired"}),
                ]
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
            ),
        ];
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../apps/packages/PitonKit/Tests/Fixtures");
        let write = std::env::var_os("PITON_WRITE_FIXTURES").is_some();
        let mut stale = Vec::new();
        for (name, content) in files {
            // Pretty-print single objects for readable diffs; JSONL stays one object per line.
            let content = match name.ends_with(".json") {
                true => serde_json::to_string_pretty(&serde_json::from_str::<Value>(&content).unwrap()).unwrap() + "\n",
                false => content + "\n",
            };
            let path = dir.join(name);
            if write {
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(&path, &content).unwrap();
            } else if std::fs::read_to_string(&path).ok().as_deref() != Some(content.as_str()) {
                stale.push(name);
            }
        }
        // Bundled with PitonKit, written the same way so the apps' offline state is the daemon's by construction: the
        // built-in theme (what the apps draw with before a host has ever sent one), and Settings' sections (what the
        // phone lists before it has an address).
        let resources =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../apps/packages/PitonKit/Sources/Resources");
        let theme = crate::config::resolve_theme(
            &crate::config::ThemeCatalog::built_in(),
            &crate::config::AppearanceGroup::default().selection(crate::config::Device::Mac),
            crate::config::Device::Mac,
        )
        .unwrap();
        let bundled = [
            ("built-in-theme.json", serde_json::to_string_pretty(&theme).unwrap()),
            // Each device's list: the sections a device shows before any host has sent its own.
            (
                "settings-sections.json",
                serde_json::to_string_pretty(&serde_json::json!({
                    "mac": crate::apps::settings_sections(crate::config::Device::Mac),
                    "iphone": crate::apps::settings_sections(crate::config::Device::Iphone),
                    "ipad": crate::apps::settings_sections(crate::config::Device::Ipad),
                }))
                .unwrap(),
            ),
        ];
        for (name, content) in bundled {
            let content = content + "\n";
            let path = resources.join(name);
            if write {
                std::fs::create_dir_all(&resources).unwrap();
                std::fs::write(&path, &content).unwrap();
            } else if std::fs::read_to_string(&path).ok().as_deref() != Some(content.as_str()) {
                stale.push(name);
            }
        }
        assert!(
            stale.is_empty(),
            "stale protocol fixtures {stale:?}: run `PITON_WRITE_FIXTURES=1 cargo test fixtures` in cli/ and update PitonKit"
        );
    }

    /// Questions as `view` clients get them, one of each shape a client draws.
    fn questions_fixture() -> String {
        use crate::session::question::{Question, Shown, extension::Dialog};
        let by_pi = |mut record: Value| {
            record["type"] = json!("extension_ui_request");
            record["id"] = json!("d");
            Dialog::of_record(record.as_object().unwrap()).unwrap().question()
        };
        let review = crate::agent::write_review(
            std::path::Path::new("/w/.piton/config.toml"),
            crate::agent::Controls::Sandbox,
            None,
            "a = 1\n",
        );
        let form: Question = serde_json::from_value(json!({
            "class": "input", "title": "Use this setup?", "asker": {"kind": "agent", "reason": "You asked me to set it up."},
            "subject": {"kind": "tool_call", "tool": "merge", "server": "github", "arguments": {"number": "896"}},
            "notes": [{"text": "Everything is filled in."}, {"text": "It loses work.", "tone": "loss"}],
            "fields": [
                {"id": "project", "label": "Project", "kind": "choice", "own": true, "chosen": {"option": "new"}, "options": [
                    {"id": "new", "label": "New: Piton", "description": "Private", "recommended": true, "reveals": {
                        "title": "Create this setup?",
                        "fields": [{"id": "visible", "label": "Visible to", "kind": "choice",
                            "chosen": {"option": "added"}, "options": [{"id": "added", "label": "Only people you add"}]}]
                    }},
                    {"id": "roadmap", "label": "Roadmap"}
                ]},
                {"id": "labels", "label": "Labels", "kind": "choices", "chosen": ["kind"],
                    "options": [{"id": "kind", "label": "Kind of work"}, {"id": "gate", "label": "Gate"}]},
                {"id": "rules", "label": "Rules", "kind": "text", "value": "", "placeholder": "Your rules", "multiline": true},
                {"id": "statuses", "label": "Statuses", "kind": "settings", "settings": [
                    {"id": "done", "label": "Done", "options": [{"id": "d", "label": "Done"}], "chosen": {"option": "d"}},
                    {"id": "review", "label": "In review", "own": true, "options": [], "chosen": {"own": "Looking"}}
                ]}
            ],
            "answers": [{"answer": "send", "label": "Continue"}, {"answer": "dismiss", "label": "Set up later"}]
        }))
        .unwrap();
        let save: Question = serde_json::from_value(json!({
            "class": "approval", "title": "Save this setup?", "asker": {"kind": "extension"},
            "subject": {"kind": "changes", "files": [
                {"path": "/w/.piton/config.local.toml", "language": "toml",
                    "notes": [{"text": "This file can loosen the sandbox.", "tone": "warning"}]},
                {"path": "/w/.gitignore"}
            ]},
            "answers": [{"answer": "once", "label": "Save"}, {"answer": "deny", "label": "Deny", "reason": true}]
        }))
        .unwrap();
        let remote = |used_for: &str| {
            json!({"used_for": used_for, "address":
                "https://ghe.acme.com/acme/app.git"})
        };
        let agreement = crate::agent::agreement_question::Asked {
            subject: serde_json::from_value(json!({
                "kind": "service", "role": "forge", "host": "ghe.acme.com",
                "repository": {"owner": "acme", "repo": "app"}, "variable": "GHE_TOKEN",
                "remotes": {"source": {"kind": "origin", "remotes": [remote("fetch"), remote("push")]}}
            }))
            .unwrap(),
            asks: crate::agent::agreement_question::Asks::Allow,
            project: "/p/app".into(),
            reply: tokio::sync::oneshot::channel().0,
        };
        let place = crate::tracker::connection::TrackerPlace::github("acme/app");
        let connection = crate::agent::agreement_question::Asked {
            subject: crate::agreements::Subject::Connection(crate::tracker::connection::Proposal::for_tests(place)),
            asks: crate::agent::agreement_question::Asks::Connect {
                shown: "x".into(),
                over: None,
            },
            project: "/p/app".into(),
            reply: tokio::sync::oneshot::channel().0,
        };
        let questions = [
            by_pi(json!({"method": "select", "title": "Pick one", "options": ["alpha", "beta"]})),
            by_pi(json!({"method": "confirm", "title": "Delete it?", "message": "3 files"})),
            by_pi(json!({"method": "input", "title": "Sign in\nhttps://example.com/start", "placeholder": "Address"})),
            crate::agent::write_question(&review, crate::agent::Controls::Sandbox),
            form,
            save,
            agreement.question(),
            connection.question(),
        ];
        let shown: Vec<Shown> = questions
            .into_iter()
            .enumerate()
            .map(|(at, question)| Shown {
                id: format!("q{at}"),
                question,
                deadline: None,
                waiting: 0,
            })
            .collect();
        serde_json::to_string(&shown).unwrap()
    }

    /// Items covering every grouping case, and the entries the core makes of them (each as its items' ids): PitonKit's
    /// grouping is checked against it, so the apps draw the entries the windows count.
    fn entries_fixture() -> String {
        let mut view = View::with_id(9, ViewId::new(1_700_000_000_000_002));
        let call = |id: &str| json!({"type":"toolCall","id":id,"name":"bash","arguments":{"command":"ls"}});
        let agent = |content: Value| json!({"type":"message_end","message":{"role":"assistant","content":content}});
        apply_all(
            &mut view,
            vec![
                json!({"type":"message_end","message":{"role":"user","content":"go"}}),
                // A silent message and its calls, and another inside the same run.
                agent(json!([call("a"), call("b")])),
                agent(json!([call("c")])),
                // Text ends the run; its own call starts the next.
                agent(json!([{"type":"text","text":"Done."}, call("d")])),
                // An error shows something of its own.
                json!({"type":"message_end","message":{"role":"assistant","content":[],"errorMessage":"overloaded"}}),
                agent(json!([call("e")])),
                json!({"type":"extension_error","extensionPath":"x","error":"boom"}),
                // Silent messages with no call after them stand alone: an empty text block is no text.
                agent(json!([{"type":"text","text":""}])),
                agent(json!([{"type":"thinking","thinking":"hm"}])),
                json!({"type":"message_end","message":{"role":"user","content":"again"}}),
            ],
        );
        json!({"items": view.items, "entries": entries::spans(&view.items)}).to_string()
    }

    /// The chat extension's carry-over is a typed item with its exchanges, live and rebuilt from its entry; any other
    /// custom message passes through; a chat view numbers from its base and keeps it across a rebuild.
    #[test]
    fn a_carry_over_is_its_own_item_and_a_chat_view_numbers_from_its_base() {
        let details = json!({"exchanges": [{"user": "hi", "assistant": "hello"}], "ended": 5});
        let mut view = View::numbered_from(1, chat_base(1));
        apply_all(
            &mut view,
            vec![
                json!({"type":"message_end","message":{"role":"custom","customType":"piton-chat-carry-over",
                    "content":"<previous_conversation>","display":true,"details":details,"timestamp":6}}),
                json!({"type":"message_end","message":{"role":"custom","customType":"other","content":"x",
                    "display":true,"timestamp":7}}),
            ],
        );
        let items = view.snapshot(50)["items"].clone();
        assert_eq!(items[0]["type"], "carry_over");
        assert_eq!(items[0]["exchanges"][0]["assistant"], "hello");
        assert_eq!(items[0]["ended"], 5);
        assert_eq!(items[0]["id"], chat_base(1), "numbered from the chat's base");
        assert_eq!(items[1]["type"], "other");
        view.begin_reset();
        view.finish_reset(
            &entries(vec![
                json!({"type":"custom_message","id":"a","parentId":null,"customType":"piton-chat-carry-over",
                "content":"<previous_conversation>","display":true,"details":details,"timestamp":6}),
            ]),
            &[],
        );
        let rebuilt = view.snapshot(50);
        assert_eq!(rebuilt["items"][0]["type"], "carry_over");
        assert!(
            rebuilt["items"][0]["id"].as_u64().unwrap() >= chat_base(1),
            "still in its range"
        );
        assert_eq!(rebuilt["first_id"], chat_base(1));
        // A rotation numbers the next conversation from the next base.
        view.number_next_from(chat_base(2));
        view.begin_reset();
        view.finish_reset(&entries(vec![]), &[]);
        // The chain learns of the rotation after the rebuild: a change, so watchers get a snapshot that says so.
        assert!(view.set_earlier(true));
        assert!(!view.set_earlier(true), "no change, no new snapshot");
        let next = view.snapshot(50);
        assert_eq!(next["first_id"], chat_base(2));
        assert_eq!(next["has_more"], true, "the earlier sessions are there");
    }

    #[test]
    fn conversation_history_pages_backwards() {
        let mut view = View::new(1);
        for i in 0..10 {
            apply_all(
                &mut view,
                vec![json!({"type":"message_end","message":{"role":"user","content":format!("m{i}"),"timestamp":i}})],
            );
        }
        let snap = view.snapshot(3);
        assert_eq!(snap["has_more"], true);
        let first = snap["items"][0]["id"].as_u64().unwrap();
        let page = view.conversation_history(first, 5);
        assert_eq!(page["items"].as_array().unwrap().len(), 5);
        assert_eq!(page["has_more"], true);
        assert_eq!(page["items"][4]["content"], "m6");
    }

    /// A busy turn's run is one entry: the window opens with the turns before it, not only the run.
    #[test]
    fn windows_count_entries() {
        let mut view = View::new(1);
        let mut records = Vec::new();
        for turn in 0..3 {
            records.push(json!({"type":"message_end","message":{"role":"user","content":format!("turn {turn}")}}));
            let calls: Vec<Value> = (0..60)
                .map(|n| json!({"type":"toolCall","id":format!("t{turn}-{n}"),"name":"bash","arguments":{"command":"ls"}}))
                .collect();
            records.push(json!({"type":"message_end","message":{"role":"assistant","content":calls}}));
            records.push(
                json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"done"}]}}),
            );
        }
        apply_all(&mut view, records);
        // Per turn: the prompt, a silent message with its 60 calls (one entry), the answer.
        assert_eq!(view.items.len(), 3 * 63);
        let snap = view.snapshot(4);
        let items = snap["items"].as_array().unwrap();
        assert_eq!(items.len(), 1 + 62 + 1, "the previous answer, then the last turn");
        assert_eq!(items[1]["type"], "user");
        assert_eq!(snap["has_more"], true);
        assert_eq!(view.snapshot(50)["items"].as_array().unwrap().len(), 3 * 63);
        assert_eq!(view.snapshot(50)["has_more"], false);
        // A page before a call inside the last run: the rest of the run, then the entries before it.
        let inside = items[30]["id"].as_u64().unwrap();
        let page = view.conversation_history(inside, 2);
        let page = page["items"].as_array().unwrap();
        assert_eq!(
            page.len(),
            1 + 28,
            "the prompt, and the run's silent message and calls before the cut"
        );
        assert_eq!(page[0]["type"], "user");
    }
}
