//! Serving the native apps (the Mac app, the iPhone and iPad apps): their `view` protocol ([`protocol`]) over any line
//! transport, the Unix socket or the tailnet WebSocket ([`websocket`], admitting only the owner's devices through
//! [`tailnet`]); browsing the workspace roots ([`workspaces`]); and the Settings list ([`settings`]).
//!
//! This file is one connection. Requests carry an `id` and get one `reply`; session lists ([`pushed`]) and session views
//! are pushed. Requests are taken in order: whatever a request does to a session (queue a message for pi, watch, unwatch) happens
//! before the next request is read, so a client's messages reach pi in the order it sent them. Waiting for the outcome
//! (pi's response, a launch, a stop) happens off the connection's loop, so a slow request never holds up the others or
//! the pushed session list.

mod chats;
mod drafts;
mod previews;
mod protocol;
mod pushed;
mod search;
mod settings;
mod tailnet;
mod websocket;
pub(crate) mod work;
mod workspaces;

use std::{collections::BTreeMap, sync::Arc};

use futures_util::{FutureExt, future::BoxFuture};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

#[cfg(test)]
pub use self::settings::{
    AppliesInfo, CODE_FONT, EffectiveOption as SettingEffectiveOption, EntryInfo as SettingEntryInfo,
    Location as SettingLocation, Merge as SettingMerge, OptionSource as SettingOptionSource,
    Overridden as SettingOverridden, Place as SettingPlace, Section as SettingsSection, TEXT_FONT, ValueType,
    customizations as theme_customizations, theme_tokens,
};
pub use self::{
    protocol::{
        DaemonState, ModelsFor, ModelsSettings, PromptPlace, ResumeTarget, SendModeWire, TrustDecisionWire, UserAtWire,
        ViewEnvelope, ViewRequest,
    },
    settings::{
        Change as SettingChange, Destination as SettingDestination, EntryEdit as SettingEntryEdit,
        EntryRequest as SettingEntryRequest, SectionInfo as SettingsSectionInfo, SetError as SettingError, SettingInfo,
        Snapshot as SettingsSnapshot, ThemeState, sections as settings_sections, validate as validate_setting,
        validate_entry as validate_setting_entry, write as write_setting, write_entry as write_setting_entry,
    },
    tailnet::{SelfNode, TailnetError, self_node as tailnet_self_node},
    websocket::serve_tailnet,
    workspaces::{by_name as folder_by_name, check_start as check_workspace, roots as workspace_roots},
};
use crate::{
    daemon::{Conversation, Daemon, WatchedWork},
    project::{changes, files},
    session::{
        ClientId, DEFAULT_VIEW_WINDOW, GivenAnswer, QueueCommand, QueueOutcome, SendMode, SessionCmd, SessionHandle,
        StopReason, ViewCommand, ViewId, WatchFrom,
    },
};

/// Serves one view connection from a client on `device`, named `name` in its hello (the device's own name: the
/// Environment widget lists watchers by it): `lines` are its requests, `out` its outgoing lines. Returns when `lines` ends.
pub async fn serve(
    daemon: Arc<Daemon>,
    device: crate::config::Device,
    name: Option<String>,
    mut lines: mpsc::UnboundedReceiver<String>,
    out: mpsc::UnboundedSender<Arc<str>>,
) {
    let watcher: ClientId = daemon.next_client_id();
    let mut watching: BTreeMap<u64, Conversation> = BTreeMap::new();
    let mut watching_work = work::Watching::new();
    let mut pushed = {
        let daemon = daemon.clone();
        pushed::Pushed::new(move || pushed_lines(&daemon, device))
    };
    let mut drafts = {
        let (all, one) = (daemon.clone(), daemon.clone());
        drafts::Drafts::new(move || all.follow_drafts(), move |change| one.shown_change(change))
    };
    // The app's own id for its device, once it registered for notifications.
    let mut notified: Option<String> = None;
    let changed = daemon.status_changed_broadcast();
    let mut changed = changed.subscribe();
    // A Mac app shows notifications itself while push isn't in use.
    let mut notifications = match device {
        crate::config::Device::Mac => Some(daemon.local_notifications()),
        crate::config::Device::Iphone | crate::config::Device::Ipad => None,
    };
    loop {
        tokio::select! {
            line = lines.recv() => {
                let Some(line) = line else { break };
                let envelope: ViewEnvelope = match serde_json::from_str(&line) {
                    Ok(e) => e,
                    Err(e) => {
                        let id = serde_json::from_str::<Value>(&line).ok().and_then(|v| v.get("id").cloned()).unwrap_or(Value::Null);
                        let _ = out.send(reply(&id, Err(format!("invalid request: {e}"))));
                        continue;
                    }
                };
                let id = envelope.id.clone();
                let after = After::of(&envelope.request);
                dealt_with(&daemon, notified.as_deref(), &envelope.request);
                match handle(&daemon, device, name.as_deref(), watcher, &mut watching, &mut watching_work, &mut notified, &out, envelope.request) {
                    Handled::Now(result) => {
                        let _ = out.send(reply(&id, result));
                    }
                    Handled::Later(outcome) => {
                        let out = out.clone();
                        tokio::spawn(async move {
                            let _ = out.send(reply(&id, outcome.await));
                        });
                    }
                }
                match after {
                    After::Subscribe => {
                        let _ = out.send(drafts.subscribe());
                        pushed.subscribe();
                    }
                    After::Nothing => {}
                    After::List => pushed.changed(),
                }
            }
            line = drafts.next() => {
                if let Some(line) = line {
                    let _ = out.send(line);
                }
            }
            _ = changed.recv() => pushed.changed(),
            // None on a phone, and when some were missed: their sessions are unread all the same.
            shown = next_notification(&mut notifications) => match shown {
                Some(notification) => {
                    let line = json!({"type": "notification", "notification": *notification});
                    pushed.notify(line.to_string().into());
                }
                None => pushed.changed(),
            },
            lines = pushed.next() => {
                // The list may have a session whose first prompt is a change that waits here.
                for line in drafts.made().into_iter().chain(lines) {
                    let _ = out.send(line);
                }
            }
        }
    }
    daemon.app_gone(watcher);
    for conversation in watching.values() {
        unwatch(conversation, watcher);
    }
}

/// What a request means for the session list of its own connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum After {
    Subscribe,
    /// It may have changed.
    List,
    /// It hasn't. What a draft or the user's work changes is told by itself: a draft is saved at each pause in typing, and the
    /// list is told when it changes its marks.
    Nothing,
}

impl After {
    fn of(request: &ViewRequest) -> Self {
        match request {
            ViewRequest::SessionsSubscribe => After::Subscribe,
            ViewRequest::DraftSave { .. }
            | ViewRequest::DraftAttach { .. }
            | ViewRequest::DraftDetach { .. }
            | ViewRequest::DraftImage { .. }
            | ViewRequest::DraftRetarget { .. }
            | ViewRequest::BoardWatch { .. }
            | ViewRequest::BoardUnwatch { .. }
            | ViewRequest::ItemWatch { .. }
            | ViewRequest::ItemUnwatch { .. }
            | ViewRequest::ItemsSearch { .. }
            | ViewRequest::WorkChange { .. }
            | ViewRequest::DocumentRevisions { .. }
            | ViewRequest::DocumentText { .. }
            | ViewRequest::ItemFile { .. }
            | ViewRequest::AttemptScratch { .. }
            | ViewRequest::AttemptRemoveScratch { .. } => After::Nothing,
            ViewRequest::SessionsList
            | ViewRequest::DraftsList
            | ViewRequest::DaemonState
            | ViewRequest::SettingsSet { .. }
            | ViewRequest::SettingsEntry(_)
            | ViewRequest::KeyboardEdit { .. }
            | ViewRequest::DaemonLogging { .. }
            | ViewRequest::WorkspacesTree
            | ViewRequest::ProjectsList
            | ViewRequest::ProjectFavorite { .. }
            | ViewRequest::ProjectWorkers { .. }
            | ViewRequest::ProjectSessions { .. }
            | ViewRequest::SessionCreate(_)
            | ViewRequest::ProjectOpen { .. }
            | ViewRequest::SessionRetry { .. }
            | ViewRequest::SessionResume(_)
            | ViewRequest::SessionDiscard { .. }
            | ViewRequest::ModelsList(_)
            | ViewRequest::CommandsList(_)
            | ViewRequest::SessionChoose { .. }
            | ViewRequest::SessionSetReviewers { .. }
            | ViewRequest::SessionSetGates { .. }
            | ViewRequest::SessionMcpServer { .. }
            | ViewRequest::SessionProjectApp { .. }
            | ViewRequest::SessionSetModel { .. }
            | ViewRequest::SessionSetThinking { .. }
            | ViewRequest::SessionRename { .. }
            | ViewRequest::SessionMarkUnread { .. }
            | ViewRequest::SessionFlag { .. }
            | ViewRequest::SessionClearFlag { .. }
            | ViewRequest::SessionReplaceFlag { .. }
            | ViewRequest::SessionDelete(_)
            | ViewRequest::WorkerDeleteCheck { .. }
            | ViewRequest::WorkerDelete { .. }
            | ViewRequest::WorkerKeep { .. }
            | ViewRequest::WorkerClear { .. }
            | ViewRequest::TrackerIssues { .. }
            | ViewRequest::TrackerSearch { .. }
            | ViewRequest::TrustDecide { .. }
            | ViewRequest::SessionStop { .. }
            | ViewRequest::SessionRestart { .. }
            | ViewRequest::SessionCompact { .. }
            | ViewRequest::SessionsSearch { .. }
            | ViewRequest::ConversationFind { .. }
            | ViewRequest::ConversationLocate { .. }
            | ViewRequest::SessionWatch { .. }
            | ViewRequest::SessionUnwatch { .. }
            | ViewRequest::ConversationHistory { .. }
            | ViewRequest::SessionToolOutput { .. }
            | ViewRequest::SessionImage { .. }
            | ViewRequest::PreviewsList { .. }
            | ViewRequest::PreviewPage { .. }
            | ViewRequest::CommentAdd { .. }
            | ViewRequest::CommentEdit { .. }
            | ViewRequest::CommentDelete { .. }
            | ViewRequest::CommentsSend { .. }
            | ViewRequest::SessionFileReview { .. }
            | ViewRequest::SessionToolDiff { .. }
            | ViewRequest::FilesList(_)
            | ViewRequest::AgentsList(_)
            | ViewRequest::AgentFind { .. }
            | ViewRequest::SessionFile { .. }
            | ViewRequest::SessionChanges { .. }
            | ViewRequest::SessionChangeDiff { .. }
            | ViewRequest::CodeHighlight { .. }
            | ViewRequest::SessionSend { .. }
            | ViewRequest::SessionAbort { .. }
            | ViewRequest::QueueRemove { .. }
            | ViewRequest::QueueSwitch { .. }
            | ViewRequest::QueueEdit { .. }
            | ViewRequest::QueueCancelEdit { .. }
            | ViewRequest::QueueSend { .. }
            | ViewRequest::SessionAnswer { .. }
            | ViewRequest::SessionApprove { .. }
            | ViewRequest::CredentialsList
            | ViewRequest::CredentialsRefresh { .. }
            | ViewRequest::CredentialsCancel
            | ViewRequest::ChatOpen { .. }
            | ViewRequest::ChatSend { .. }
            | ViewRequest::ChatStop { .. }
            | ViewRequest::ChatClear { .. }
            | ViewRequest::ChatSetGates { .. }
            | ViewRequest::ChatChoose { .. }
            | ViewRequest::ChatMemory { .. }
            | ViewRequest::ChatMemoryChange { .. }
            | ViewRequest::ChatMemorySource { .. }
            | ViewRequest::Presence { .. }
            | ViewRequest::DevicesRegister { .. }
            | ViewRequest::DevicesUnregister { .. }
            | ViewRequest::ChatRestore { .. }
            | ViewRequest::ChatDelete { .. } => After::List,
        }
    }
}

/// The connection stops watching `conversation`: a running session stops sending it; a stopped one sent nothing after
/// its snapshot.
fn unwatch(conversation: &Conversation, watcher: ClientId) {
    match conversation {
        Conversation::Live(handle) => {
            let _ = handle.tx.send(SessionCmd::Unwatch { watcher });
        }
        Conversation::Stopped(_) => {}
    }
}

/// The next notification for a Mac app to show or take back; never for another device.
async fn next_notification(
    from: &mut Option<tokio::sync::broadcast::Receiver<Arc<crate::notifications::LocalNotification>>>,
) -> Option<Arc<crate::notifications::LocalNotification>> {
    match from {
        Some(from) => from.recv().await.ok(),
        None => std::future::pending().await,
    }
}

/// What a request comes to once it's been taken: its reply now, or the outcome to wait for.
enum Handled {
    Now(Result<Value, String>),
    Later(BoxFuture<'static, Result<Value, String>>),
}

impl From<Result<Value, String>> for Handled {
    fn from(result: Result<Value, String>) -> Self {
        Handled::Now(result)
    }
}

/// The user acts on a session here, so its notification goes from their other devices. Before the session gets it: an
/// answer shows the next question, whose own notification stays.
fn dealt_with(daemon: &Arc<Daemon>, notified: Option<&str>, request: &ViewRequest) {
    if let ViewRequest::SessionSend { session, .. } | ViewRequest::SessionAbort { session } = request {
        daemon.dealt_with(*session, notified);
    }
    // One that comes too late does nothing: the session may have asked something else since.
    if let ViewRequest::SessionAnswer { session, question, .. } | ViewRequest::SessionApprove { session, question } =
        request
        && daemon
            .session(*session)
            .is_some_and(|session| session.snapshot().questions.contains(question))
    {
        daemon.dealt_with(*session, notified);
    }
    if let ViewRequest::ChatSend { chat, .. } = request {
        daemon.dealt_with_chat(*chat, notified);
    }
}

#[allow(clippy::too_many_arguments)]
fn handle(
    daemon: &Arc<Daemon>,
    device: crate::config::Device,
    name: Option<&str>,
    watcher: ClientId,
    watching: &mut BTreeMap<u64, Conversation>,
    watching_work: &mut work::Watching,
    notified: &mut Option<String>,
    out: &mpsc::UnboundedSender<Arc<str>>,
    request: ViewRequest,
) -> Handled {
    let find = |key: u64| daemon.session(key).ok_or_else(|| format!("no live session {key}"));
    // Where a session's conversation is read from: the file this connection watches it in, else its running pi.
    let reading = |watching: &BTreeMap<u64, Conversation>, key: u64| match watching.get(&key) {
        Some(stopped @ Conversation::Stopped(_)) => Ok(stopped.clone()),
        Some(Conversation::Live(_)) | None => find(key).map(Conversation::Live),
    };
    match request {
        ViewRequest::SessionsList => Ok(sessions_value(daemon)).into(),
        ViewRequest::DaemonState => Ok(json!({"state": daemon.state(device)})).into(),
        ViewRequest::SettingsSet {
            scope,
            key,
            value,
            local,
            section,
        } => {
            crate::log!("view client {watcher}: set {key} ({scope:?})");
            let daemon = daemon.clone();
            // Writes files: off the connection's loop.
            Handled::Later(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let destination = crate::apps::SettingDestination { local, section, device };
                        crate::apps::validate_setting(scope, &key, &value, destination)
                            .and_then(|change| daemon.set_app_setting(change))
                            .map(|()| json!({"state": daemon.state(device)}))
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                }
                .boxed(),
            )
        }
        ViewRequest::SettingsEntry(request) => {
            crate::log!(
                "view client {watcher}: set an entry of {} ({:?})",
                request.key,
                request.scope
            );
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    tokio::task::spawn_blocking(move || {
                        crate::apps::validate_setting_entry(request)
                            .and_then(|edit| daemon.set_app_setting_entry(edit))
                            .map(|()| json!({"state": daemon.state(device)}))
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                }
                .boxed(),
            )
        }
        ViewRequest::KeyboardEdit { edits } => {
            crate::log!("view client {watcher}: edit keyboard shortcuts");
            let daemon = daemon.clone();
            let edits: Vec<crate::config::BlockEdit> = edits.into_iter().map(Into::into).collect();
            // Writes the file: off the connection's loop.
            Handled::Later(
                async move {
                    tokio::task::spawn_blocking(move || {
                        daemon
                            .edit_keymap(&edits)
                            .map(|()| json!({"state": daemon.state(device)}))
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                }
                .boxed(),
            )
        }
        ViewRequest::DaemonLogging { policy } => {
            crate::log!("view client {watcher}: logging change");
            daemon.set_logging(policy);
            Ok(json!({"state": daemon.state(device)})).into()
        }
        ViewRequest::DraftsList => Ok(json!(daemon.follow_drafts().0)).into(),
        // The connection pushes the drafts and the list after the reply (see `serve`).
        ViewRequest::SessionsSubscribe => Ok(json!({})).into(),
        ViewRequest::WorkspacesTree => {
            let daemon = daemon.clone();
            // Walks the roots' folders: off the connection's loop.
            Handled::Later(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let roots = crate::apps::workspaces::roots(&daemon.config().roots);
                        crate::apps::workspaces::tree(&roots)
                            .map_err(|e| e.to_string())
                            .and_then(|tree| serde_json::to_value(tree).map_err(|e| e.to_string()))
                    })
                    .await
                    .map_err(|e| e.to_string())?
                }
                .boxed(),
            )
        }
        ViewRequest::TrackerIssues { project, list } => {
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    let workspace = checked_project(&daemon, project)?;
                    let listing = daemon
                        .tracker_issues(&workspace, list)
                        .await
                        .map_err(|e| e.to_string())?;
                    serde_json::to_value(listing).map_err(|e| e.to_string())
                }
                .boxed(),
            )
        }
        ViewRequest::TrackerSearch { project, query } => {
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    let workspace = checked_project(&daemon, project)?;
                    let found = daemon
                        .tracker_search(&workspace, &query)
                        .await
                        .map_err(|e| e.to_string())?;
                    serde_json::to_value(found).map_err(|e| e.to_string())
                }
                .boxed(),
            )
        }
        ViewRequest::TrustDecide {
            workspace,
            about,
            source,
            decision,
            repository,
            grants,
        } => {
            crate::log!("view client {watcher}: trust decision for {}", source.display());
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    let roots = crate::apps::workspaces::roots(&daemon.config().roots);
                    // The project under the roots is what allows it: its workers' clones are beside it, maybe outside them.
                    let place = crate::project::place::CheckoutPlace::at(&workspace).map_err(|e| e.to_string())?;
                    crate::apps::workspaces::check_start(&roots, place.source()).map_err(|e| e.to_string())?;
                    let workspace = place.checkout().to_path_buf();
                    tokio::task::spawn_blocking(move || {
                        daemon
                            .decide_trust(
                                &crate::daemon::TrustTarget::Question {
                                    workspace,
                                    about,
                                    source,
                                },
                                decision.into(),
                                &crate::trust::Shown { repository, grants },
                            )
                            .map(|status| json!({"trust": status.decided.state}))
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                }
                .boxed(),
            )
        }
        ViewRequest::ProjectsList => daemon
            .projects()
            .map(|projects| json!(projects))
            .map_err(|e| e.to_string())
            .into(),
        ViewRequest::ProjectFavorite { project, favorite } => {
            let daemon = daemon.clone();
            // Writes the host file: off the connection's loop. Replies with the projects as they are now.
            Handled::Later(
                async move {
                    tokio::task::spawn_blocking(move || {
                        daemon
                            .set_favorite(&project, favorite)
                            .and_then(|()| daemon.projects())
                            .map(|projects| json!(projects))
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                }
                .boxed(),
            )
        }
        ViewRequest::ProjectWorkers { project } => {
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    let project = checked_project(&daemon, project)?;
                    let workers = daemon.project_workers(&project).await.map_err(|e| e.to_string())?;
                    Ok(json!({"workers": workers}))
                }
                .boxed(),
            )
        }
        ViewRequest::ProjectSessions { project, before, limit } => {
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    let project = checked_project(&daemon, project)?;
                    let history = daemon
                        .project_history(
                            &project,
                            before,
                            limit.unwrap_or(crate::daemon::PROJECT_HISTORY_PAGE).min(100),
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                    Ok(json!(history))
                }
                .boxed(),
            )
        }
        ViewRequest::SessionCreate(request) => {
            crate::log!("view client {watcher}: create a session");
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    let draft = match &request {
                        crate::daemon::SessionCreate::Draft { draft, .. } => Some(draft.clone()),
                        crate::daemon::SessionCreate::Direct { .. } => None,
                    };
                    // The draft is the session's now, or its parent's chat took it.
                    let submitted = |reply: Value| match draft.as_ref().and_then(|draft| daemon.submitted_draft(draft))
                    {
                        Some(answer) => answer.in_reply(reply),
                        None => reply,
                    };
                    match daemon.create_session(request, crate::daemon::Caller::Apps).await {
                        Ok(crate::daemon::Created::Session(entry)) => Ok(submitted(json!({"session": entry}))),
                        // An Epic's or a parent Task's item: its first prompt went to the parent's chat.
                        Ok(crate::daemon::Created::Chat(chat)) => Ok(submitted(json!({"chat": chat}))),
                        // Not a failure: the user decides (`trust.decide`), then the app creates it again.
                        Ok(crate::daemon::Created::TrustNeeded(needed)) => Ok(json!({"trust_needed": needed})),
                        Err(e) => Err(e.to_string()),
                    }
                }
                .boxed(),
            )
        }
        ViewRequest::DraftSave {
            draft,
            target,
            text,
            at,
        } => daemon
            .save_draft(draft, target, text, at, crate::daemon::Caller::Apps)
            .map(|answer| json!(answer))
            .map_err(|e| e.to_string())
            .into(),
        ViewRequest::DraftAttach {
            draft,
            image,
            target,
            mime_type,
            data,
            at,
        } => daemon
            .attach_image(
                draft,
                &image,
                target,
                &mime_type,
                &data,
                at,
                crate::daemon::Caller::Apps,
            )
            .map(|answer| json!(answer))
            .map_err(|e| e.to_string())
            .into(),
        ViewRequest::DraftDetach { draft, image } => daemon
            .detach_image(&draft, &image)
            .map(|answer| json!(answer))
            .map_err(|e| e.to_string())
            .into(),
        ViewRequest::DraftImage { draft, image } => daemon
            .draft_image(&draft, &image)
            .map(|(kind, data)| json!({"mime_type": kind, "data": data}))
            .map_err(|e| e.to_string())
            .into(),
        ViewRequest::DraftRetarget { draft, target } => daemon
            .retarget_draft(&draft, target, crate::daemon::Caller::Apps)
            .map(|answer| json!(answer))
            .map_err(|e| e.to_string())
            .into(),
        ViewRequest::BoardWatch { project } => work::watch(daemon, watching_work, out, WatchedWork::Board(project)),
        ViewRequest::BoardUnwatch { project } => work::unwatch(watching_work, WatchedWork::Board(project)),
        ViewRequest::ItemWatch { item } => work::watch(daemon, watching_work, out, WatchedWork::Page(item)),
        ViewRequest::ItemUnwatch { item } => work::unwatch(watching_work, WatchedWork::Page(item)),
        ViewRequest::ItemsSearch { query, project } => work::search(daemon, query, project),
        ViewRequest::WorkChange { key, change } => work::change(daemon, key, change),
        ViewRequest::DocumentRevisions { document } => work::revisions(daemon, document),
        ViewRequest::DocumentText {
            document,
            revision,
            from,
        } => work::text(daemon, document, revision, from),
        ViewRequest::ItemFile { content, from } => work::file(daemon, content, from),
        ViewRequest::AttemptScratch { attempt } => work::scratch(daemon, attempt),
        ViewRequest::AttemptRemoveScratch { attempt, seen } => work::remove_scratch(daemon, attempt, seen),
        ViewRequest::ProjectOpen { project } => {
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    let opened = daemon.open_project(&project).await.map_err(|e| e.to_string())?;
                    Ok(json!(opened))
                }
                .boxed(),
            )
        }
        ViewRequest::SessionRetry { session, answers } => {
            crate::log!("view client {watcher}: retry session {session}");
            let daemon = daemon.clone();
            route(async move { daemon.retry_session(session, answers).await })
        }
        ViewRequest::SessionResume(target) => {
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    let key = match target {
                        ResumeTarget::Session { session } => {
                            crate::log!("view client {watcher}: resume session {session}");
                            daemon
                                .resume_session(session, crate::daemon::Caller::Apps)
                                .await
                                .map(|()| session)
                        }
                        ResumeTarget::File { project, file } => {
                            let project = checked_project(&daemon, project)?;
                            crate::log!(
                                "view client {watcher}: resume a session file of {}",
                                project.source().display()
                            );
                            daemon
                                .resume_file(
                                    &project,
                                    &file,
                                    crate::launch::SessionRuntime::Sandbox,
                                    crate::daemon::Caller::Apps,
                                )
                                .await
                        }
                    }
                    .map_err(|e| e.to_string())?;
                    Ok(json!({"session": daemon.session_entry(key)}))
                }
                .boxed(),
            )
        }
        ViewRequest::SessionDiscard { session } => {
            crate::log!("view client {watcher}: discard session {session}");
            let daemon = daemon.clone();
            route(async move { daemon.discard_session(session).await })
        }
        ViewRequest::SessionRename { session, title } => {
            let daemon = daemon.clone();
            route(async move { daemon.rename_session(session, &title).await })
        }
        ViewRequest::SessionMarkUnread { session } => daemon
            .mark_unread(session)
            .map(|()| json!({}))
            .map_err(|e| e.to_string())
            .into(),
        ViewRequest::SessionFlag { session, kind, note } => daemon
            .flag_session(session, &kind, &note)
            .map(|()| json!({}))
            .map_err(|e| e.to_string())
            .into(),
        ViewRequest::SessionClearFlag { session } => daemon
            .clear_flag(session)
            .map(|()| json!({}))
            .map_err(|e| e.to_string())
            .into(),
        ViewRequest::SessionReplaceFlag { kind, with } => daemon
            .replace_flag(&kind, with.as_ref())
            .map(|()| json!({}))
            .map_err(|e| e.to_string())
            .into(),
        ViewRequest::ModelsList(ModelsFor::Prompt(PromptPlace::Session { session })) => {
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    daemon
                        .session_models(session)
                        .await
                        .map(|list| json!(list))
                        .map_err(|e| e.to_string())
                }
                .boxed(),
            )
        }
        ViewRequest::ModelsList(ModelsFor::Prompt(PromptPlace::Chat { chat })) => chats::models(daemon, chat),
        ViewRequest::ModelsList(ModelsFor::Settings {
            settings: ModelsSettings::Models,
        }) => {
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    daemon
                        .default_model_list()
                        .await
                        .map(|list| json!(list))
                        .map_err(|e| e.to_string())
                }
                .boxed(),
            )
        }
        ViewRequest::ModelsList(ModelsFor::Prompt(PromptPlace::Target { target })) => {
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    daemon
                        .target_models(*target, crate::daemon::Caller::Apps)
                        .await
                        .map(|list| json!(list))
                        .map_err(|e| e.to_string())
                }
                .boxed(),
            )
        }
        ViewRequest::CommandsList(place) => {
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    match place {
                        PromptPlace::Session { session } => daemon.session_commands(session).await,
                        PromptPlace::Chat { chat } => daemon.chat_commands(chat).await,
                        PromptPlace::Target { target } => {
                            daemon.target_commands(*target, crate::daemon::Caller::Apps).await
                        }
                    }
                    .map(|list| json!(list))
                    .map_err(|e| e.to_string())
                }
                .boxed(),
            )
        }
        ViewRequest::SessionChoose { session, choice } => {
            let daemon = daemon.clone();
            route(async move { daemon.choose_model(session, choice).await })
        }
        ViewRequest::SessionSetReviewers { session, reviewers } => {
            let daemon = daemon.clone();
            route(async move { daemon.set_reviewers(session, reviewers).await })
        }
        ViewRequest::SessionSetGates { session, gates } => {
            let daemon = daemon.clone();
            route(async move { daemon.set_gates(session, gates).await })
        }
        ViewRequest::SessionMcpServer {
            session,
            server,
            action,
        } => {
            crate::log!("view client {watcher}: session {session}: {action:?} MCP server {server}");
            view_command(find(session), watcher, ViewCommand::McpServer { server, action })
        }
        ViewRequest::SessionProjectApp { session, name, action } => {
            crate::log!("view client {watcher}: session {session}: {action:?} project app {name}");
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    daemon
                        .act_on_project_app(session, &name, action)
                        .await
                        .map(|()| json!({}))
                        .map_err(|e| e.to_string())
                }
                .boxed(),
            )
        }
        ViewRequest::SessionSetModel { session, model } => {
            crate::log!("view client {watcher}: session {session} uses {}", model.pattern());
            view_command(find(session), watcher, ViewCommand::SetModel(model))
        }
        ViewRequest::SessionSetThinking { session, level } => {
            view_command(find(session), watcher, ViewCommand::SetThinking(level))
        }
        ViewRequest::SessionDelete(target) => {
            let daemon = daemon.clone();
            match target {
                ResumeTarget::Session { session } => {
                    crate::log!("view client {watcher}: delete session {session}");
                    route(async move { daemon.delete_session(session).await })
                }
                ResumeTarget::File { project, file } => {
                    let project = match checked_project(&daemon, project) {
                        Ok(project) => project,
                        Err(e) => return Handled::Now(Err(e)),
                    };
                    crate::log!(
                        "view client {watcher}: delete a session file of {}",
                        project.source().display()
                    );
                    route(async move { daemon.delete_file(&project, &file).await })
                }
            }
        }
        ViewRequest::WorkerDeleteCheck { path } => {
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    let path = checked_worker(&daemon, &path)?;
                    let reply = daemon.worker_delete_reply(path).await.map_err(|e| e.to_string())?;
                    Ok(json!(reply))
                }
                .boxed(),
            )
        }
        ViewRequest::WorkerDelete {
            path,
            seen,
            delete_sessions,
        } => {
            crate::log!("view client {watcher}: delete worker {}", path.display());
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    let path = checked_worker(&daemon, &path)?;
                    let sessions = match delete_sessions {
                        true => crate::project::deletion::WorkerSessions::Delete,
                        false => crate::project::deletion::WorkerSessions::Archive,
                    };
                    let consent = crate::daemon::DeleteConsent::Confirmed { seen, sessions };
                    match daemon.accept_deletion(path, consent).await {
                        // The session list shows how it goes on.
                        Ok(
                            crate::daemon::DeletionAccepted::Deleting(_) | crate::daemon::DeletionAccepted::Clearing,
                        ) => Ok(json!({"state": "deleting"})),
                        Ok(crate::daemon::DeletionAccepted::Gone) => Ok(json!({"state": "gone"})),
                        // `changed`: the client asks and sends again.
                        Err(refusal) => Ok(json!({"refused": refusal, "message": refusal.to_string()})),
                    }
                }
                .boxed(),
            )
        }
        ViewRequest::WorkerKeep { path } => {
            // Known by its source, as one that's gone: another folder may be at its path.
            let known = daemon.failed_deletion_source(&path).unwrap_or_else(|| path.clone());
            Handled::Now(checked_worker(daemon, &known).and_then(|_| {
                daemon.keep_worker(&path).map_err(|e| e.to_string())?;
                Ok(json!({}))
            }))
        }
        // The session list shows how it goes on.
        ViewRequest::WorkerClear { path } => Handled::Now(checked_worker(daemon, &path).map(|path| {
            crate::log!("view client {watcher}: remove what's left of worker {}", path.display());
            drop(daemon.clear_worker(&path));
            json!({})
        })),
        ViewRequest::SessionStop { session } => {
            let handle = match find(session) {
                Ok(handle) => handle,
                Err(e) => return Err(e).into(),
            };
            crate::log!("session {session}: stop requested by view client {watcher}");
            Handled::Later(
                async move {
                    let forced = handle.stop(StopReason::Requested).await.is_some_and(|o| o.forced);
                    Ok(json!({"forced": forced}))
                }
                .boxed(),
            )
        }
        ViewRequest::SessionRestart { session, interrupt } => {
            crate::log!("session {session}: restart requested by view client {watcher}");
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    daemon
                        .restart_by_user(session, interrupt)
                        .await
                        .map(|restarted| json!(restarted))
                        .map_err(|e| e.to_string())
                }
                .boxed(),
            )
        }
        ViewRequest::SessionCompact { session } => view_command(find(session), watcher, ViewCommand::Compact),
        ViewRequest::SessionsSearch { query } => search::sessions(daemon, query),
        ViewRequest::ConversationFind { session, sought } => {
            search::find(daemon, session, reading(watching, session), sought)
        }
        ViewRequest::ConversationLocate { session, message } => {
            search::locate(daemon, session, reading(watching, session), message)
        }
        ViewRequest::SessionWatch { session, from, limit } => {
            let Some(conversation) = daemon.conversation(session) else {
                return Err(format!("no live session {session}")).into();
            };
            crate::log!(
                "view client {watcher}: watch session {session}{}",
                from.map_or_else(
                    || " (snapshot)".to_string(),
                    |from| format!(" from view {} seq {}", from.view, from.seq)
                )
            );
            if let Some(previous) = watching.remove(&session) {
                unwatch(&previous, watcher);
            }
            watching.insert(session, conversation.clone());
            let limit = limit.unwrap_or(DEFAULT_VIEW_WINDOW);
            let handle = match conversation {
                Conversation::Live(handle) => handle,
                Conversation::Stopped(stopped) => {
                    let out = out.clone();
                    return Handled::Later(
                        async move {
                            let from = from.map(|from| (ViewId::new(from.view), from.seq));
                            let _ = out.send(stopped.watched(from, limit).await?);
                            Ok(json!({}))
                        }
                        .boxed(),
                    );
                }
            };
            let from = match from {
                Some(from) => WatchFrom::Resume {
                    view: ViewId::new(from.view),
                    seq: from.seq,
                    limit,
                },
                None => WatchFrom::Snapshot { limit },
            };
            // The session task writes view lines straight to this connection.
            let tx = out.clone();
            if handle
                .tx
                .send(SessionCmd::Watch {
                    watcher,
                    tx,
                    from,
                    device,
                    name: name.map(str::to_string),
                })
                .is_err()
            {
                watching.remove(&session);
                return Err(format!("session {session} ended")).into();
            }
            Ok(json!({})).into()
        }
        ViewRequest::SessionUnwatch { session } => {
            crate::log!("view client {watcher}: unwatch session {session}");
            if let Some(conversation) = watching.remove(&session) {
                unwatch(&conversation, watcher);
            }
            Ok(json!({})).into()
        }
        ViewRequest::ConversationHistory { session, before, limit } => {
            let limit = limit.unwrap_or(DEFAULT_VIEW_WINDOW);
            // A chat's session pages on into its chain's earlier files; any other pages its own view.
            let daemon = daemon.clone();
            let conversation = reading(watching, session);
            Handled::Later(
                async move {
                    let conversation = conversation?;
                    let page = daemon.chat_conversation_history(session, &conversation, before, limit);
                    match page.await {
                        Some(page) => page,
                        None => conversation.history(before, limit).await,
                    }
                }
                .boxed(),
            )
        }
        ViewRequest::SessionToolOutput { session, call_id } => {
            let conversation = reading(watching, session);
            Handled::Later(async move { conversation?.tool_output(call_id).await }.boxed())
        }
        ViewRequest::SessionImage { session, image } => {
            // A chat's earlier file serves its own images; its current view serves the rest.
            let daemon = daemon.clone();
            let conversation = reading(watching, session);
            Handled::Later(
                async move {
                    match daemon.chat_image(session, image).await {
                        Some(found) => found,
                        None => conversation?.image(image).await,
                    }
                }
                .boxed(),
            )
        }
        ViewRequest::PreviewsList { session } => previews::list(daemon, session),
        ViewRequest::PreviewPage {
            preview,
            revision,
            variant,
        } => previews::page(daemon, crate::previews::RevisionRef { preview, revision }, variant),
        ViewRequest::CommentAdd {
            preview,
            revision,
            variant,
            key,
            size,
            target,
            text,
            picture,
        } => previews::add_comment(
            daemon,
            crate::previews::comments::NewComment {
                on: crate::previews::RevisionRef { preview, revision },
                variant,
                key,
                size,
                target: *target,
                text,
                picture: Vec::new(),
            },
            picture,
        ),
        ViewRequest::CommentEdit { preview, number, text } => {
            previews::edit_comment(daemon, crate::previews::comments::CommentRef { preview, number }, text)
        }
        ViewRequest::CommentDelete { preview, number } => {
            previews::delete_comment(daemon, crate::previews::comments::CommentRef { preview, number })
        }
        ViewRequest::CommentsSend { preview } => previews::send_comments(daemon, preview),
        ViewRequest::SessionFileReview { session, question } => {
            let handle = match find(session) {
                Ok(handle) => handle,
                Err(e) => return Err(e).into(),
            };
            let (tx, rx) = oneshot::channel();
            if handle.tx.send(SessionCmd::FileReview { question, reply: tx }).is_err() {
                return Err("session ended".to_string()).into();
            }
            // The session hands over the changes; reading the files, diffing, and highlighting happen off its task.
            Handled::Later(
                async move {
                    let (changes, workspace) = rx.await.map_err(|_| "session ended".to_string())??;
                    tokio::task::spawn_blocking(move || {
                        let files: Vec<_> = changes.iter().map(|change| change.diff(&workspace)).collect();
                        Ok::<_, String>(serde_json::json!({ "files": files }))
                    })
                    .await
                    .map_err(|e| e.to_string())?
                }
                .boxed(),
            )
        }
        ViewRequest::SessionToolDiff { session, call_id } => {
            let conversation = reading(watching, session);
            // As a review's: reading the file, diffing, and highlighting happen off the session's task.
            Handled::Later(
                async move {
                    let (change, before, workspace) = conversation?.tool_change(call_id).await?;
                    tokio::task::spawn_blocking(move || {
                        serde_json::to_value(crate::session::file_change::diff(
                            &change,
                            &before,
                            workspace.as_deref(),
                        ))
                        .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                }
                .boxed(),
            )
        }
        ViewRequest::FilesList(place) => {
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    let checkout = daemon.prompt_checkout(place).await.map_err(|e| e.to_string())?;
                    read_checkout(move || files::list(&checkout)).await
                }
                .boxed(),
            )
        }
        ViewRequest::AgentsList(place) => daemon
            .prompt_agents(place)
            .map(|agents| json!({"agents": agents}))
            .map_err(|e| e.to_string())
            .into(),
        ViewRequest::AgentFind { agent } => Ok(json!({"found": daemon.find_agent(agent)})).into(),
        ViewRequest::SessionFile { session, path, preview } => in_checkout(daemon, find(session), move |workspace| {
            files::read(workspace, &path, extent(preview))
        }),
        ViewRequest::SessionChanges { session } => in_checkout(daemon, find(session), changes::list),
        ViewRequest::SessionChangeDiff {
            session,
            path,
            scope,
            preview,
        } => in_checkout(daemon, find(session), move |workspace| {
            changes::diff(workspace, &path, scope, extent(preview))
        }),
        ViewRequest::CodeHighlight { language, code } => Handled::Later(
            async move {
                tokio::task::spawn_blocking(move || {
                    let language = language.as_deref().and_then(crate::code::Language::from_name);
                    let highlighted = crate::code::highlight(language, &code);
                    let mut reply = serde_json::to_value(&*highlighted).map_err(|e| e.to_string())?;
                    if let (Some(language), Value::Object(map)) = (language, &mut reply) {
                        map.insert("language".into(), json!(language));
                    }
                    Ok(reply)
                })
                .await
                .map_err(|e| e.to_string())?
            }
            .boxed(),
        ),
        ViewRequest::SessionSend {
            session,
            message_id,
            text,
            mode,
            draft,
        } => {
            crate::log!("view client {watcher}: message received for session {session}");
            let mode = match mode {
                SendModeWire::Prompt => SendMode::Prompt,
                SendModeWire::Steer => SendMode::Steer,
                SendModeWire::FollowUp => SendMode::FollowUp,
            };
            // The box's images go with the message. A repeat of a sent message (the same id) is answered by the
            // session before it reads them, and its draft is gone by then.
            let images = match draft
                .as_ref()
                .map(|draft| daemon.images_for_pi(&crate::daemon::SentDraft::Box(draft.clone()), session))
                .transpose()
            {
                Ok(images) => images.unwrap_or_default(),
                Err(e) => return Handled::Now(Err(e.to_string())),
            };
            let command = ViewCommand::Send {
                message: message_id,
                text: text.written(),
                images,
                mode,
                from: crate::session::SentBy::User,
            };
            if let Err(e) = daemon.enter_session_worker(session) {
                return Handled::Now(Err(e.to_string()));
            }
            let daemon = daemon.clone();
            match view_command(find(session), watcher, command) {
                Handled::Now(result) => Handled::Now(result),
                Handled::Later(outcome) => Handled::Later(
                    async move {
                        let mut result = outcome.await;
                        match &mut result {
                            Ok(data) => {
                                crate::log!("view client {watcher}: message acknowledged for session {session}");
                                // Sent: the composer's draft is done. A queued message sent as edited gives the box
                                // back what it had before the edit.
                                let box_key = daemon.session_box_key(session);
                                let mut answer = daemon.message_sent(session);
                                let restore = data.as_object_mut().and_then(|d| d.remove("restore"));
                                // Under the box's key: the one sent, else the session's draft's (a box sends its key
                                // only with images), else a new one.
                                let key = draft.or(box_key).or_else(|| {
                                    crate::session::DraftKey::parse(&format!("restored-{}", crate::session::now_ms()))
                                });
                                if let (Some(restore), Some(key)) = (restore, key) {
                                    let content = crate::session::queue::BoxContent {
                                        text: serde_json::from_value(restore["text"].clone()).unwrap_or_default(),
                                        images: restore["images"].as_array().cloned().unwrap_or_default(),
                                    };
                                    match daemon.fill_session_box(session, key, &content) {
                                        Ok(restored) => answer = Some(restored),
                                        Err(e) => crate::log!("session {session}: can't restore its prompt box: {e}"),
                                    }
                                }
                                if let Some(answer) = answer {
                                    *data = answer.in_reply(data.take());
                                }
                            }
                            Err(_) => crate::log!("view client {watcher}: message refused for session {session}"),
                        }
                        result
                    }
                    .boxed(),
                ),
            }
        }
        ViewRequest::SessionAbort { session } => view_command(find(session), watcher, ViewCommand::Abort),
        ViewRequest::QueueRemove { session, message } => {
            queue_change(daemon, find(session), session, QueueCommand::Remove(message), None)
        }
        ViewRequest::QueueSwitch { session, message } => {
            queue_change(daemon, find(session), session, QueueCommand::Switch(message), None)
        }
        ViewRequest::QueueSend { session, message } => {
            queue_change(daemon, find(session), session, QueueCommand::SendNow(message), None)
        }
        ViewRequest::QueueEdit {
            session,
            message,
            draft,
        } => {
            let previous = match daemon.session_box(session) {
                Ok(previous) => previous,
                Err(e) => return Handled::Now(Err(e.to_string())),
            };
            queue_change(
                daemon,
                find(session),
                session,
                QueueCommand::Edit { message, previous },
                Some(draft),
            )
        }
        ViewRequest::QueueCancelEdit { session, draft } => {
            queue_change(daemon, find(session), session, QueueCommand::CancelEdit, Some(draft))
        }
        ViewRequest::SessionAnswer {
            session,
            question,
            answer,
        } => {
            let answer = GivenAnswer::Filled(answer);
            view_command(find(session), watcher, ViewCommand::Answer { question, answer })
        }
        ViewRequest::SessionApprove { session, question } => {
            let answer = GivenAnswer::PlainYes;
            view_command(find(session), watcher, ViewCommand::Answer { question, answer })
        }
        ViewRequest::CredentialsList => Ok(json!(daemon.credentials())).into(),
        ViewRequest::CredentialsRefresh { secrets, wait } => {
            crate::log!("view client {watcher}: refresh credentials {secrets:?} (wait: {wait})");
            let daemon = daemon.clone();
            Handled::Later(
                async move {
                    daemon
                        .refresh_credentials(secrets, wait)
                        .await
                        .map(|reply| json!(reply))
                        .map_err(|e| e.to_string())
                }
                .boxed(),
            )
        }
        ViewRequest::CredentialsCancel => daemon
            .cancel_credential_refresh()
            .map(|()| json!({}))
            .map_err(|e| e.to_string())
            .into(),
        ViewRequest::ChatOpen { subject } => {
            crate::log!("view client {watcher}: open a chat");
            chats::open(daemon, subject)
        }
        ViewRequest::ChatSend {
            chat,
            message_id,
            text,
            mode,
            draft,
        } => {
            crate::log!("view client {watcher}: message received for chat {chat}");
            let mode = match mode {
                SendModeWire::Prompt => SendMode::Prompt,
                SendModeWire::Steer => SendMode::Steer,
                SendModeWire::FollowUp => SendMode::FollowUp,
            };
            chats::send(daemon, chat, message_id, text, mode, draft)
        }
        ViewRequest::ChatStop { chat } => chats::stop(daemon, chat),
        ViewRequest::ChatClear { chat } => {
            crate::log!("view client {watcher}: clear chat {chat}");
            chats::clear(daemon, chat)
        }
        ViewRequest::ChatSetGates { chat, gates } => chats::set_gates(daemon, chat, gates),
        ViewRequest::ChatChoose { chat, models, over } => chats::choose(daemon, chat, models, over),
        ViewRequest::ChatMemory { chat } => chats::memory(daemon, chat),
        ViewRequest::ChatMemoryChange { chat, change } => chats::memory_change(daemon, chat, change),
        ViewRequest::ChatMemorySource { chat, entry } => chats::memory_source(daemon, chat, entry),
        ViewRequest::Presence { user } => {
            use crate::daemon::UserAt;
            let user = match user {
                UserAtWire::At(session) => UserAt::Session(session),
                UserAtWire::Left { idle_ms } => UserAt::Left {
                    idle: std::time::Duration::from_millis(idle_ms),
                },
            };
            daemon.present(watcher, notified.as_deref(), user);
            Ok(json!({})).into()
        }
        ViewRequest::DevicesRegister { device, address } => daemon
            .register_device(device.clone(), address)
            .map(|registered| {
                *notified = Some(device);
                json!(registered)
            })
            .map_err(|e| e.to_string())
            .into(),
        ViewRequest::DevicesUnregister { device } => {
            *notified = None;
            daemon
                .unregister_device(&device)
                .map(|()| json!({}))
                .map_err(|e| e.to_string())
                .into()
        }
        ViewRequest::ChatRestore { chat } => chats::restore(daemon, chat),
        ViewRequest::ChatDelete { chat } => chats::delete(daemon, chat),
    }
}

/// Work that reads files or the state database, off the connection's loop.
fn blocking<E: std::fmt::Display>(work: impl FnOnce() -> Result<Value, E> + Send + 'static) -> Handled {
    Handled::Later(
        async move {
            tokio::task::spawn_blocking(move || work().map_err(|e| e.to_string()))
                .await
                .map_err(|e| e.to_string())?
        }
        .boxed(),
    )
}

/// A worker the apps may delete: under the roots, as every path they send.
fn checked_worker(daemon: &Daemon, path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let roots = crate::apps::workspace_roots(&daemon.config().roots);
    // One that's gone is known by its source.
    let there = crate::daemon::deleted_workers_source(path).unwrap_or_else(|| path.to_path_buf());
    crate::apps::check_workspace(&roots, &there).map_err(|e| e.to_string())?;
    Ok(path.to_path_buf())
}

/// A route operation's reply: `{}` once it's done (or, for steps, started).
fn route(
    outcome: impl std::future::Future<Output = Result<(), crate::daemon::RouteError>> + Send + 'static,
) -> Handled {
    Handled::Later(async move { outcome.await.map(|()| json!({})).map_err(|e| e.to_string()) }.boxed())
}

fn view_command(handle: Result<SessionHandle, String>, watcher: ClientId, command: ViewCommand) -> Handled {
    ask(handle, |reply| SessionCmd::View {
        watcher,
        command,
        reply,
    })
}

/// A change to a queued message. Replies `{}`, what the box's draft is now when it changed the prompt box (`draft` is the
/// box's key: the box shows the queued message, or gets back what it had), or `{refused: {code, ...}, message}` when the queue
/// refused it (the message was sent, removed, or is being edited).
fn queue_change(
    daemon: &Arc<Daemon>,
    handle: Result<SessionHandle, String>,
    session: u64,
    command: QueueCommand,
    draft: Option<crate::session::DraftKey>,
) -> Handled {
    let handle = match handle {
        Ok(handle) => handle,
        Err(e) => return Handled::Now(Err(e)),
    };
    let (reply, outcome) = oneshot::channel();
    if handle.tx.send(SessionCmd::QueueChange { command, reply }).is_err() {
        return Handled::Now(Err("session ended".to_string()));
    }
    let daemon = daemon.clone();
    Handled::Later(
        async move {
            match outcome.await.map_err(|_| "session ended".to_string())? {
                Ok(QueueOutcome::Done) => Ok(json!({})),
                Ok(QueueOutcome::Content(content)) => {
                    let Some(key) = draft else { return Ok(json!({})) };
                    let answer = daemon
                        .fill_session_box(session, key, &content)
                        .map_err(|e| e.to_string())?;
                    Ok(json!(answer))
                }
                Err(refusal) => Ok(json!({"refused": refusal, "message": refusal.to_string()})),
            }
        }
        .boxed(),
    )
}

/// Reads the session's checkout, off its task and the connection's loop: Git runs, files are highlighted.
fn in_checkout<T: serde::Serialize + 'static>(
    daemon: &Arc<Daemon>,
    handle: Result<SessionHandle, String>,
    read: impl FnOnce(&std::path::Path) -> Result<T, files::CheckoutError> + Send + 'static,
) -> Handled {
    let key = match handle {
        Ok(handle) => handle.key,
        Err(e) => return Handled::Now(Err(e)),
    };
    let daemon = daemon.clone();
    Handled::Later(
        async move {
            let place = tokio::task::spawn_blocking(move || daemon.session_place(key))
                .await
                .map_err(|e| e.to_string())?
                .ok_or("session ended")?
                .map_err(|refusal| refusal.to_string())?;
            read_checkout(move || read(place.checkout())).await
        }
        .boxed(),
    )
}

async fn read_checkout<T: serde::Serialize>(
    read: impl FnOnce() -> Result<T, files::CheckoutError> + Send + 'static,
) -> Result<Value, String> {
    tokio::task::spawn_blocking(move || {
        let read = read().map_err(|e| e.to_string())?;
        serde_json::to_value(read).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn extent(preview: bool) -> files::Extent {
    match preview {
        true => files::Extent::Preview,
        false => files::Extent::Whole,
    }
}

/// Queues a command on the session now, in request order; its reply is waited for later.
fn ask(
    handle: Result<SessionHandle, String>,
    make: impl FnOnce(oneshot::Sender<Result<Value, String>>) -> SessionCmd,
) -> Handled {
    let handle = match handle {
        Ok(handle) => handle,
        Err(e) => return Handled::Now(Err(e)),
    };
    let (tx, rx) = oneshot::channel();
    if handle.tx.send(make(tx)).is_err() {
        return Handled::Now(Err("session ended".to_string()));
    }
    Handled::Later(async move { rx.await.map_err(|_| "session ended".to_string())? }.boxed())
}

/// Where the project an app names by its number is, held to the roots.
fn checked_project(
    daemon: &Daemon,
    project: crate::project::identity::ProjectId,
) -> Result<crate::project::place::CheckoutPlace, String> {
    daemon.project_place(project).map_err(|e| e.to_string())
}

/// The session list. Built for every change of any session and every request, so it starts no program: what takes one is
/// worked out in the background and kept (`daemon/chats/shown_defaults.rs`).
fn sessions_value(daemon: &Arc<Daemon>) -> Value {
    crate::processes::open_files::without_programs("the session list", || {
        let sessions = daemon.session_entries();
        let chats = daemon.chat_entries();
        let groups = daemon.session_groups(&sessions, &chats);
        json!({
            "sessions": sessions,
            "groups": groups,
            "chats": chats,
        })
    })
}

/// A build this slow is logged: the apps show what changed that much later.
const SLOW_LIST: std::time::Duration = std::time::Duration::from_millis(250);

/// The session list and the daemon's state, as an app on `device` is sent them.
fn pushed_lines(daemon: &Arc<Daemon>, device: crate::config::Device) -> pushed::Built {
    let began = std::time::Instant::now();
    let mut list = sessions_value(daemon);
    if let Value::Object(map) = &mut list {
        map.insert("type".into(), json!("sessions"));
    }
    let state = crate::processes::open_files::without_programs("the daemon's state", || daemon.state(device));
    let built = pushed::Built {
        list: list.to_string(),
        state: json!({"type": "daemon", "state": state}).to_string(),
    };
    let took = began.elapsed();
    if took >= SLOW_LIST {
        crate::log!("the session list took {}ms to build", took.as_millis());
    }
    built
}

fn reply(id: &Value, result: Result<Value, String>) -> Arc<str> {
    match result {
        Ok(data) => json!({"type": "reply", "id": id, "ok": true, "data": data}),
        Err(error) => json!({"type": "reply", "id": id, "ok": false, "error": error}),
    }
    .to_string()
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Requests about the user's work build no session list, whether or not it's the same as the last: a search runs at
    /// each key.
    #[tokio::test]
    async fn requests_about_work_build_no_session_list() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let builds = Arc::new(AtomicUsize::new(0));
        let count = builds.clone();
        let mut pushed = pushed::Pushed::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
            pushed::Built {
                list: "list".into(),
                state: "state".into(),
            }
        });
        pushed.subscribe();
        pushed.next().await;
        let mut built = async |request: Value| {
            let before = builds.load(Ordering::SeqCst);
            let request: ViewEnvelope = serde_json::from_value(request).unwrap();
            match After::of(&request.request) {
                After::Subscribe => pushed.subscribe(),
                After::List => pushed.changed(),
                After::Nothing => {}
            }
            let _ = tokio::time::timeout(std::time::Duration::from_millis(50), pushed.next()).await;
            builds.load(Ordering::SeqCst) - before
        };
        for request in [
            json!({"id": 1, "type": "items.search", "query": "login"}),
            json!({"id": 1, "type": "board.watch", "project": 1}),
            json!({"id": 1, "type": "item.unwatch", "item": 1}),
            json!({"id": 1, "type": "document.text", "document": 1, "revision": 1}),
            json!({"id": 1, "type": "item.file", "content": "a"}),
            json!({"id": 1, "type": "attempt.scratch", "attempt": 1}),
            json!({"id": 1, "type": "work.change", "key": "abcd-1234", "change": {"type": "waive", "item": 1}}),
        ] {
            assert_eq!(built(request.clone()).await, 0, "{request}");
        }
        assert_eq!(
            built(json!({"id": 1, "type": "session.mark_unread", "session": 1})).await,
            1
        );
    }
}
