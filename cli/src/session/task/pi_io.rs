//! The session task's traffic with pi: writing commands, reading its lines, announcing how it started, and routing its
//! responses to whoever asked.

use super::*;
use crate::session::{
    question::{Owner, extension::Dialog},
    usage::{ResponseUsage, Used},
};

/// The status key the pi package's status extension publishes its provider's rate limits under.
const LIMITS_STATUS: &str = "status:limits";

impl SessionTask {
    /// Writes a command to pi. A `prompt` waits until pi answered the one before it ([`PromptQueue`]).
    pub(super) fn send_to_pi(&mut self, value: &Value) {
        let prompt_id = match (
            value.get("type").and_then(Value::as_str),
            value.get("id").and_then(Value::as_str),
        ) {
            (Some("prompt"), Some(id)) => Some(id.to_string()),
            (Some(_) | None, Some(_) | None) => None,
        };
        match prompt_id {
            Some(id) => {
                if let Some(prompt) = self.prompts.submit(id, value.clone()) {
                    self.write_to_pi(&prompt);
                }
            }
            None => self.write_to_pi(value),
        }
        if value.get("type").and_then(Value::as_str) == Some("abort") {
            self.close_aborted_dialogs();
        }
    }

    /// Closes the aborted run's forms and dialogs, after pi read the abort, so the run can't go on as if they were answered:
    /// the one that shows, and those that wait or were pushed aside. A question waiting behind one shows when pi says
    /// more ([`Self::settle`]), not now: it may be the run's too.
    fn close_aborted_dialogs(&mut self) {
        self.replay.abort_run();
        if !self.replay.aborting() {
            return;
        }
        for id in self.questions.abort_run() {
            self.cancel_pi_dialog(&id);
        }
        self.sync_shared();
        self.publish_view_state();
    }

    /// Whose `dialog` is: a command's when pi is running one that isn't waiting for a dialog already.
    fn dialog_owner(&mut self, dialog: &Dialog) -> Owner {
        let questions = &self.questions;
        match self.prompts.command_asks(&dialog.id, |asked| questions.has_pi(asked)) {
            true => Owner::Command,
            false => Owner::Run,
        }
    }

    /// pi asks `dialog`: it waits its turn, unless an aborted run asks it, which gets a no at once.
    fn on_pi_dialog(&mut self, dialog: Dialog, record: &Map<String, Value>, line: String) {
        let owner = self.dialog_owner(&dialog);
        match self.aborted(owner) {
            true => self.cancel_pi_dialog(&dialog.id),
            false => {
                self.enqueue_pi(dialog, record, line.into(), owner);
                self.settle();
            }
        }
    }

    fn cancel_pi_dialog(&mut self, id: &str) {
        self.write_to_pi(&json!({"type": "extension_ui_response", "id": id, "cancelled": true}));
    }

    pub(super) fn write_to_pi(&mut self, value: &Value) {
        if let Some(tx) = &self.pi_tx {
            let _ = tx.send(value.to_string());
        }
    }

    /// fnox named another secret it couldn't read: the conversation's notice and the status entry show the list.
    pub(super) fn on_unresolved_secrets(&mut self) {
        let Some(status) = self.startup.fnox.as_ref().and_then(launch::fnox::StartupLog::status) else {
            return;
        };
        if let Some(notice) = self.startup.notice() {
            let changes = self.view.set_startup_notice(notice);
            self.broadcast(changes);
        }
        let record = json!({
            "type": "extension_ui_request",
            "id": STARTUP_UI_ID,
            "method": "setStatus",
            "statusKey": "piton-fnox",
            "statusText": status,
        });
        self.emit_record(record);
        // A warning read after pi's first record: tell the clients again, with the whole notice.
        if let Some(notify) = Some(&self.startup).filter(|s| s.announced).and_then(startup_notify) {
            for tx in self.clients.values() {
                let _ = tx.send(Frame::Record(notify.clone()));
            }
        }
    }

    /// pi is up, so fnox has printed its startup warnings: show the startup notice and tell the attached clients once.
    pub(super) fn announce_startup(&mut self) {
        if self.startup.announced {
            return;
        }
        self.startup.announced = true;
        if !self.startup.warnings.is_empty()
            && let Some(notice) = self.startup.notice()
        {
            let changes = self.view.set_startup_notice(notice);
            self.broadcast(changes);
        }
        if let Some(notify) = startup_notify(&self.startup) {
            for tx in self.clients.values() {
                let _ = tx.send(Frame::Record(notify.clone()));
            }
        }
    }

    /// A record the daemon makes in pi's format: tracked for replay like pi's own, and sent to attached clients.
    pub(super) fn emit_record(&mut self, record: Value) {
        let Value::Object(map) = record else { return };
        let kind = map.get("type").and_then(Value::as_str).unwrap_or_default().to_string();
        let line: Arc<str> = Value::Object(map.clone()).to_string().into();
        self.replay.track(&kind, &map, &line);
        for tx in self.clients.values() {
            let _ = tx.send(Frame::Record(line.clone()));
        }
    }

    pub(super) fn on_pi_line(&mut self, line: String) {
        self.announce_startup();
        let Ok(Value::Object(record)) = serde_json::from_str::<Value>(&line) else {
            return;
        };
        let kind = record
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if kind == "response" || kind == "bash_execution_update" {
            self.route_response(kind == "response", record);
            return;
        }
        // Private catalog for checking a configured name. Don't forward it to editors or replay it.
        if kind == "extension_ui_request"
            && record.get("method").and_then(Value::as_str) == Some("setStatus")
            && record.get("statusKey").and_then(Value::as_str) == Some("piton:providers")
        {
            let providers = record
                .get("statusText")
                .and_then(Value::as_str)
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or_default();
            self.view.set_providers(providers);
            return;
        }
        if kind == "queue_update" {
            // pi's queue holds only what the queue extension handed it at a boundary, for a moment: the queue clients see
            // is the daemon's (`handover.rs`).
            return;
        }
        if let Some(dialog) = Dialog::of_record(&record) {
            self.on_pi_dialog(dialog, &record, line);
            return;
        }
        let line: Arc<str> = line.into();
        for ended in self.calls.track(&kind, &record) {
            if let Some(network) = &mut self.network {
                network.forget(&ended);
            }
        }
        self.track(&kind, &record, &line);
        for tx in self.clients.values() {
            let _ = tx.send(Frame::Record(line.clone()));
        }
        let queued = self.view.queue_mut().messages().len();
        let doing = self.view.run_activity();
        let arriving = self.view.arrivals_mut().ids();
        let changes = self.view.apply(&kind, &record);
        self.report_usage(&record);
        // The item a send landed as goes first, then the state that no longer lists it as arriving.
        self.broadcast(changes);
        self.follow_runs(&kind);
        if self.view.arrivals_mut().ids() != arriving {
            self.publish_view_state();
        }
        if self.view.run_activity() != doing {
            // What the run is doing changed (thinking, writing, a tool): the state says it.
            self.publish_view_state();
        }
        if self.view.queue_mut().messages().len() != queued {
            // pi delivered a hand-off.
            self.queue_changed();
        }
        if kind == "message_end" {
            // A message joined the conversation: its time is the session's last activity.
            self.report_identity();
            // Other agents' messages arrived: the daemon marks them delivered.
            if let Some(ids) = record
                .get("message")
                .and_then(Value::as_object)
                .and_then(agent_message_ids)
            {
                let key = lock(&self.shared).key;
                (self.hooks.messages)(key, crate::session::MessagesHook::Arrived { ids });
            }
        }
        if kind == "extension_ui_request"
            && record.get("method").and_then(Value::as_str) == Some("setStatus")
            && record.get("statusKey").and_then(Value::as_str) == Some(LIMITS_STATUS)
            && let Some(report) = record
                .get("statusText")
                .and_then(Value::as_str)
                .and_then(crate::session::limits::Report::parse)
        {
            // The key first: the hook takes the daemon's locks, which mustn't wait while this session's is held.
            let key = lock(&self.shared).key;
            (self.hooks.limits)(key, report);
        }
        match kind.as_str() {
            // The name changed: the title follows, and a kept session saves it. The thinking level is the state's too.
            "session_info_changed" | "thinking_level_changed" => self.publish_view_state(),
            _ => {}
        }
        if rewrites_conversation(&kind, &record) {
            self.internal(Internal::Entries);
        }
        if kind == "compaction_end" {
            // pi refuses prompts while it compacts, and a compaction between runs has no boundary after it: what other
            // agents sent meanwhile is offered again, which does nothing during a run.
            let waiting = self.view.waiting_messages().to_vec();
            self.messages_waiting(waiting);
        }
        // A question that ended with the run makes room for the next.
        self.settle();
    }

    /// Tells the daemon what pi says was used, if `record` does. The view has followed it, so it knows its run.
    fn report_usage(&mut self, record: &Map<String, Value>) {
        if record.get("type").and_then(Value::as_str) == Some("compaction_start") {
            self.compacts_with = self.session_model();
        }
        if let Some(used) = Used::of_record(record, || self.compacts_with.take().map(Into::into)) {
            let run_started = self.view.run_started_at();
            let key = lock(&self.shared).key;
            (self.hooks.used)(key, ResponseUsage { run_started, used });
        }
    }

    /// pi ended. One that's stopped while it writes an answer saves the answer with its usage, and reports neither
    /// (docs/pi-findings.md, "Usage").
    pub(super) fn report_cut_off_answer(&mut self) {
        let Some(since) = self.replay.answering_since() else {
            return;
        };
        let file = lock(&self.shared).file.clone().map(PathBuf::from);
        if let Some(message) = file.and_then(|file| crate::pi::sessions::answer_since(&file, since))
            && let Value::Object(record) = json!({"type": "message_end", "message": message})
        {
            self.report_usage(&record);
        }
    }

    /// pi's temporary state now, as records for the view's rebuild: the in-progress message and running tools.
    pub(super) fn live_records(&self) -> Vec<Map<String, Value>> {
        self.replay
            .live_lines()
            .into_iter()
            .filter_map(|l| match serde_json::from_str::<Value>(&l) {
                Ok(Value::Object(map)) => Some(map),
                Ok(_) | Err(_) => None,
            })
            .collect()
    }

    pub(super) fn route_response(&mut self, is_response: bool, mut record: Map<String, Value>) {
        let Some(id) = record.get("id").and_then(Value::as_str).map(str::to_string) else {
            return;
        };
        if is_response && let Some(next) = self.prompts.answered(&id) {
            self.write_to_pi(&next);
        }
        // Any prompt pi started a run with or queued: a run may be active before its `agent_start` arrives.
        if is_response
            && record.get("command").and_then(Value::as_str) == Some("prompt")
            && matches!(Answer::of(&view_result(&record)), Answer::Started)
        {
            self.view.arrivals_mut().run_started();
        }
        let pending = if is_response { self.pending.remove(&id) } else { None };
        let route = match pending {
            Some(p) => Some(p),
            // `bash_execution_update` repeats the command id while the command is still pending.
            None if !is_response => self.pending.get(&id).and_then(|p| match p {
                Pending::Client { client, outstanding } => Some(Pending::Client {
                    client: *client,
                    outstanding: outstanding.clone(),
                }),
                Pending::Internal(command) => Some(Pending::Internal(command.clone())),
                // Native clients don't send `bash`; nothing streams to a view reply.
                Pending::View { .. }
                | Pending::Send { .. }
                | Pending::SettledStats
                | Pending::NewConversation { .. } => None,
            }),
            None => None,
        };
        match route {
            Some(Pending::Client { client, outstanding }) => {
                if is_response {
                    self.after_response(&outstanding.command, &record);
                }
                match outstanding.original_id {
                    Some(original) => record.insert("id".into(), original),
                    None => record.remove("id"),
                };
                if let Some(tx) = self.clients.get(&client) {
                    let _ = tx.send(Frame::Record(Value::Object(record).to_string().into()));
                }
            }
            Some(Pending::Internal(command)) if is_response => {
                self.after_response(command.kind(), &record);
                self.restore_answered(&command, &record);
            }
            Some(Pending::View { command, reply }) if is_response => {
                self.after_response(&command, &record);
                let result = match command.as_str() {
                    // The list as the apps take it, with the session's current model and level as its default.
                    "get_available_models" => view_result(&record).map(|data| self.view.model_list(&data)),
                    // Its reply carries the whole model; the view state says what changed.
                    "set_model" | "set_thinking_level" => view_result(&record).map(|_| json!({})),
                    _ => view_result(&record),
                };
                let _ = reply.send(result);
            }
            Some(Pending::Send { command, message }) if is_response => {
                self.after_response(&command, &record);
                self.answer_sent(&message, view_result(&record));
            }
            Some(Pending::SettledStats) if is_response => {
                self.after_response("get_session_stats", &record);
                // Read now, not at the response: a message queued meanwhile starts a run the rotation mustn't cut.
                if self.view.queue_mut().messages().is_empty() && !self.replay.working() {
                    let context_tokens = record
                        .get("data")
                        .and_then(|d| d.pointer("/contextUsage/tokens"))
                        .and_then(Value::as_u64);
                    let key = lock(&self.shared).key;
                    (self.hooks.settled)(key, crate::session::Settled { context_tokens });
                }
            }
            Some(Pending::NewConversation { main, reply }) if is_response => match view_result(&record) {
                Ok(data) => {
                    let kept = self.session_model().map(|model| model.main()).unwrap_or_default();
                    match main.or(kept).session() {
                        Some(model) => {
                            self.restoring = Some(Restoring {
                                model,
                                waiting: Some((reply, data)),
                            });
                        }
                        // pi never said what it runs on, and nothing was chosen: there's nothing to set.
                        None => {
                            let _ = reply.send(Ok(data));
                        }
                    }
                    self.after_response("new_session", &record);
                }
                Err(error) => {
                    let _ = reply.send(Err(error));
                }
            },
            Some(
                Pending::Internal(_)
                | Pending::View { .. }
                | Pending::Send { .. }
                | Pending::SettledStats
                | Pending::NewConversation { .. },
            )
            | None => {}
        }
    }

    /// Keeps the session's id and file current after commands that change the conversation.
    pub(super) fn after_response(&mut self, command: &str, record: &Map<String, Value>) {
        let success = record.get("success").and_then(Value::as_bool).unwrap_or(false);
        if !success {
            if command == "get_entries" {
                let key = lock(&self.shared).key;
                crate::log!("session {key}: get_entries failed; the view keeps its previous items");
                let changes = self.view.cancel_reset();
                self.broadcast(changes);
                // Watchers that waited for the rebuild get the view as it is, instead of waiting forever.
                self.send_waiting_snapshots();
            }
            return;
        }
        match command {
            "get_session_stats" => {
                if let Some(data) = record.get("data") {
                    self.on_session_stats(data);
                }
            }
            "get_state" => {
                if let Some(Value::Object(data)) = record.get("data") {
                    let mut shared = lock(&self.shared);
                    shared.id = data.get("sessionId").and_then(Value::as_str).map(str::to_string);
                    shared.file = data.get("sessionFile").and_then(Value::as_str).map(str::to_string);
                    drop(shared);
                    let provider = self.view.provider().map(str::to_string);
                    self.view.on_state_data(data);
                    // The model's provider decides which account's limits the Limits widget shows.
                    if self.view.provider() != provider.as_deref() && !self.watchers.is_empty() {
                        self.want_context();
                    }
                }
                self.publish_view_state();
            }
            "get_entries" => {
                if let Some(Value::Object(data)) = record.get("data") {
                    // Messages pi's file has arrived, whatever the daemon saw (pi ended right after): none goes twice.
                    let ids: Vec<crate::messages::MessageId> = data
                        .get("entries")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|entry| {
                            entry
                                .as_object()
                                .filter(|e| e.get("type").and_then(Value::as_str) == Some("custom_message"))
                        })
                        .filter_map(agent_message_ids)
                        .flatten()
                        .collect();
                    if !ids.is_empty() {
                        let key = lock(&self.shared).key;
                        (self.hooks.messages)(key, crate::session::MessagesHook::Arrived { ids });
                    }
                    let live = self.live_records();
                    let reset = self.view.finish_reset(data, &live);
                    self.broadcast(vec![reset]);
                    self.publish_view_state();
                }
            }
            "switch_session" | "new_session" | "fork" | "clone" => {
                // The conversation changed: forget the old one's temporary state, ask for the new identity, and
                // rebuild the view.
                self.replay.forget_conversation();
                self.view.forget_conversation();
                // pi starts the new conversation on the model it was launched with, not the one the session had
                // (docs/pi-findings.md, "Resuming a session's model"): set the session's, the model first, as the view
                // had it before this `get_state` (or as a chat's new conversation runs on, `Pending::NewConversation`).
                if let Some(model) = self.session_model() {
                    self.internal(Internal::SetModel(model.model.clone()));
                    let waiting = self.restoring.take().and_then(|restoring| restoring.waiting);
                    self.restoring = Some(Restoring { model, waiting });
                }
                self.internal(Internal::State);
                self.internal(Internal::Entries);
                // Another conversation: its window use and the context's facts are read again.
                self.context_moved();
            }
            // pi emits no event for its own name change, or a model change, over RPC: read it back. (A thinking change
            // emits `thinking_level_changed`, but a model change clamps the level without one.) The session's model is
            // what the record keeps, so every command that can change it is followed by a read.
            "set_session_name" | "set_model" | "set_thinking_level" | "cycle_model" | "cycle_thinking_level" => {
                self.internal(Internal::State)
            }
            _ => {}
        }
    }
}

impl SessionTask {
    /// pi has the new conversation's model, or refused it: whoever asked for the conversation gets its reply.
    fn restored(&mut self) {
        if let Some((reply, data)) = self.restoring.take().and_then(|restoring| restoring.waiting) {
            let _ = reply.send(Ok(data));
        }
    }

    /// pi answered a step of setting the session's model after a replacement: the level follows the model (pi
    /// processes commands concurrently, and a model change resets the level), and the session's model is pi's again
    /// once both are set. A refusal ends it visibly, with a notice in the conversation.
    fn restore_answered(&mut self, command: &Internal, record: &Map<String, Value>) {
        let Some(model) = self.restoring.as_ref().map(|restoring| restoring.model.clone()) else {
            return;
        };
        match (command, view_result(record)) {
            (Internal::SetModel(_), Ok(_)) => self.internal(Internal::SetThinking(model.thinking)),
            // `after_response` read pi's state again: it has the restored model and level now.
            (Internal::SetThinking(_), Ok(_)) => self.restored(),
            (Internal::SetModel(_) | Internal::SetThinking(_), Err(error)) => {
                let key = lock(&self.shared).key;
                crate::log!("session {key}: can't set its model after a new conversation: {error}");
                let changes = self.view.add_notice(format!(
                    "pi started this conversation on another model and couldn't switch to {}: {error}",
                    model.model.pattern()
                ));
                self.broadcast(changes);
                self.restored();
                self.internal(Internal::State);
            }
            (Internal::State | Internal::Entries | Internal::SessionStats | Internal::Compact, Ok(_) | Err(_)) => {}
        }
    }
}

/// The ids of the agent messages a custom message (or its saved entry) carries: Piton's `piton-message` batches only.
fn agent_message_ids(message: &Map<String, Value>) -> Option<Vec<crate::messages::MessageId>> {
    let custom = message.get("role").and_then(Value::as_str) == Some("custom")
        || message.get("type").and_then(Value::as_str) == Some("custom_message");
    if !custom || message.get("customType").and_then(Value::as_str) != Some(crate::messages::CUSTOM_TYPE) {
        return None;
    }
    let details: crate::messages::BatchDetails = serde_json::from_value(message.get("details")?.clone()).ok()?;
    Some(details.ids())
}

/// Whether pi's record says the conversation was rewritten, so the view rebuilds from entries: a successful compaction
/// (`compaction_end` with a result), or a `compaction` entry an extension appended at a boundary, which pi reports only
/// as `entry_appended` (docs/pi-findings.md, "Boundary drafts").
fn rewrites_conversation(kind: &str, record: &Map<String, Value>) -> bool {
    match kind {
        "compaction_end" => record.get("result").is_some(),
        "entry_appended" => {
            record
                .get("entry")
                .and_then(|entry| entry.get("type"))
                .and_then(Value::as_str)
                == Some("compaction")
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn record(value: Value) -> Map<String, Value> {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_compaction_rewrites_the_conversation_however_pi_reports_it() {
        let done = record(json!({"type": "compaction_end", "result": {"summary": "s"}}));
        assert!(rewrites_conversation("compaction_end", &done));
        let failed = record(json!({"type": "compaction_end", "errorMessage": "too small"}));
        assert!(!rewrites_conversation("compaction_end", &failed));
        let cut = record(json!({"type": "entry_appended", "entry": {"type": "compaction", "id": "e9"}}));
        assert!(rewrites_conversation("entry_appended", &cut));
        let custom = record(json!({"type": "entry_appended", "entry": {"type": "custom_message", "id": "e9"}}));
        assert!(!rewrites_conversation("entry_appended", &custom));
    }

    /// A batch of agent messages says which arrived, live (`message_end`) and from pi's file; nothing else does.
    #[test]
    fn agent_messages_arrive_live_and_from_the_file() {
        let details = json!({"messages": [
            {"id": 4, "kind": "message", "from": {"name": "#12", "session": 9}, "text": "done"},
            {"id": 5, "kind": "notice", "from": {"name": "Piton"}, "text": "ended"}
        ]});
        let live = record(json!({"role": "custom", "customType": "piton-message", "content": "x", "details": details}));
        assert_eq!(agent_message_ids(&live), Some(vec![4, 5]));
        let saved = record(
            json!({"type": "custom_message", "customType": "piton-message", "content": "x", "details": details}),
        );
        assert_eq!(agent_message_ids(&saved), Some(vec![4, 5]));
        let other = record(json!({"role": "custom", "customType": "piton-chat-carry-over", "details": {}}));
        assert_eq!(agent_message_ids(&other), None);
        let user = record(json!({"role": "user", "customType": "piton-message", "details": details}));
        assert_eq!(agent_message_ids(&user), None, "only a custom message");
    }
}
