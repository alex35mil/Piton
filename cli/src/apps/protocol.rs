//! The native apps' `view` protocol: the requests a connection takes and the daemon-wide state it pushes. Carried over
//! the Unix socket (after a `view` hello) or the tailnet WebSocket.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{project::identity::ProjectId, session::message_text::MessageText};

/// A request on a `view` connection. Replies echo `id`: `{"type":"reply","id":..,"ok":true,"data":..}` or
/// `{"type":"reply","id":..,"ok":false,"error":..}`. Pushed lines have no id: `sessions` (the session list, after
/// `sessions.subscribe` and on every change), `snapshot`, and `change` (see crate::session's view). A `conversation.history` page is a reply's `data`, not a pushed line.
#[derive(Debug, Deserialize)]
pub struct ViewEnvelope {
    pub id: serde_json::Value,
    #[serde(flatten)]
    pub request: ViewRequest,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
pub enum ViewRequest {
    #[serde(rename = "sessions.list")]
    SessionsList,
    /// Every draft the apps show: `{drafts, revision}`. Also pushed as a `drafts` line after `sessions.subscribe`, then each
    /// change as a `draft` line.
    #[serde(rename = "drafts.list")]
    DraftsList,
    /// Daemon-wide state (keep-awake, settings). Also pushed as `daemon` lines after `sessions.subscribe`, on change.
    #[serde(rename = "daemon.state")]
    DaemonState,
    /// Change one setting: `key` (as written in its file) in the global file of `scope`. `value: null` returns it to
    /// the default. For `host` and `project`, `local` moves the key to the scope's `.local` file (`true`) or the shared
    /// one (`false`); omitted, it stays in the file that sets it. For `client`, `section` (required) is the device
    /// section to set or, with `null`, remove; setting one also removes the narrower sections that apply to this
    /// connection's device, so the chosen one is in effect there.
    #[serde(rename = "settings.set")]
    SettingsSet {
        scope: crate::config::Scope,
        key: String,
        value: serde_json::Value,
        #[serde(default)]
        local: Option<bool>,
        #[serde(default)]
        section: Option<crate::config::DeviceSection>,
    },
    /// Change one entry of a setting the global pair merges entry by entry (a `[sandbox]` map, `presets`,
    /// `workers.clone.skipped_paths`), in the file `file` names only: `{kind: "set", value}` (a map key's value, or the list item:
    /// its name or a table with its name and options), `{kind: "rename", to}`, `{kind: "remove"}`, or `{kind: "move"}`
    /// (to the other file). Replies with the new daemon state.
    #[serde(rename = "settings.entry")]
    SettingsEntry(crate::apps::SettingEntryRequest),
    /// Change bindings in the client file's `[[keyboard.shortcuts]]` blocks, in one write: every edit lands, or none.
    /// Each edit names its block's `context` and `device`, and which block: `"last"` (the last with exactly those, or
    /// a new one at the end) or `{"at": index}` (that block, which must still have exactly those). Each change sets a
    /// sequence to an action, to `false`, or removes it (`null`). Replies with the new daemon state.
    #[serde(rename = "keyboard.edit")]
    KeyboardEdit { edits: Vec<KeyboardBlockEditWire> },
    /// Switch host logging until the policy expires or the daemon restarts (`[logging] default_level` in `config.host.toml`
    /// is the default).
    #[serde(rename = "daemon.logging")]
    DaemonLogging { policy: crate::logging::Policy },
    /// Push the session list now and whenever it changes.
    #[serde(rename = "sessions.subscribe")]
    SessionsSubscribe,
    /// Every project under the configured roots, in their folders (`workspaces::Tree`).
    #[serde(rename = "workspaces.tree")]
    WorkspacesTree,
    /// Favorites and recent projects, each with whether sessions can start there.
    #[serde(rename = "projects.list")]
    ProjectsList,
    /// Adds a project to the host file's favorites, or removes it: by its folder, as the file has it.
    #[serde(rename = "project.favorite")]
    ProjectFavorite { project: PathBuf, favorite: bool },
    /// A project's workers, for the new-session sheet's checkout choice.
    #[serde(rename = "project.workers")]
    ProjectWorkers { project: ProjectId },
    /// A page of a project's stopped sessions, newest first: recorded ones, and pi's files no record has.
    #[serde(rename = "project.sessions")]
    ProjectSessions {
        project: ProjectId,
        /// Unix ms: only sessions older than this (the previous page's oldest `updated_at`).
        #[serde(default)]
        before: Option<u64>,
        #[serde(default)]
        limit: Option<usize>,
    },
    /// Opens a draft session in a project under the configured roots: replies with its list entry, or the
    /// repository's trust question first.
    #[serde(rename = "session.create")]
    SessionCreate(crate::daemon::SessionCreate),
    /// Saves a prompt box's text under the client's draft id: creates the draft, saves it, or (empty) deletes it. `at`
    /// is when the text was typed (Unix ms): an older save loses and the reply carries the kept draft.
    /// Every request that changes a draft replies what became of it: `{draft, revision}` or `{gone: {draft?, session?},
    /// revision}`.
    #[serde(rename = "draft.save")]
    DraftSave {
        draft: crate::session::DraftKey,
        target: crate::daemon::DraftTargetRequest,
        text: MessageText,
        at: u64,
    },
    /// Adds an image to a draft (`data` base64) as `image`, the client's id for it, creating the draft for `target` when
    /// needed: replies with the draft. Sent again with the same id, it adds nothing.
    #[serde(rename = "draft.attach")]
    DraftAttach {
        draft: crate::session::DraftKey,
        image: crate::session::attachments::ImageId,
        target: crate::daemon::DraftTargetRequest,
        mime_type: String,
        data: String,
        at: u64,
    },
    /// Removes one image from a draft: replies the draft, or that it's gone (no text, no images left). An image or draft
    /// already gone is done.
    #[serde(rename = "draft.detach")]
    DraftDetach {
        draft: crate::session::DraftKey,
        image: String,
    },
    /// One image of a draft: `{mime_type, data}` (base64).
    #[serde(rename = "draft.image")]
    DraftImage {
        draft: crate::session::DraftKey,
        image: String,
    },
    /// Changes what a new session's draft is for: where it runs, sandbox or host.
    #[serde(rename = "draft.retarget")]
    DraftRetarget {
        draft: crate::session::DraftKey,
        target: crate::daemon::DraftTargetRequest,
    },
    /// Opens a project's board: a `board` line with all of it, then a `board_change` line for each change. Again when it's
    /// open: everything is sent anew.
    #[serde(rename = "board.watch")]
    BoardWatch { project: ProjectId },
    #[serde(rename = "board.unwatch")]
    BoardUnwatch { project: ProjectId },
    /// Opens an item's page: an `item` line, then `item_change` lines.
    #[serde(rename = "item.watch")]
    ItemWatch { item: crate::work::ItemId },
    #[serde(rename = "item.unwatch")]
    ItemUnwatch { item: crate::work::ItemId },
    /// Items by number, reference, or words, in one project or all: `{items}`.
    #[serde(rename = "items.search")]
    ItemsSearch {
        query: String,
        #[serde(default)]
        project: Option<ProjectId>,
    },
    /// A change of the user's work, under the app's own `key` for it: one sent again is applied once. `{item}` once every
    /// open board and page was sent the change, or `{refused: {code, ...}, message}`.
    #[serde(rename = "work.change")]
    WorkChange {
        key: String,
        change: crate::daemon::WorkChange,
    },
    /// Who wrote each of a document's revisions, and when.
    #[serde(rename = "document.revisions")]
    DocumentRevisions { document: crate::work_files::DocumentId },
    /// One revision's text, from the byte `from` on: `{data, size}`, at most 4 MiB in base64, and how long all of it is.
    #[serde(rename = "document.text")]
    DocumentText {
        document: crate::work_files::DocumentId,
        revision: crate::work_files::RevisionNumber,
        #[serde(default)]
        from: usize,
    },
    /// A file of an item's work folder by its `content`, in pieces as `document.text`.
    #[serde(rename = "item.file")]
    ItemFile {
        content: String,
        #[serde(default)]
        from: usize,
    },
    /// The scratch files of an attempt whose item is finished, which the user can remove: `{scratch?: {folder, files, bytes}}`.
    #[serde(rename = "attempt.scratch")]
    AttemptScratch { attempt: crate::work::AttemptId },
    /// Removes them, when they're still what `attempt.scratch` answered: `{}`, also when they're gone already.
    #[serde(rename = "attempt.remove_scratch")]
    AttemptRemoveScratch {
        attempt: crate::work::AttemptId,
        seen: crate::work_files::Scratch,
    },
    /// A project chosen for a new session, by its folder (Piton may not know it yet): its trust question first, else what
    /// the new-session flow does next.
    #[serde(rename = "project.open")]
    ProjectOpen { project: PathBuf },
    /// Runs a failed session's steps again from the failed one, with the answers it needs.
    #[serde(rename = "session.retry")]
    SessionRetry {
        session: u64,
        #[serde(default, flatten)]
        answers: crate::daemon::RetryAnswers,
    },
    /// Resumes a stopped session by key, or a pi session file of a project that no record has.
    #[serde(rename = "session.resume")]
    SessionResume(ResumeTarget),
    /// Discards a draft or a failed first run; cancels a failed resume.
    #[serde(rename = "session.discard")]
    SessionDiscard { session: u64 },
    /// The models a session can use and what it starts with (`pi::models::ModelList`): a live session's from its pi,
    /// otherwise a new session's project (`target`, as a draft's) or a failed first run's (`session`), from pi's SDK
    /// where its sessions run.
    #[serde(rename = "models.list")]
    ModelsList(ModelsFor),
    /// What a prompt box offers after a `/` (`pi::commands::CommandList`): a live session's from its pi, otherwise what a
    /// session there would have.
    #[serde(rename = "commands.list")]
    CommandsList(PromptPlace),
    /// A complete model choice: a live session's pi takes Main's model and level and the session its reviewer; a
    /// failed first run saves it for its retry.
    #[serde(rename = "session.choose")]
    SessionChoose {
        session: u64,
        #[serde(flatten)]
        choice: crate::pi::models::ModelChoice,
    },
    /// The model a live session's pi answers with from its next turn. pi records it in the session, never its settings.
    /// The model is its own object: its `id` would be the request's at the top level.
    #[serde(rename = "session.set_reviewers")]
    SessionSetReviewers {
        session: u64,
        reviewers: crate::pi::models::Reviewers,
    },
    /// Which workflow gates wait for the user in a session, live or stopped. A chat's session follows its chat's
    /// (`chat.set_gates`).
    #[serde(rename = "session.set_gates")]
    SessionSetGates {
        session: u64,
        gates: crate::session::gates::Gates,
    },
    /// What the user does to one of a live session's MCP servers; a server is off for the session only.
    #[serde(rename = "session.mcp_server")]
    SessionMcpServer {
        session: u64,
        server: String,
        action: crate::session::mcp_servers::Action,
    },
    /// What the user does to one of a live session's project apps. Open opens it on this Mac.
    #[serde(rename = "session.project_app")]
    SessionProjectApp {
        session: u64,
        name: String,
        action: crate::daemon::ProjectAppAction,
    },
    #[serde(rename = "session.set_model")]
    SessionSetModel {
        session: u64,
        model: crate::pi::models::ModelRef,
    },
    /// The thinking level a live session's pi uses from its next turn, clamped to what the model supports.
    #[serde(rename = "session.set_thinking")]
    SessionSetThinking {
        session: u64,
        level: crate::pi::models::ThinkingLevel,
    },
    /// Renames a session in any state.
    #[serde(rename = "session.rename")]
    SessionRename { session: u64, title: String },
    /// Marks a session (a chat's too) unread, to keep it for later: `{}`. No device is notified. An app that shows it
    /// leaves it first, since a session on screen is read again when its user comes back.
    #[serde(rename = "session.mark_unread")]
    SessionMarkUnread { session: u64 },
    /// Flags a session (a chat's too) for the user, or changes its flag: `{}`. `kind` is one of
    /// `DaemonState::session_flags`; `note` is what it's for, empty or absent for none.
    #[serde(rename = "session.flag")]
    SessionFlag {
        session: u64,
        kind: crate::session::flag::FlagKey,
        #[serde(default)]
        note: String,
    },
    /// Clears a session's flag, if it has one: `{}`.
    #[serde(rename = "session.clear_flag")]
    SessionClearFlag { session: u64 },
    /// Gives every session flagged with `kind` the flag `with`, or clears it without one: `{}`. For a kind that's removed.
    #[serde(rename = "session.replace_flag")]
    SessionReplaceFlag {
        kind: crate::session::flag::FlagKey,
        #[serde(default)]
        with: Option<crate::session::flag::FlagKey>,
    },
    /// Deletes a session for good (its record and pi's file), or a pi session file of a project that no record has.
    #[serde(rename = "session.delete")]
    SessionDelete(ResumeTarget),
    /// What deleting a worker would do (`daemon::DeleteCheckReply`): `ready` with its sessions and the work it would
    /// lose, for the confirmation; `deleting` when it's being deleted already; `gone`.
    #[serde(rename = "worker.delete_check")]
    WorkerDeleteCheck { path: PathBuf },
    /// Deletes a worker the user confirmed: `seen` is the check's, refused with `changed` when the worker differs. Replies
    /// `deleting` once it's accepted (the session list shows how it goes on; sent again, it joins the same deletion), or
    /// `gone` when there's no such worker any more.
    #[serde(rename = "worker.delete")]
    WorkerDelete {
        path: PathBuf,
        seen: crate::project::deletion::DeleteSeen,
        /// Delete the worker's sessions too, with their pi files; otherwise their conversations are archived.
        #[serde(default)]
        delete_sessions: bool,
    },
    /// Keeps a worker whose deletion failed: its sessions are as they were, stopped. `{}`.
    #[serde(rename = "worker.keep")]
    WorkerKeep { path: PathBuf },
    /// Tries again to remove what's left of a deleted worker's files. `{}`: the session list shows how it goes on.
    #[serde(rename = "worker.clear")]
    WorkerClear { path: PathBuf },
    /// One list of the project's tracker's open items that no worker is for yet, for the creation route's tabs:
    /// `priority` or `recent`. Replies `workflows_off`, `no_tracker`, or `ready` with the items.
    #[serde(rename = "tracker.issues")]
    TrackerIssues {
        project: ProjectId,
        list: crate::tracker::List,
    },
    /// The open items of the project's tracker that `query` finds: the item a reference (`#12`, `ENG-12`) names, or
    /// a text search.
    #[serde(rename = "tracker.search")]
    TrackerSearch { project: ProjectId, query: String },
    /// The user's answer to a start refused with `trust_needed`: `trusted` or `declined`, for the repository and the grants
    /// they were shown (refused when either changed since). Replies with the repository's trust state.
    #[serde(rename = "trust.decide")]
    TrustDecide {
        workspace: PathBuf,
        /// What the question was about (`TrustNeeded::about` and `source`): one of the workspace's own.
        about: crate::config::TrustSubject,
        source: PathBuf,
        decision: TrustDecisionWire,
        repository: u64,
        grants: crate::config::Grants,
    },
    #[serde(rename = "session.stop")]
    SessionStop { session: u64 },
    /// Restarts a live session's pi on its file: `{state: "restarted"}` once it's live again. Without `interrupt`, one
    /// that would lose something isn't touched: `{state: "unfinished", working, needs_input, queued}`.
    #[serde(rename = "session.restart")]
    SessionRestart {
        session: u64,
        #[serde(default)]
        interrupt: bool,
    },
    /// pi summarizes the conversation now: `{}` once pi has it. Refused while the session works or asks something.
    #[serde(rename = "session.compact")]
    SessionCompact { session: u64 },
    /// The newest messages of any session, running or not, with every word of `query` (`daemon::SearchResults`).
    #[serde(rename = "sessions.search")]
    SessionsSearch { query: String },
    /// Where a `text`, or a search's `words`, is in a session's whole conversation, oldest first:
    /// `{matches: [{item, count}]}`.
    #[serde(rename = "conversation.find")]
    ConversationFind {
        session: u64,
        #[serde(flatten)]
        sought: crate::search::Sought,
    },
    /// The item that shows a message (a search result's `role` and `at`) in a session's conversation: `{item}`, null when
    /// the conversation doesn't have it.
    #[serde(rename = "conversation.locate")]
    ConversationLocate {
        session: u64,
        #[serde(flatten)]
        message: crate::search::MessageRef,
    },
    /// Watch one session: a snapshot (or, with `from`, a catch-up from the client's copy), then every change. One watch
    /// per session per connection; watching again replaces it. One no pi runs is read from its file: its snapshot has no
    /// state, and nothing follows it.
    #[serde(rename = "session.watch")]
    SessionWatch {
        session: u64,
        #[serde(default)]
        from: Option<ResumePoint>,
        #[serde(default)]
        limit: Option<usize>,
    },
    #[serde(rename = "session.unwatch")]
    SessionUnwatch { session: u64 },
    #[serde(rename = "conversation.history")]
    ConversationHistory {
        session: u64,
        before: u64,
        #[serde(default)]
        limit: Option<usize>,
    },
    #[serde(rename = "session.tool_output")]
    SessionToolOutput { session: u64, call_id: String },
    /// One image's data, by the id in its reference block (items and tool outputs never carry image data).
    #[serde(rename = "session.image")]
    SessionImage { session: u64, image: u64 },
    /// What a session's agent showed the user, oldest first: `{previews}` (`previews::Preview`). Running or not.
    #[serde(rename = "previews.list")]
    PreviewsList { session: u64 },
    /// One variant's page, by its place in its revision: `{data}`, its HTML in base64. The user opens it: the revision
    /// is seen from now on, on every device.
    #[serde(rename = "preview.page")]
    PreviewPage {
        preview: crate::previews::PreviewId,
        revision: crate::previews::RevisionNumber,
        variant: usize,
    },
    /// Begins a comment on a revision's variant, as a draft: `{number}`. `key` is the client's id for it: one sent twice
    /// is one comment. `picture`: the part it's about, a PNG in base64.
    #[serde(rename = "comment.add")]
    CommentAdd {
        preview: crate::previews::PreviewId,
        revision: crate::previews::RevisionNumber,
        variant: usize,
        key: crate::previews::comments::CommentKey,
        size: crate::previews::comments::ViewSize,
        target: Box<crate::target::Target>,
        text: String,
        picture: String,
    },
    /// A draft's text.
    #[serde(rename = "comment.edit")]
    CommentEdit {
        preview: crate::previews::PreviewId,
        number: crate::previews::comments::CommentNumber,
        text: String,
    },
    /// Deletes a draft.
    #[serde(rename = "comment.delete")]
    CommentDelete {
        preview: crate::previews::PreviewId,
        number: crate::previews::comments::CommentNumber,
    },
    /// Sends a preview's drafts to its session's agent, as one message from the user.
    #[serde(rename = "comments.send")]
    CommentsSend { preview: crate::previews::PreviewId },
    /// The diffs of the file changes a question is about, in its subject's order, highlighted
    /// (`session::file_change::FileDiff`), by the question's id.
    #[serde(rename = "session.file_review")]
    SessionFileReview { session: u64, question: String },
    /// An `edit` or `write` call's diff, highlighted (`session::file_change::FileDiff`), by its call id.
    #[serde(rename = "session.tool_diff")]
    SessionToolDiff { session: u64, call_id: String },
    /// The files of the checkout a prompt box's session has or will have (`project::files::Listing`): what the explorer shows,
    /// and what the box offers after an `@`.
    #[serde(rename = "files.list")]
    FilesList(PromptPlace),
    /// The agents a message in a prompt box can reference, which it offers after an `@` too:
    /// `{agents: [messages::agents::AgentEntry]}`.
    #[serde(rename = "agents.list")]
    AgentsList(PromptPlace),
    /// Where the apps find a referenced agent the session list doesn't have: `{found: daemon::FoundSession}`, null once it was
    /// deleted.
    #[serde(rename = "agent.find")]
    AgentFind { agent: crate::messages::Recipient },
    /// One file of the session's checkout, highlighted (`project::files::FileContent`), by its path from the checkout's top folder.
    /// `preview`: only its first lines.
    #[serde(rename = "session.file")]
    SessionFile {
        session: u64,
        path: String,
        #[serde(default)]
        preview: bool,
    },
    /// The checkout's unstaged and staged changes (`project::changes::Changes`).
    #[serde(rename = "session.changes")]
    SessionChanges { session: u64 },
    /// One file's diff, highlighted: its unstaged changes, its staged ones, or both.
    #[serde(rename = "session.change_diff")]
    SessionChangeDiff {
        session: u64,
        path: String,
        scope: crate::project::changes::Scope,
        #[serde(default)]
        preview: bool,
    },
    /// `code` highlighted as `language` (a Markdown fence's name, say): `{language?, text, runs?}`, plain when there is no
    /// language or no grammar for it. `language` in the reply is the one it resolved to.
    #[serde(rename = "code.highlight")]
    CodeHighlight {
        #[serde(default)]
        language: Option<String>,
        code: String,
    },
    /// Send a message. `message_id` is the client's id for it: a send repeated with the same id (a retry after the
    /// reply was lost) reaches pi once and gets the first one's reply.
    #[serde(rename = "session.send")]
    SessionSend {
        session: u64,
        message_id: String,
        text: MessageText,
        #[serde(default)]
        mode: SendModeWire,
        /// The prompt box's draft: its images go with the message.
        #[serde(default)]
        draft: Option<crate::session::DraftKey>,
    },
    #[serde(rename = "session.abort")]
    SessionAbort { session: u64 },
    /// Removes a queued message (the state's `queue`). Refused with a `code` (`already_sent`, `sending`,
    /// `being_edited`) when it can't be.
    #[serde(rename = "queue.remove")]
    QueueRemove { session: u64, message: u64 },
    /// Moves a queued message to the other lane (steer or follow-up), at that lane's end.
    #[serde(rename = "queue.switch")]
    QueueSwitch { session: u64, message: u64 },
    /// Opens a queued message in the session's prompt box: the box's draft (`draft`, the box's key) takes its text and
    /// images, and what the box had comes back when the edit ends. It's never sent while it's open; sending the box
    /// (`session.send`) sends it as edited.
    #[serde(rename = "queue.edit")]
    QueueEdit {
        session: u64,
        message: u64,
        draft: crate::session::DraftKey,
    },
    /// Leaves the edit: the message stays as it was, and the box gets back what it had.
    #[serde(rename = "queue.cancel_edit")]
    QueueCancelEdit {
        session: u64,
        draft: crate::session::DraftKey,
    },
    /// Sends a queued message now: first at the next boundary while the agent works, a run of its own when idle.
    #[serde(rename = "queue.send")]
    QueueSend { session: u64, message: u64 },
    /// Answer the question the state shows (`question`), by its id: `{answer, fields?, reason?}`, one of the answers it
    /// offers with the value of every field that shows. One that doesn't fit is refused, and the question stays.
    #[serde(rename = "session.answer")]
    SessionAnswer {
        session: u64,
        question: String,
        answer: crate::session::question::answer::Answer,
    },
    /// A plain yes to question `question`, from its notification: the question's first answer with what its fields open
    /// with, as it was asked. It never saves a rule or an entry. Refused once the question was answered or ended, or when it needs
    /// more than a yes.
    #[serde(rename = "session.approve")]
    SessionApprove { session: u64, question: String },
    /// The secrets the live sessions' fnox proxies use, each with its sessions: `fnox_off`, or `ready`.
    #[serde(rename = "credentials.list")]
    CredentialsList,
    /// Clears `secrets` from fnox's daemon and restarts the sessions that use them: `done` with the outcome when all
    /// are idle; `busy` with the busy ones when `wait` is false (nothing changed: ask, then send with `wait`);
    /// `waiting` when it waits for them (the daemon state shows it).
    #[serde(rename = "credentials.refresh")]
    CredentialsRefresh {
        secrets: crate::daemon::CredentialSecrets,
        #[serde(default)]
        wait: bool,
    },
    /// Cancels the refresh that waits. What was cleared stays cleared.
    #[serde(rename = "credentials.cancel")]
    CredentialsCancel,
    /// Opens the chat about `subject` (`{kind: "app"}`, `{kind: "project", project}`, `{kind: "parent", project, item}`): its
    /// state, with its session's entry once it has one. No pi starts. See "Chats" in docs/design.md.
    #[serde(rename = "chat.open")]
    ChatOpen {
        subject: crate::chat::ChatSubject<ProjectId>,
    },
    /// Sends a message to a chat: its session starts on the first one, resumes when stopped, and rotates first after the
    /// idle gap. `message_id` as in `session.send`; `draft` is the chat's prompt box (its images go with the message).
    #[serde(rename = "chat.send")]
    ChatSend {
        chat: crate::chat::ChatId,
        message_id: String,
        text: MessageText,
        /// As in `session.send`; a rotation happens only before a prompt to an idle session.
        #[serde(default)]
        mode: SendModeWire,
        #[serde(default)]
        draft: Option<crate::session::DraftKey>,
    },
    /// Stops the chat's session; it resumes on the next message.
    #[serde(rename = "chat.stop")]
    ChatStop { chat: crate::chat::ChatId },
    /// Clear Context: the Assistant's or a project's chat starts a new session now (refused for a parent's chat, and while it works).
    #[serde(rename = "chat.clear")]
    ChatClear { chat: crate::chat::ChatId },
    /// Which workflow gates wait for the user in the chat, kept until changed: `gates` has the changed ones, and the others
    /// stay as they are. Answers the chat's view.
    #[serde(rename = "chat.set_gates")]
    ChatSetGates {
        chat: crate::chat::ChatId,
        gates: crate::session::gates::GateChanges,
    },
    /// The chat's models: its own, kept until changed, or the configured default, followed as it changes. Every session it
    /// starts, resumes, or rotates to runs with them, and a live one takes them from its next turn. `over` is the default
    /// shown when the user changed a part of it: refused when the default is another now. Answers the chat's view.
    #[serde(rename = "chat.choose")]
    ChatChoose {
        chat: crate::chat::ChatId,
        models: crate::chat::models::ChatModels,
        #[serde(default)]
        over: Option<crate::pi::models::ModelChoice>,
    },
    /// The chat's essential memory: its entries, size, budget, and write mode.
    #[serde(rename = "chat.memory")]
    ChatMemory { chat: crate::chat::ChatId },
    /// Changes one memory entry as the user: `{kind: "add", text}`, `{kind: "replace", id, text}`, `{kind: "remove", id}`.
    #[serde(rename = "chat.memory_change")]
    ChatMemoryChange {
        chat: crate::chat::ChatId,
        change: crate::chat::memory::Change,
    },
    /// The exchange a memory entry cites: `{turn}` (`{turn, at, user, assistant}`), or `{}` for an entry the user wrote.
    #[serde(rename = "chat.memory_source")]
    ChatMemorySource { chat: crate::chat::ChatId, entry: u32 },
    /// Where this app's user is: what happens in a session they're looking at is held, and told only when they turn out
    /// not to have seen it. Holds until the next one, or the connection ends.
    #[serde(rename = "presence")]
    Presence { user: UserAtWire },
    /// Sends notifications to this device from now on: `device` is the app's own id for itself, `address` where Apple
    /// reaches it. Replies `{open, badge}` (`daemon::Registered`): the unread sessions whose notification still stands (any
    /// other the device still shows can go), and the number for the app's icon.
    #[serde(rename = "devices.register")]
    DevicesRegister {
        device: String,
        address: crate::notifications::relay::Address,
    },
    /// Sends this device no more notifications.
    #[serde(rename = "devices.unregister")]
    DevicesUnregister { device: String },
    /// Lists a chat in History again (a parent's, whose worker was deleted): `{}`.
    #[serde(rename = "chat.restore")]
    ChatRestore { chat: crate::chat::ChatId },
    /// Deletes a chat in History for good, with its conversation: `{}`.
    #[serde(rename = "chat.delete")]
    ChatDelete { chat: crate::chat::ChatId },
}

/// A client's copy of a session view: the view it's of, and the last change it has.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct ResumePoint {
    pub view: u64,
    pub seq: u64,
}

/// The prompt box something is listed for: a session's (live: its pi says; a first run not launched: its project), a
/// chat's (its live session's pi, else where it runs), or a new session's, by its target.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum PromptPlace {
    Session {
        session: u64,
    },
    Chat {
        chat: crate::chat::ChatId,
    },
    Target {
        target: Box<crate::daemon::DraftTargetRequest>,
    },
}

/// What `models.list` lists for: a prompt box, or the settings of no project (`{settings: "models"}`: the defaults and the
/// profiles).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ModelsFor {
    Prompt(PromptPlace),
    Settings { settings: ModelsSettings },
}

/// The settings that hold models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelsSettings {
    /// `[sessions.defaults] models` and `[models.profiles]`, in the global files.
    Models,
}

/// What `session.resume` resumes and `session.delete` deletes: a session by key, or a project's pi session file that
/// no record has.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ResumeTarget {
    Session { session: u64 },
    File { project: ProjectId, file: PathBuf },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustDecisionWire {
    Trusted,
    Declined,
}

/// One block's changes in `keyboard.edit`.
#[derive(Debug, Deserialize)]
pub struct KeyboardBlockEditWire {
    #[serde(default)]
    pub context: Vec<crate::config::ContextName>,
    #[serde(default)]
    pub device: Option<crate::config::BlockDevice>,
    pub block: KeyboardBlockWire,
    pub changes: Vec<KeyboardChangeWire>,
}

/// Which block a `keyboard.edit` entry changes.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyboardBlockWire {
    Last,
    At(usize),
}

impl From<KeyboardBlockEditWire> for crate::config::BlockEdit {
    fn from(wire: KeyboardBlockEditWire) -> Self {
        crate::config::BlockEdit {
            context: wire.context,
            device: wire.device,
            target: match wire.block {
                KeyboardBlockWire::Last => crate::config::BlockTarget::Last,
                KeyboardBlockWire::At(index) => crate::config::BlockTarget::At(index),
            },
            changes: wire.changes.into_iter().map(Into::into).collect(),
        }
    }
}

/// One change of `keyboard.edit`: `binding` is the key's whole new value, as the file takes it (an action's name,
/// `false`, or an object of row kinds), or `null` (remove the key).
#[derive(Debug, Deserialize)]
pub struct KeyboardChangeWire {
    pub sequence: crate::config::KeySequence,
    pub binding: Option<crate::config::Binding>,
}

impl From<KeyboardChangeWire> for crate::config::BindingChange {
    fn from(wire: KeyboardChangeWire) -> Self {
        let value = match wire.binding {
            Some(binding) => crate::config::BindingEdit::Set(binding),
            None => crate::config::BindingEdit::Remove,
        };
        crate::config::BindingChange {
            sequence: wire.sequence,
            value,
        }
    }
}

impl From<TrustDecisionWire> for crate::state::Decision {
    fn from(wire: TrustDecisionWire) -> Self {
        match wire {
            TrustDecisionWire::Trusted => crate::state::Decision::Trusted,
            TrustDecisionWire::Declined => crate::state::Decision::Declined,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendModeWire {
    /// A prompt when idle; a follow-up when the agent is working.
    #[default]
    Prompt,
    Steer,
    FollowUp,
}

/// Where an app's user is: `{"at": <session>}`, or `{"left": {"idle_ms": <since their last input>}}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserAtWire {
    /// At the session the app shows while it's in use.
    At(u64),
    Left {
        idle_ms: u64,
    },
}

/// Daemon-wide state for the apps.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DaemonState {
    /// `<package version> (<git commit>[-dirty])` of the running daemon.
    pub version: String,
    /// This host's identity, stable across restarts and kept by `piton state export|import`.
    pub host_id: String,
    /// Keep-awake is enabled (`daemon.keep_awake` in the host file): the Mac is held awake while sessions are live.
    pub keep_awake: bool,
    /// The user turned push on (`notifications.push.enabled` in the host file): each device registers for it.
    pub push_notifications: bool,
    /// The number on the app's icon: the unread sessions (`SessionEntry::unread`); on a phone, none while push is off.
    pub badge: usize,
    /// The assertion is held right now (enabled and at least one live session).
    pub awake: bool,
    pub sessions: usize,
    /// Host logging (this Mac's app, the daemon, and the phone-log collector).
    pub logging: crate::logging::State,
    /// Every setting the apps show: its value, where it lives, whether it waits for a restart, and where Settings shows
    /// it.
    pub settings: Vec<crate::apps::SettingInfo>,
    /// Settings' sections, in order, each with its group.
    pub settings_sections: Vec<crate::apps::SettingsSectionInfo>,
    /// The client file's `[[keyboard.shortcuts]]` blocks as written, every device's (the apps resolve them and check a
    /// write for the devices it covers): the last good read's when the file can't be used.
    pub keyboard_shortcuts: Vec<crate::config::KeymapBlock>,
    /// The kinds of flags a session can have, in the order the user is offered them.
    pub session_flags: Vec<crate::session::flag::OfferedKind>,
    /// The word each session status shows.
    pub status_labels: crate::session::status_labels::StatusLabels,
    /// The theme this device draws with (or why its selection can't be used), and every theme for the selects.
    pub theme: crate::apps::ThemeState,
    /// Why the global files' latest version can't be used (the settings are the last good values).
    pub settings_error: Option<String>,
    /// Why there's no whole backup of today, or what the last one lacks (`daemon/backups.rs`).
    pub backup_problem: Option<String>,
    /// The credential refresh: none, waiting for its sessions to be idle, restarting them, or how the last one ended.
    pub credential_refresh: crate::daemon::CredentialRefresh,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::models::ChatModels;

    fn parse(json: serde_json::Value) -> ViewRequest {
        serde_json::from_value::<ViewEnvelope>(json).unwrap().request
    }

    #[test]
    fn model_requests_parse() {
        let request = parse(serde_json::json!({
            "id": "r1", "type": "session.set_model", "session": 3, "model": {"provider": "faux", "id": "faux-2"}
        }));
        assert!(
            matches!(&request, ViewRequest::SessionSetModel { session: 3, model } if model.pattern() == "faux/faux-2"),
            "{request:?}"
        );
        let request = parse(serde_json::json!({
            "id": "r2", "type": "session.choose", "session": 3, "model": {"provider": "faux", "id": "faux-2"},
            "thinking": "xhigh"
        }));
        assert!(
            matches!(&request, ViewRequest::SessionChoose { choice, .. }
                if choice.thinking == Some(crate::pi::models::ThinkingLevel::Xhigh) && choice.model.is_some()),
            "{request:?}"
        );
        // Whichever way a list of several comes, its refusal has the reason.
        let several = serde_json::json!({"reviewers": [{"kind": "follow"}, {"kind": "follow"}]});
        let target = serde_json::json!({
            "kind": "new_session", "project": {"id": 1, "host": "h"}, "checkout": {"kind": "source"}, "runtime": "host", "choice": several
        });
        for request in [
            serde_json::json!({"id": "s1", "type": "session.create", "draft": "d", "expected": target}),
            serde_json::json!({"id": "s2", "type": "session.create", "target": target, "text": [{"text": "hi"}]}),
            serde_json::json!({"id": "s3", "type": "draft.retarget", "draft": "d", "target": target}),
            serde_json::json!({"id": "s4", "type": "chat.choose", "chat": 4, "models": {"kind": "own", "choice": several}}),
        ] {
            let refused = serde_json::from_value::<ViewEnvelope>(request.clone()).unwrap_err();
            assert!(refused.to_string().contains("name only one"), "{request}: {refused}");
        }
        let request = parse(serde_json::json!({"id": "r3", "type": "models.list", "session": 3}));
        assert!(
            matches!(
                request,
                ViewRequest::ModelsList(ModelsFor::Prompt(PromptPlace::Session { session: 3 }))
            ),
            "{request:?}"
        );
        let request = parse(serde_json::json!({"id": "r3s", "type": "models.list", "settings": "models"}));
        assert!(
            matches!(
                request,
                ViewRequest::ModelsList(ModelsFor::Settings {
                    settings: ModelsSettings::Models
                })
            ),
            "{request:?}"
        );
        let request = parse(serde_json::json!({"id": "r3c", "type": "models.list", "chat": 4}));
        assert!(
            matches!(
                request,
                ViewRequest::ModelsList(ModelsFor::Prompt(PromptPlace::Chat { chat: 4 }))
            ),
            "{request:?}"
        );
        let request = parse(serde_json::json!({
            "id": "r3d", "type": "chat.choose", "chat": 4,
            "models": {"kind": "own", "choice": {"thinking": "high", "reviewers": [{"kind": "follow"}]}},
            "over": {"thinking": "low", "reviewers": [{"kind": "follow"}]}
        }));
        assert!(
            matches!(&request, ViewRequest::ChatChoose { chat: 4, models: ChatModels::Own { choice }, over: Some(over) }
                if choice.thinking == Some(crate::pi::models::ThinkingLevel::High)
                    && over.thinking == Some(crate::pi::models::ThinkingLevel::Low)),
            "{request:?}"
        );
        let request = parse(serde_json::json!({
            "id": "r3e", "type": "chat.choose", "chat": 4, "models": {"kind": "default"}
        }));
        assert!(
            matches!(
                request,
                ViewRequest::ChatChoose {
                    chat: 4,
                    models: ChatModels::Default,
                    over: None,
                }
            ),
            "{request:?}"
        );
        let request = parse(serde_json::json!({
            "id": "r4", "type": "models.list",
            "target": {"kind": "new_session", "project": {"path": "/p"}, "checkout": {"kind": "new_worker"}}
        }));
        assert!(
            matches!(
                request,
                ViewRequest::ModelsList(ModelsFor::Prompt(PromptPlace::Target { .. }))
            ),
            "{request:?}"
        );
        let request = parse(serde_json::json!({"id": "r4c", "type": "commands.list", "session": 3}));
        assert!(
            matches!(request, ViewRequest::CommandsList(PromptPlace::Session { session: 3 })),
            "{request:?}"
        );
        let unknown = serde_json::from_value::<ViewEnvelope>(serde_json::json!({
            "id": "r5", "type": "session.set_thinking", "session": 3, "level": "extreme"
        }));
        assert!(unknown.is_err(), "a level pi doesn't have is refused at the boundary");
    }

    #[test]
    fn search_requests_parse() {
        use crate::search::{MessageRef, Role, Sought};
        let request = parse(serde_json::json!({"id": 1, "type": "sessions.search", "query": "firewall signing"}));
        assert!(
            matches!(&request, ViewRequest::SessionsSearch { query } if query == "firewall signing"),
            "{request:?}"
        );
        let request = parse(serde_json::json!({"id": 2, "type": "agent.find", "agent": {"kind": "chat", "chat": 4}}));
        assert!(
            matches!(
                request,
                ViewRequest::AgentFind {
                    agent: crate::messages::Recipient::Chat { chat: 4 }
                }
            ),
            "{request:?}"
        );
        let request = parse(serde_json::json!({"id": 2, "type": "conversation.find", "session": 4, "text": "sign"}));
        assert!(
            matches!(&request, ViewRequest::ConversationFind { session: 4, sought: Sought::Text(text) } if text == "sign"),
            "{request:?}"
        );
        let request = parse(serde_json::json!({"id": 2, "type": "conversation.find", "session": 4, "words": ["sign"]}));
        assert!(
            matches!(&request, ViewRequest::ConversationFind { session: 4, sought: Sought::Words(words) } if words == &["sign"]),
            "{request:?}"
        );
        let request = parse(serde_json::json!({
            "id": 3, "type": "conversation.locate", "session": 4, "role": "agent", "at": 17
        }));
        let message = MessageRef {
            role: Role::Agent,
            at: 17,
        };
        assert!(
            matches!(&request, ViewRequest::ConversationLocate { session: 4, message: m } if *m == message),
            "{request:?}"
        );
    }

    #[test]
    fn work_requests_parse() {
        use crate::{daemon::WorkChange, work::ItemId};
        let request = parse(serde_json::json!({"id": 1, "type": "board.watch", "project": 4}));
        assert!(
            matches!(request, ViewRequest::BoardWatch { project: ProjectId(4) }),
            "{request:?}"
        );
        let request = parse(serde_json::json!({"id": 1, "type": "items.search", "query": "p12"}));
        assert!(
            matches!(&request, ViewRequest::ItemsSearch { query, project: None } if query == "p12"),
            "{request:?}"
        );
        let change = serde_json::json!({"type": "comment", "item": 3, "text": "Hi"});
        let request = parse(serde_json::json!({"id": 1, "type": "work.change", "key": "abcd-1234", "change": change}));
        let comment = matches!(&request, ViewRequest::WorkChange { key, change: WorkChange::Comment { item: ItemId(3), text } }
            if key == "abcd-1234" && text == "Hi");
        assert!(comment, "{request:?}");
        let request = parse(serde_json::json!({"id": 1, "type": "document.text", "document": 3, "revision": 2}));
        assert!(
            matches!(
                request,
                ViewRequest::DocumentText {
                    revision: 2,
                    from: 0,
                    ..
                }
            ),
            "{request:?}"
        );
    }

    #[test]
    fn preview_requests_parse() {
        let request = parse(serde_json::json!({"id": 1, "type": "previews.list", "session": 4}));
        assert!(
            matches!(request, ViewRequest::PreviewsList { session: 4 }),
            "{request:?}"
        );
        let request =
            parse(serde_json::json!({"id": 2, "type": "preview.page", "preview": 3, "revision": 2, "variant": 1}));
        assert!(
            matches!(
                request,
                ViewRequest::PreviewPage {
                    preview: 3,
                    revision: 2,
                    variant: 1
                }
            ),
            "{request:?}"
        );
    }

    #[test]
    fn comment_requests_parse() {
        let request = parse(serde_json::json!({
            "id": 1, "type": "comment.add", "preview": 3, "revision": 2, "variant": 0, "key": "K-1",
            "size": {"name": "mobile", "width": 390, "height": 844}, "target": {"kind": "position", "on": "page", "x": 1, "y": 2},
            "text": "Bigger", "picture": "cG5n"
        }));
        assert!(
            matches!(&request, ViewRequest::CommentAdd { preview: 3, key, .. } if key.as_str() == "K-1"),
            "{request:?}"
        );
        let request =
            parse(serde_json::json!({"id": 2, "type": "comment.edit", "preview": 3, "number": 1, "text": "Smaller"}));
        assert!(
            matches!(request, ViewRequest::CommentEdit { number: 1, .. }),
            "{request:?}"
        );
        let request = parse(serde_json::json!({"id": 3, "type": "comment.delete", "preview": 3, "number": 1}));
        assert!(
            matches!(request, ViewRequest::CommentDelete { preview: 3, number: 1 }),
            "{request:?}"
        );
        let request = parse(serde_json::json!({"id": 4, "type": "comments.send", "preview": 3}));
        assert!(
            matches!(request, ViewRequest::CommentsSend { preview: 3 }),
            "{request:?}"
        );
    }

    #[test]
    fn code_requests_parse() {
        let request = parse(serde_json::json!({"id": 1, "type": "code.highlight", "language": "rs", "code": "x"}));
        assert!(
            matches!(&request, ViewRequest::CodeHighlight { language: Some(l), code } if l == "rs" && code == "x"),
            "{request:?}"
        );
        let request = parse(serde_json::json!({"id": 2, "type": "code.highlight", "code": "x"}));
        assert!(
            matches!(request, ViewRequest::CodeHighlight { language: None, .. }),
            "{request:?}"
        );
        let request =
            parse(serde_json::json!({"id": 3, "type": "session.file_review", "session": 4, "question": "d1"}));
        assert!(
            matches!(&request, ViewRequest::SessionFileReview { session: 4, question } if question == "d1"),
            "{request:?}"
        );
        let request = parse(serde_json::json!({"id": 4, "type": "session.tool_diff", "session": 4, "call_id": "c1"}));
        assert!(
            matches!(&request, ViewRequest::SessionToolDiff { session: 4, call_id } if call_id == "c1"),
            "{request:?}"
        );
        let request = parse(serde_json::json!({"id": 5, "type": "session.file", "session": 4, "path": "a"}));
        assert!(
            matches!(request, ViewRequest::SessionFile { preview: false, .. }),
            "{request:?}"
        );
        let request = parse(serde_json::json!({
            "id": 6, "type": "session.change_diff", "session": 4, "path": "a", "scope": "staged", "preview": true
        }));
        assert!(
            matches!(
                request,
                ViewRequest::SessionChangeDiff {
                    scope: crate::project::changes::Scope::Staged,
                    preview: true,
                    ..
                }
            ),
            "{request:?}"
        );
    }

    #[test]
    fn keyboard_edits_carry_names_false_tables_of_kinds_and_removals() {
        use crate::config::{Binding, BindingEdit, BlockEdit, BlockTarget};
        let request = parse(serde_json::json!({
            "id": 1, "type": "keyboard.edit", "edits": [
                {
                    "context": ["picker", "project_picker"], "block": "last",
                    "changes": [
                        {"sequence": "return", "binding": {"project": "project_picker.choose_project", "folder": false}},
                        {"sequence": "command+c", "binding": "project_picker.copy_absolute_path"},
                        {"sequence": "command+x", "binding": false},
                        {"sequence": "command+y", "binding": null},
                    ]
                },
                {"device": "mac", "block": {"at": 3}, "changes": []},
            ]
        }));
        let ViewRequest::KeyboardEdit { edits } = request else {
            panic!("{request:?}");
        };
        let edits: Vec<BlockEdit> = edits.into_iter().map(Into::into).collect();
        assert_eq!(edits[0].target, BlockTarget::Last);
        assert_eq!(edits[1].target, BlockTarget::At(3));
        assert_eq!(edits[1].device, Some(crate::config::BlockDevice::Mac));
        let changes = &edits[0].changes;
        assert!(matches!(&changes[0].value, BindingEdit::Set(Binding::PerKind(kinds)) if kinds.len() == 2));
        assert!(matches!(&changes[1].value, BindingEdit::Set(Binding::Every(_))));
        assert!(matches!(&changes[2].value, BindingEdit::Set(Binding::Every(_))));
        assert!(matches!(&changes[3].value, BindingEdit::Remove));
        let bad = serde_json::from_value::<ViewEnvelope>(serde_json::json!({
            "id": 2, "type": "keyboard.edit",
            "edits": [{"block": "last", "changes": [{"sequence": "return", "binding": "fly"}]}]
        }));
        assert!(bad.is_err());
    }
}
