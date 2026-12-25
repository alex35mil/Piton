//! pi's temporary state: what neither `get_state` nor `get_entries` contains, kept from the event stream as pi's
//! original records so a client that attaches mid-run gets it replayed (see "Replay" in docs/design.md). Also what
//! the session's status is derived from: a run, a compaction, a pending dialog.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use serde_json::{Map, Value};
use tokio::time::Instant;

#[derive(Default)]
pub struct Replay {
    compaction: Option<Arc<str>>,
    /// The message started but not ended: its `message_start` and `message_update` records.
    message: Vec<Arc<str>>,
    /// Running tools in start order: `tool_execution_start` and the latest `tool_execution_update` (each update carries
    /// the tool's latest partial result).
    tools: Vec<RunningTool>,
    queue: Option<Arc<str>>,
    /// Pending dialogs in request order, with their expiry.
    dialogs: Vec<Dialog>,
    status: BTreeMap<String, Arc<str>>,
    widgets: BTreeMap<String, Arc<str>>,
    run: Run,
}

/// Where pi's run is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Run {
    #[default]
    Idle,
    Active,
    /// The user aborted it, and it hasn't settled yet: nothing it still asks is shown.
    Aborting,
}

struct RunningTool {
    call_id: String,
    start: Arc<str>,
    update: Option<Arc<str>>,
}

struct Dialog {
    id: String,
    line: Arc<str>,
    expires: Option<Instant>,
    /// Asked during the current run and not by a command, so it can't outlive the run.
    in_run: bool,
    owner: Owner,
}

/// Whose dialog it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    /// pi's own (an extension's `select`, `confirm`, `input`, `editor`): answered by pi. The run's, during one.
    Pi,
    /// pi's own too, asked by a command the user ran: it stays when a run ends or is aborted.
    Command,
    /// One of the session's questions: answered by the daemon, never sent to pi.
    Piton,
}

impl Owner {
    /// Whether pi asked it, and takes its answer.
    fn through_pi(self) -> bool {
        match self {
            Owner::Pi | Owner::Command => true,
            Owner::Piton => false,
        }
    }

    /// Whether what it asks during a run belongs to the run.
    fn in_run(self) -> bool {
        match self {
            Owner::Pi | Owner::Piton => true,
            Owner::Command => false,
        }
    }
}

impl Dialog {
    fn pending(&self, now: Instant) -> bool {
        self.expires.is_none_or(|e| e > now)
    }
}

impl Replay {
    /// Follows one record with no dialog of a command's (`kind` is its `type`; `line` the record as pi wrote it).
    pub fn track(&mut self, kind: &str, record: &Map<String, Value>, line: &Arc<str>) {
        self.track_as(kind, record, line, Owner::Pi);
    }

    /// Follows one record, a dialog in it owned by `owner`: pi's records, and the dialogs the session's questions show.
    pub fn track_as(&mut self, kind: &str, record: &Map<String, Value>, line: &Arc<str>, owner: Owner) {
        match kind {
            "agent_start" => {
                self.run = match self.run {
                    Run::Idle | Run::Active => Run::Active,
                    // Only settling ends an aborted run.
                    Run::Aborting => Run::Aborting,
                }
            }
            "agent_settled" => {
                self.run = Run::Idle;
                self.message.clear();
                self.tools.clear();
                self.dialogs.retain(|d| !d.in_run);
            }
            "compaction_start" => self.compaction = Some(line.clone()),
            "compaction_end" => self.compaction = None,
            "message_start" => self.message = vec![line.clone()],
            "message_update" => {
                if !self.message.is_empty() {
                    self.message.push(line.clone());
                }
            }
            "message_end" => self.message.clear(),
            "tool_execution_start" => {
                if let Some(id) = str_field(record, "toolCallId") {
                    self.tools.push(RunningTool {
                        call_id: id,
                        start: line.clone(),
                        update: None,
                    });
                }
            }
            "tool_execution_update" => {
                if let Some(id) = str_field(record, "toolCallId")
                    && let Some(tool) = self.tools.iter_mut().find(|t| t.call_id == id)
                {
                    tool.update = Some(line.clone());
                }
            }
            "tool_execution_end" => {
                if let Some(id) = str_field(record, "toolCallId") {
                    self.tools.retain(|t| t.call_id != id);
                }
            }
            "queue_update" => self.queue = Some(line.clone()),
            "extension_ui_request" => self.track_ui(record, line, owner),
            _ => {}
        }
    }

    fn track_ui(&mut self, record: &Map<String, Value>, line: &Arc<str>, owner: Owner) {
        let method = record.get("method").and_then(Value::as_str).unwrap_or_default();
        match method {
            "select" | "confirm" | "input" | "editor" => {
                let Some(id) = str_field(record, "id") else { return };
                let expires = record
                    .get("timeout")
                    .and_then(Value::as_u64)
                    .map(|ms| Instant::now() + Duration::from_millis(ms));
                self.dialogs.push(Dialog {
                    id,
                    line: line.clone(),
                    expires,
                    in_run: self.run_active() && owner.in_run(),
                    owner,
                });
            }
            "setStatus" => {
                let Some(key) = str_field(record, "statusKey") else {
                    return;
                };
                match record.get("statusText") {
                    Some(Value::String(_)) => self.status.insert(key, line.clone()),
                    Some(_) | None => self.status.remove(&key),
                };
            }
            "setWidget" => {
                let Some(key) = str_field(record, "widgetKey") else {
                    return;
                };
                match record.get("widgetLines") {
                    Some(Value::Array(_)) => self.widgets.insert(key, line.clone()),
                    Some(_) | None => self.widgets.remove(&key),
                };
            }
            _ => {}
        }
    }

    /// The conversation was replaced (switch, new session, fork, clone): its in-progress state is gone.
    pub fn forget_conversation(&mut self) {
        self.message.clear();
        self.tools.clear();
        self.queue = None;
    }

    /// The records to replay to a client that attaches now, in the order docs/design.md gives.
    pub fn frames(&mut self) -> Vec<Arc<str>> {
        let now = Instant::now();
        self.dialogs.retain(|d| d.pending(now));
        let mut out = Vec::new();
        out.extend(self.compaction.iter().cloned());
        out.extend(self.message.iter().cloned());
        for tool in &self.tools {
            out.push(tool.start.clone());
            out.extend(tool.update.iter().cloned());
        }
        out.extend(self.queue.iter().cloned());
        out.extend(self.dialogs.iter().map(|d| d.line.clone()));
        out.extend(self.status.values().cloned());
        out.extend(self.widgets.values().cloned());
        out
    }

    /// The in-progress message and running tools, for the session view's rebuild.
    pub fn live_lines(&self) -> Vec<Arc<str>> {
        let mut lines = self.message.clone();
        for tool in &self.tools {
            lines.push(tool.start.clone());
            lines.extend(tool.update.iter().cloned());
        }
        lines
    }

    /// Pending dialogs' `extension_ui_request` records, in request order.
    pub fn pending_dialogs(&self) -> impl Iterator<Item = &Arc<str>> {
        let now = Instant::now();
        self.dialogs.iter().filter(move |d| d.pending(now)).map(|d| &d.line)
    }

    /// The pending dialogs' ids.
    pub fn pending_dialog_ids(&self) -> Vec<String> {
        let now = Instant::now();
        self.dialogs
            .iter()
            .filter(|d| d.pending(now))
            .map(|d| d.id.clone())
            .collect()
    }

    /// The pending dialog `id`'s `extension_ui_request` record.
    pub fn pending_dialog(&self, id: &str) -> Option<&Arc<str>> {
        let now = Instant::now();
        self.dialogs
            .iter()
            .find(|d| d.id == id && d.pending(now))
            .map(|d| &d.line)
    }

    /// Whether a dialog of pi's own is pending: the session's questions wait until it closes.
    pub fn pi_dialog_pending(&self) -> bool {
        let now = Instant::now();
        self.dialogs.iter().any(|d| d.owner.through_pi() && d.pending(now))
    }

    /// When the next of pi's pending dialogs expires (pi's `timeout` option): a question waiting behind it shows then.
    pub fn pi_dialog_expiry(&self) -> Option<Instant> {
        let now = Instant::now();
        self.dialogs
            .iter()
            .filter(|d| d.owner.through_pi() && d.pending(now))
            .filter_map(|d| d.expires)
            .min()
    }

    pub fn has_dialog(&self, id: &str) -> bool {
        self.dialogs.iter().any(|d| d.id == id)
    }

    /// Takes a dialog's answer: true the first time for a pending dialog, false when it's answered, expired, or
    /// unknown (pi would ignore the answer).
    pub fn answer_dialog(&mut self, id: &str) -> bool {
        let Some(pos) = self.dialogs.iter().position(|d| d.id == id) else {
            return false;
        };
        self.dialogs.remove(pos);
        true
    }

    /// The user aborted the run: takes pi's dialogs asked during it and returns their ids, for pi to be told they're
    /// cancelled. pi's abort waits for the run, and the run for its dialogs, unless whoever asked passed pi the run's
    /// signal. The session's own questions close with the tool call that asked.
    pub fn abort_run(&mut self) -> Vec<String> {
        match self.run {
            Run::Idle => return Vec::new(),
            Run::Active | Run::Aborting => self.run = Run::Aborting,
        }
        self.dialogs
            .extract_if(.., |d| d.in_run && d.owner.through_pi())
            .map(|d| d.id)
            .collect()
    }

    /// The id of the dialog `record` asks, when an aborted run asks it: it's cancelled instead of shown.
    pub fn asked_by_aborted_run(&self, record: &Map<String, Value>, owner: Owner) -> Option<String> {
        match self.run {
            Run::Aborting if owner.in_run() => {}
            Run::Idle | Run::Active | Run::Aborting => return None,
        }
        dialog_id(record)
    }

    /// pi closed its own dialog with this title without an answer: whether one was there. pi's extension names it by its
    /// title, since pi gives it no id.
    pub fn close_pi_dialog(&mut self, title: &str) -> bool {
        let before = self.dialogs.len();
        self.dialogs.retain(|d| {
            let titled = serde_json::from_str::<Value>(&d.line)
                .is_ok_and(|record| record.get("title").and_then(Value::as_str) == Some(title));
            !d.owner.through_pi() || !titled
        });
        self.dialogs.len() < before
    }

    pub fn needs_input(&self) -> bool {
        self.pending_dialogs().next().is_some()
    }

    /// A run or a compaction is active.
    pub fn working(&self) -> bool {
        self.run_active() || self.compaction.is_some()
    }

    fn run_active(&self) -> bool {
        match self.run {
            Run::Idle => false,
            Run::Active | Run::Aborting => true,
        }
    }
}

/// The id of the dialog `record` asks, when it asks one.
pub fn dialog_id(record: &Map<String, Value>) -> Option<String> {
    if record.get("type").and_then(Value::as_str) != Some("extension_ui_request") {
        return None;
    }
    match record.get("method").and_then(Value::as_str) {
        Some("select" | "confirm" | "input" | "editor") => str_field(record, "id"),
        Some(_) | None => None,
    }
}

fn str_field(map: &Map<String, Value>, key: &str) -> Option<String> {
    map.get(key).and_then(Value::as_str).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn feed(replay: &mut Replay, records: &[Value]) {
        for record in records {
            let map = record.as_object().unwrap();
            let line: Arc<str> = record.to_string().into();
            replay.track(map["type"].as_str().unwrap(), map, &line);
        }
    }

    fn types(lines: &[Arc<str>]) -> Vec<String> {
        lines
            .iter()
            .map(|l| {
                let v: Value = serde_json::from_str(l).unwrap();
                v["type"].as_str().unwrap().to_string() + v["method"].as_str().map_or("", |_| ":ui")
            })
            .collect()
    }

    #[test]
    fn mid_run_state_replays_in_order_and_clears_when_settled() {
        let mut replay = Replay::default();
        feed(
            &mut replay,
            &[
                json!({"type":"agent_start"}),
                json!({"type":"tool_execution_start","toolCallId":"t1"}),
                json!({"type":"tool_execution_update","toolCallId":"t1","partialResult":1}),
                json!({"type":"tool_execution_update","toolCallId":"t1","partialResult":2}),
                json!({"type":"message_start"}),
                json!({"type":"message_update"}),
                json!({"type":"queue_update","followUp":["x"]}),
                json!({"type":"extension_ui_request","id":"d1","method":"confirm"}),
                json!({"type":"extension_ui_request","id":"s","method":"setStatus","statusKey":"k","statusText":"busy"}),
            ],
        );
        assert!(replay.working() && replay.needs_input());
        assert_eq!(
            types(&replay.frames()),
            [
                "message_start",
                "message_update",
                "tool_execution_start",
                "tool_execution_update",
                "queue_update",
                "extension_ui_request:ui",
                "extension_ui_request:ui"
            ]
        );
        assert!(
            replay.frames()[3].contains("\"partialResult\":2"),
            "only the latest update"
        );
        feed(&mut replay, &[json!({"type":"agent_settled"})]);
        assert!(
            !replay.working() && !replay.needs_input(),
            "a run's dialogs end with it"
        );
        assert_eq!(types(&replay.frames()), ["queue_update", "extension_ui_request:ui"]);
    }

    #[test]
    fn an_abort_takes_the_runs_dialogs_and_refuses_later_ones() {
        let ask = |id: &str| json!({"type":"extension_ui_request","id":id,"method":"confirm"});
        let asked =
            |replay: &Replay, record: Value| replay.asked_by_aborted_run(record.as_object().unwrap(), Owner::Pi);
        let mut replay = Replay::default();
        feed(&mut replay, &[ask("before")]);
        assert!(replay.abort_run().is_empty(), "no run to abort");
        assert_eq!(asked(&replay, ask("idle")), None);

        feed(&mut replay, &[json!({"type":"agent_start"}), ask("d1"), ask("d2")]);
        let command = ask("command");
        let command = command.as_object().unwrap();
        let line: Arc<str> = ask("command").to_string().into();
        replay.track_as("extension_ui_request", command, &line, Owner::Command);
        assert_eq!(asked(&replay, ask("d3")), None);
        assert_eq!(replay.abort_run(), ["d1", "d2"]);
        assert_eq!(replay.pending_dialog_ids(), ["before", "command"], "not the run's");
        assert_eq!(replay.asked_by_aborted_run(command, Owner::Command), None);
        assert_eq!(asked(&replay, ask("d3")).as_deref(), Some("d3"));
        let status = json!({"type":"extension_ui_request","id":"s","method":"setStatus","statusKey":"k"});
        assert_eq!(asked(&replay, status), None, "not a dialog");
        assert!(replay.working(), "until it settles");

        feed(
            &mut replay,
            &[json!({"type":"agent_settled"}), json!({"type":"agent_start"})],
        );
        assert_eq!(asked(&replay, ask("d4")), None, "the next run asks again");
        assert!(replay.has_dialog("command"), "it outlives the run");
    }

    /// A dialog pi closed itself (a sign-in the browser completed) leaves by its title, and only pi's own does.
    #[test]
    fn pi_closes_its_dialog_by_title() {
        let mut replay = Replay::default();
        feed(
            &mut replay,
            &[
                json!({"type":"extension_ui_request","id":"d1","method":"input","title":"Waiting\nhttps://a/1"}),
                json!({"type":"extension_ui_request","id":"d2","method":"input","title":"Waiting\nhttps://a/2"}),
            ],
        );
        assert!(!replay.close_pi_dialog("Waiting"));
        assert!(replay.close_pi_dialog("Waiting\nhttps://a/1"));
        assert!(!replay.has_dialog("d1") && replay.has_dialog("d2"));
        assert!(replay.pi_dialog_pending());
        assert!(replay.close_pi_dialog("Waiting\nhttps://a/2"));
        assert!(!replay.needs_input());
        let piton = json!({"type":"extension_ui_request","id":"piton:write:1","method":"select","title":"Write?"});
        let line: Arc<str> = piton.to_string().into();
        replay.track_as("extension_ui_request", piton.as_object().unwrap(), &line, Owner::Piton);
        assert!(!replay.close_pi_dialog("Write?"));
    }

    #[test]
    fn a_dialog_is_answered_once() {
        let mut replay = Replay::default();
        feed(
            &mut replay,
            &[json!({"type":"extension_ui_request","id":"d1","method":"select","options":["a"]})],
        );
        assert!(replay.has_dialog("d1"));
        assert!(replay.answer_dialog("d1"));
        assert!(!replay.answer_dialog("d1"));
        assert!(!replay.needs_input());
    }

    /// Only pi's own pending dialogs hold the session's questions back: not the session's own, nor an expired one.
    #[tokio::test]
    async fn only_pi_dialogs_hold_the_slot() {
        let mut replay = Replay::default();
        let piton = json!({"type":"extension_ui_request","id":"piton:write:1","method":"select","options":["a"]});
        let line: Arc<str> = piton.to_string().into();
        replay.track_as("extension_ui_request", piton.as_object().unwrap(), &line, Owner::Piton);
        assert!(replay.needs_input() && !replay.pi_dialog_pending());
        feed(
            &mut replay,
            &[json!({"type":"extension_ui_request","id":"d1","method":"select","options":["a"],"timeout":50})],
        );
        assert!(replay.pi_dialog_pending());
        assert!(
            replay
                .pi_dialog_expiry()
                .is_some_and(|e| e <= Instant::now() + Duration::from_millis(50))
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(!replay.pi_dialog_pending(), "expired");
        feed(
            &mut replay,
            &[json!({"type":"extension_ui_request","id":"d2","method":"confirm"})],
        );
        assert!(replay.pi_dialog_pending() && replay.pi_dialog_expiry().is_none());
        replay.answer_dialog("d2");
        assert!(!replay.pi_dialog_pending());
    }
}
