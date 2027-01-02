//! pi's temporary state: what neither `get_state` nor `get_entries` contains, kept from the event stream as pi's
//! original records so a client that attaches mid-run gets it replayed (see "Replay" in docs/design.md). Also what
//! the session's status is derived from: a run, a compaction. pi's dialogs are questions (`questions.rs`).

use std::{collections::BTreeMap, sync::Arc};

use serde_json::{Map, Value};

#[derive(Default)]
pub struct Replay {
    compaction: Option<Arc<str>>,
    /// The message started but not ended: its `message_start` and `message_update` records.
    message: Vec<Arc<str>>,
    /// Running tools in start order: `tool_execution_start` and the latest `tool_execution_update` (each update carries
    /// the tool's latest partial result).
    tools: Vec<RunningTool>,
    queue: Option<Arc<str>>,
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

impl Replay {
    /// Follows one record (`kind` is its `type`; `line` the record as pi wrote it).
    pub fn track(&mut self, kind: &str, record: &Map<String, Value>, line: &Arc<str>) {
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
            "extension_ui_request" => self.track_ui(record, line),
            _ => {}
        }
    }

    fn track_ui(&mut self, record: &Map<String, Value>, line: &Arc<str>) {
        let method = record.get("method").and_then(Value::as_str).unwrap_or_default();
        match method {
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

    /// The records to replay to a client that attaches now, in the order docs/design.md gives. `dialog` is the question
    /// that shows.
    pub fn frames(&self, dialog: Option<Arc<str>>) -> Vec<Arc<str>> {
        let mut out = Vec::new();
        out.extend(self.compaction.iter().cloned());
        out.extend(self.message.iter().cloned());
        for tool in &self.tools {
            out.push(tool.start.clone());
            out.extend(tool.update.iter().cloned());
        }
        out.extend(self.queue.iter().cloned());
        out.extend(dialog);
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

    /// When the agent's message that pi is writing started (Unix ms).
    pub fn answering_since(&self) -> Option<i64> {
        let record: Value = serde_json::from_str(self.message.first()?).ok()?;
        let message = record.get("message")?;
        match message.get("role")?.as_str()? {
            "assistant" => message.get("timestamp")?.as_i64(),
            _ => None,
        }
    }

    /// The user aborted the run: what it still asks until it settles is cancelled ([`Self::aborting`]). pi's abort waits
    /// for the run, and the run for its dialogs, unless whoever asked passed pi the run's signal.
    pub fn abort_run(&mut self) {
        self.run = match self.run {
            Run::Idle => Run::Idle,
            Run::Active | Run::Aborting => Run::Aborting,
        };
    }

    /// Whether the user aborted the run and it hasn't settled yet.
    pub fn aborting(&self) -> bool {
        match self.run {
            Run::Aborting => true,
            Run::Idle | Run::Active => false,
        }
    }

    /// A run or a compaction is active.
    pub fn working(&self) -> bool {
        self.run_active() || self.compaction.is_some()
    }

    pub fn run_active(&self) -> bool {
        match self.run {
            Run::Idle => false,
            Run::Active | Run::Aborting => true,
        }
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
                json!({"type":"extension_ui_request","id":"s","method":"setStatus","statusKey":"k","statusText":"busy"}),
            ],
        );
        assert!(replay.working());
        let dialog: Arc<str> = json!({"type":"extension_ui_request","id":"d1","method":"confirm"})
            .to_string()
            .into();
        assert_eq!(
            types(&replay.frames(Some(dialog))),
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
            replay.frames(None)[3].contains("\"partialResult\":2"),
            "only the latest update"
        );
        feed(&mut replay, &[json!({"type":"agent_settled"})]);
        assert!(!replay.working());
        assert_eq!(types(&replay.frames(None)), ["queue_update", "extension_ui_request:ui"]);
    }

    #[test]
    fn an_answer_is_written_from_its_start_to_its_end() {
        let mut replay = Replay::default();
        let start = |role: &str| json!({"type":"message_start","message":{"role":role,"timestamp":12}});
        feed(&mut replay, &[json!({"type":"agent_start"}), start("user")]);
        assert_eq!(replay.answering_since(), None);
        feed(&mut replay, &[json!({"type":"message_end"}), start("assistant")]);
        assert_eq!(replay.answering_since(), Some(12));
        feed(&mut replay, &[json!({"type":"message_end"})]);
        assert_eq!(replay.answering_since(), None);
    }

    /// An aborted run asks nothing more until it settles; the next one does.
    #[test]
    fn an_abort_lasts_until_the_run_settles() {
        let mut replay = Replay::default();
        replay.abort_run();
        assert!(!replay.aborting(), "no run to abort");
        feed(&mut replay, &[json!({"type":"agent_start"})]);
        assert!(!replay.aborting());
        replay.abort_run();
        feed(&mut replay, &[json!({"type":"agent_start"})]);
        assert!(replay.aborting() && replay.working(), "a retry doesn't end it");
        feed(
            &mut replay,
            &[json!({"type":"agent_settled"}), json!({"type":"agent_start"})],
        );
        assert!(!replay.aborting() && replay.working());
    }
}
