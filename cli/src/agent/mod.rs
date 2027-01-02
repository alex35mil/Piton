//! The bridge between a sandboxed agent and the daemon: what the agent may not change on its own, the one channel it
//! has to ask anyway, and how that request is answered.
//!
//! - [`command`]: which per-command entry a bash call gets, matched as the permissions extension matches.
//! - [`filter`]: the safe filters a granted command may be piped into and keep its grant.
//! - [`question`]: the block question for a command, typed, rendered per client protocol.
//! - [`run`]: where an approved command runs (a sandbox or the host), and running it.
//! - [`protected`]: which files are protected, and the Seatbelt rules every sandboxed launch carries for them.
//! - [`git`]: Git's hooks and configuration, which a sandboxed agent may not write.
//! - [`channel`]: the channel's contract: callers, their tokens and processes, requests, and who may send which.
//! - [`socket`]: `agent.sock`, the transport: identifies a request's caller and dispatches it.
//! - [`client`]: the Rust client of the channel, for `piton` running inside a session.
//! - [`facts`]: the session's view (runtime, kept grants, protected files, global tier, workspace), asked over the
//!   channel.
//! - [`sandbox_limits`]: what the session's sandbox closes, for what pi's process has run outside it.
//! - [`answer`]: the answers every approval-gated request shares.
//! - [`approval`]: anything else code in pi's process asks the user to approve: a permission prompt, a file review, a
//!   chat's memory change.
//! - [`write`]: a protected write, delete, or rename an agent asks for: the user's dialog, and the daemon's change once
//!   approved.
//! - [`save`]: several files code in pi's process asks to save with one approval, written all or none.
//! - [`lift`]: tokens that widen pi's live sandbox, and the addon pi consumes them with.
//! - [`workers`]: worker operations an agent asks for: `[workers.permissions]`, the user's questions, and the operation.
//! - [`relations`]: work relations the workflow tools record and read: workflow entities, pull requests, kept state.
//! - [`queue`]: the queue extension's requests: a message pi would have queued, and the one to hand pi at a boundary.
//! - [`chats`]: a chat session's requests: its chat's state, history search and reads, and memory.
//! - [`session_starts`]: sessions a chat's agent starts for the user: `[sessions.permissions]`, the user's question,
//!   and the start.
//! - [`failed_starts`]: an agent retries the failed start of a session it started or manages.
//! - [`merge_queue`]: an agent asks for its turn to merge into a branch, or leaves the line.
//! - [`messages`]: a message an agent sends to its parent or a child, or its answer to a question it got.
//! - [`items`]: the items of the agent's own project, read: the list, one, or a document.
//! - [`user_request`]: why the session's agent or workflow stops for the user.
//! - [`user_news`]: what the session's agent or workflow has to tell the user, though nothing is needed from them.
//! - [`subagents`]: what code in pi's process says of an agent it runs for the session, such as a reviewer.
//! - [`project_apps`]: the session's project apps: starting one, its output, and reloading, resetting, or stopping it.
//! - [`browser`]: the session's browser for web pages, and DevTools' messages to and from it.
//! - [`form`]: a form the agent or other code in pi's process asks the user to fill in, and its typed answer.
//! - [`previews`]: what the agent shows the user, for them to open.
//! - [`preview_picks`]: the agent needs one of its variants picked.
//! - [`config`]: configuration keys an agent or a process pi started asks to change: planned by the daemon, approved
//!   by the user as a protected write.

mod agent_conversations;
pub mod agreement_question;
pub mod answer;
pub mod approval;
pub mod block;
mod browser;
mod channel;
mod chats;
pub mod client;
mod command;
pub mod command_question;
pub mod config;
pub mod facts;
mod failed_starts;
mod filter;
pub mod form;
mod git;
mod items;
pub mod lift;
mod merge_queue;
mod messages;
pub mod open;
pub mod preview_picks;
mod previews;
mod processes;
pub mod project_apps;
mod protected;
pub mod queue;
pub(crate) mod relations;
pub mod run;
mod sandbox_limits;
pub mod save;
pub mod session_starts;
mod socket;
pub mod source_updates;
mod subagents;
mod user_news;
mod user_request;
pub mod workers;
mod write;

#[cfg(test)]
pub use self::run::{Ran, RanBy, RanRuntime};
pub use self::{
    channel::{LAUNCH_TOKEN_ENV, SOCKET_ENV, TOKEN_ENV, Tokens},
    command::{Matched, analyze, grant_for},
    git::{GitControl, GitControlEntry, UnknownGitDir},
    protected::{
        Controls, Protected, ProtectedFacts, ProtectedRoots, canonical_target, fixed_entries, fnox_folder, lexical,
        link_entries,
    },
    run::{Approved, Failed, PiShell, Received, Rerun, RunDecision, RunRequest, Runtime, Why, host_env},
    socket::{FILE, bind, random_hex, serve},
    write::{
        ChangeAnswer, ChangeOutcome, Entry, FileMode, ProtectedAsk, Removable, Removed, ReviewAnswer, WriteAnswer,
        WriteApproval, WriteDenial, WriteOutcome, WriteRequest, check_delete, check_rename, delete_question,
        read_bytes, read_change_answer, read_review_answer, read_write_answer, remove_entry, rename_entry,
        rename_question, write_approved, write_file, write_question, write_review,
    },
};
pub(crate) use self::{
    run::shell_word,
    write::{RenameFailed, Walk, can_put, can_rename, private_file, read_file, regular_file, rename_exclusive, walk},
};
