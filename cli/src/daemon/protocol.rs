//! Messages between the daemon and its local clients (`piton attach`, the CLI) over the Unix socket.
//!
//! Every connection starts with one [`Hello`] line. After an `rpc` hello the client sends raw pi RPC lines and the
//! daemon sends tagged frames: `r<pi record>` or `c<AttachControl>`, one per line, so control messages never mix with
//! pi records on `piton attach`'s stdout. After a `control` hello the client sends one [`ControlRequest`] line and gets
//! one [`ControlResponse`] line.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::session::LiveInfo;

pub const PROTOCOL_VERSION: u32 = 1;

pub const FRAME_RECORD: u8 = b'r';
pub const FRAME_CONTROL: u8 = b'c';

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "protocol", rename_all = "snake_case")]
pub enum Hello {
    /// Raw pi RPC for a running session of the checkout `workspace` is in.
    Rpc {
        version: u32,
        workspace: PathBuf,
        #[serde(default)]
        client: Option<String>,
    },
    /// One control request and its response.
    Control { version: u32 },
    /// The native clients' protocol: requests with ids, replies, and pushed session-list and session-view updates.
    /// See [`ViewRequest`]. `device` decides which of the client file's device sections the connection sees.
    View {
        version: u32,
        #[serde(default)]
        client: Option<String>,
        device: crate::config::Device,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AttachControl {
    /// The connection joined this session.
    Welcome { session: u64 },
    /// The connection couldn't be set up; the daemon closes it.
    Error { message: String },
    /// The checkout has no running session to join (or the one resuming there failed); the daemon closes the connection.
    /// `piton attach` exits 3, like a pi that ended: there's nothing to reconnect to.
    NoSession { message: String },
    /// The connection ends; the daemon closes it.
    End {
        reason: EndReason,
        #[serde(default)]
        stderr: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    /// The session's pi ended (terminated or crashed). `piton attach` exits 3.
    PiExited,
    /// The daemon is shutting down. `piton attach` exits 1, so clients reconnect later.
    DaemonShutdown,
    /// The daemon is restarting the session on its file. `piton attach` exits 1, so clients reconnect
    /// and join the resumed session.
    Restart,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlRequest {
    List,
    /// Creates a session through the creation route (`piton start`), as the apps do, without the roots' limit.
    Create(super::route::CreateRequest),
    /// Saves a new session's prompt as a draft the apps show (`piton start --draft`), without the roots' limit.
    Draft {
        target: super::drafts::TargetRequest,
        text: String,
    },
    Stop {
        /// pi session id, session file, or piton session key.
        session: String,
    },
    WorkerCreate(crate::project::CreateRequest),
    WorkerList {
        /// The source checkout or any of its workers.
        source: PathBuf,
    },
    WorkerDelete {
        path: PathBuf,
        /// Delete despite uncommitted changes, unpushed commits, or flagged sessions.
        #[serde(default)]
        force: bool,
        /// Delete a parent's worker with its children's workers (refused with their names without it).
        #[serde(default)]
        with_children: bool,
        /// What an earlier refusal was about, which the user answered with the flags: refused when it isn't that any more.
        #[serde(default)]
        seen: Option<crate::project::deletion::DeleteSeen>,
    },
    /// A workspace's trust state (`piton trust status`).
    TrustStatus {
        workspace: PathBuf,
        /// What the path stands for: its repository, or the settings of that folder for the projects below it.
        about: crate::config::TrustSubject,
    },
    /// Records the user's decision for a workspace's repository or a folder's settings, for what they were shown (`piton trust
    /// allow|deny`).
    TrustDecide {
        workspace: PathBuf,
        about: crate::config::TrustSubject,
        decision: crate::apps::TrustDecisionWire,
        /// The number of the repository they were shown.
        repository: u64,
        grants: crate::config::Grants,
    },
    /// Forgets the decision (`piton trust reset`): the next launch asks again.
    TrustReset {
        workspace: PathBuf,
        about: crate::config::TrustSubject,
    },
    /// The user says the project's local files are theirs (`piton trust reset --local-files`).
    TrustLocalFiles {
        workspace: PathBuf,
    },
    /// What the project's files propose and the user said to it (`piton agreements status`).
    AgreementsStatus {
        workspace: PathBuf,
    },
    /// The user's answer to the subject `id` names (`piton agreements allow|deny`): refused when nothing has it now.
    AgreementsAnswer {
        workspace: PathBuf,
        id: String,
        answer: crate::agreements::Answer,
    },
    /// Forgets the project's answers (`piton agreements reset`).
    AgreementsReset {
        workspace: PathBuf,
    },
    /// Where the project's connection to its tracker stands (`piton tracker status`).
    TrackerStatus {
        workspace: PathBuf,
    },
    /// Connects the project to the tracker that was shown, with what the user chose (`piton tracker connect`): refused when
    /// anything `id` names changed since.
    TrackerConnect {
        workspace: PathBuf,
        id: String,
        exchange: crate::tracker::connection::Exchange,
    },
    /// Ends the connection (`piton tracker disconnect`). Items and links stay.
    TrackerDisconnect {
        workspace: PathBuf,
    },
    /// Moves the project at `from` to `to`, or learns that the user did (`piton project move`).
    ProjectMove {
        from: PathBuf,
        to: PathBuf,
    },
    /// The host logging policy in effect (`piton logging status`, the collector).
    Logging,
    /// Switch host logging until the policy expires or the daemon restarts.
    SetLogging {
        policy: crate::logging::Policy,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlResponse {
    Sessions {
        sessions: Vec<LiveInfo>,
    },
    /// The created session's list entry.
    Created {
        session: Box<crate::session::SessionEntry>,
    },
    /// An Epic's or a parent Task's item: its first prompt went to the parent's chat.
    StartedInChat {
        chat: crate::chat::ChatId,
    },
    /// The saved draft.
    Drafted {
        draft: crate::session::Draft,
    },
    Stopped {
        forced: bool,
    },
    Worker {
        worker: crate::project::WorkerInfo,
    },
    Workers {
        workers: Vec<WorkerEntry>,
        /// Deleted workers whose files couldn't all be removed.
        not_removed: Vec<super::NotCleared>,
    },
    WorkerDeleted {
        /// Sessions that were running in the worker and got stopped.
        stopped: usize,
    },
    /// A worker operation was refused for a reason the caller can act on.
    WorkerRefused {
        refusal: crate::project::WorkerRefusal,
    },
    Logging {
        logging: crate::logging::State,
    },
    /// A launch needs the user's trust first.
    TrustNeeded {
        needed: crate::trust::TrustNeeded,
    },
    /// A repository's trust state, its source checkout, and its number, which an answer names: none when no answer can be
    /// kept.
    Trust {
        source: PathBuf,
        repository: Option<u64>,
        trust: crate::trust::TrustState,
    },
    /// A decision refused because the repository or its grants changed since they were shown: ask again with `trust`.
    TrustChanged {
        source: PathBuf,
        repository: u64,
        trust: crate::trust::TrustState,
    },
    Agreements {
        agreements: super::Agreements,
    },
    ProjectMoved {
        moved: super::ProjectMoved,
    },
    Tracker {
        tracker: Box<super::TrackerStatus>,
        /// What connecting changed besides: a rule that keeps the local settings out of Git.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerEntry {
    #[serde(flatten)]
    pub worker: crate::project::WorkerInfo,
    /// Live sessions in the worker.
    pub sessions: Vec<LiveInfo>,
}
