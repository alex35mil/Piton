//! A seed's turns as a pi session file (version 3, pi's `docs/session-format.md`), so a stopped session shows its
//! conversation and resumes as any other.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::seed::Turn;
use crate::pi::models::SessionModel;

/// How long one turn takes, from the user's message to the next one's.
const TURN_MS: u64 = 20_000;

/// A conversation to write.
pub struct Conversation<'a> {
    pub title: &'a str,
    /// The folder its pi ran in.
    pub workspace: &'a Path,
    pub model: &'a SessionModel,
    /// Unix milliseconds of its last message.
    pub ended_at: u64,
    pub turns: &'a [Turn],
}

/// A written conversation.
#[derive(Debug)]
pub struct Written {
    pub file: PathBuf,
    /// Unix milliseconds of its start.
    pub started_at: u64,
}

fn iso(ms: u64) -> String {
    jiff::Timestamp::from_millisecond(ms as i64)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .strftime("%Y-%m-%dT%H:%M:%S.%3fZ")
        .to_string()
}

/// The file's entries, each the child of the one before.
struct Entries {
    lines: Vec<Value>,
    parent: Option<String>,
}

impl Entries {
    fn push(&mut self, at: u64, mut entry: Value) {
        let id = format!("{:08x}", self.lines.len());
        entry["id"] = json!(id);
        entry["parentId"] = json!(self.parent);
        entry["timestamp"] = json!(iso(at));
        self.lines.push(entry);
        self.parent = Some(id);
    }

    fn message(&mut self, at: u64, mut message: Value) {
        message["timestamp"] = json!(at);
        self.push(at, json!({ "type": "message", "message": message }));
    }
}

impl Conversation<'_> {
    /// Writes the conversation in `folder`, named as pi names its files.
    pub fn write(&self, folder: &Path) -> std::io::Result<Written> {
        let turns = self.turns.iter().map(|t| t.repeat as u64).sum::<u64>();
        let started_at = self.ended_at.saturating_sub(turns * TURN_MS);
        let id = uuid();
        let mut entries = Entries {
            lines: Vec::new(),
            parent: None,
        };
        let model = &self.model.model;
        entries.push(
            started_at,
            json!({ "type": "model_change", "provider": model.provider, "modelId": model.id }),
        );
        entries.push(
            started_at,
            json!({ "type": "thinking_level_change", "thinkingLevel": self.model.thinking.as_str() }),
        );
        entries.push(started_at, json!({ "type": "session_info", "name": self.title }));
        let mut number = 0;
        for turn in self.turns {
            for _ in 0..turn.repeat {
                self.turn(&mut entries, turn, number, started_at + number * TURN_MS);
                number += 1;
            }
        }
        let header = json!({
            "type": "session", "version": 3, "id": id, "timestamp": iso(started_at), "cwd": self.workspace,
        });
        let mut text = String::new();
        for line in std::iter::once(&header).chain(&entries.lines) {
            text.push_str(&line.to_string());
            text.push('\n');
        }
        let file = folder.join(format!("{}_{id}.jsonl", iso(started_at).replace([':', '.'], "-")));
        std::fs::write(&file, text)?;
        Ok(Written { file, started_at })
    }

    /// Turn `number`, starting at `at` and ending within [`TURN_MS`].
    fn turn(&self, entries: &mut Entries, turn: &Turn, number: u64, at: u64) {
        let text = |text: &str| json!([{ "type": "text", "text": text }]);
        entries.message(at, json!({ "role": "user", "content": text(&turn.user) }));
        if let Some(tool) = &turn.tool {
            let call = format!("seed-{number}");
            let block = json!({
                "type": "toolCall", "id": call, "name": "bash", "arguments": { "command": tool.command },
            });
            entries.message(at + 5_000, self.assistant(json!([block]), "toolUse"));
            entries.message(
                at + 10_000,
                json!({
                    "role": "toolResult", "toolCallId": call, "toolName": "bash", "content": text(&tool.output),
                    "isError": tool.failed,
                }),
            );
        }
        entries.message(at + TURN_MS, self.assistant(text(&turn.assistant), "stop"));
    }

    fn assistant(&self, content: Value, stop: &str) -> Value {
        let model = &self.model.model;
        json!({
            "role": "assistant", "content": content, "api": model.provider, "provider": model.provider,
            "model": model.id, "stopReason": stop,
            "usage": {
                "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
                "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 },
            },
        })
    }
}

/// A random UUID (version 4), as pi names its sessions.
fn uuid() -> String {
    let hex = crate::agent::random_hex(16);
    let hex = format!("{hex:0<32}");
    format!(
        "{}-{}-4{}-8{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..32]
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{dev::seed::Tool, pi};

    #[test]
    fn a_conversation_reads_back_as_pi_s() {
        let dir = tempfile::tempdir().unwrap();
        let model = super::super::scripted_model();
        let turns = [
            Turn {
                user: "Fix the login".into(),
                tool: None,
                assistant: "Done.".into(),
                repeat: 2,
            },
            Turn {
                user: "Run the tests".into(),
                tool: Some(Tool {
                    command: "npm test".into(),
                    output: "1 failed".into(),
                    failed: true,
                }),
                assistant: "One fails.".into(),
                repeat: 1,
            },
        ];
        let written = Conversation {
            title: "Login",
            workspace: Path::new("/p/app"),
            model: &model,
            ended_at: 1_700_000_060_000,
            turns: &turns,
        }
        .write(dir.path())
        .unwrap();
        assert_eq!(written.started_at, 1_700_000_000_000);
        assert!(pi::sessions::is_session_file(&written.file));
        let summary = pi::sessions::summarize(&written.file, 0).unwrap();
        assert_eq!(summary.name.as_deref(), Some("Login"));
        assert_eq!(summary.first_message.as_deref(), Some("Fix the login"));
        assert_eq!(summary.cwd, Path::new("/p/app"));
        assert_eq!(pi::sessions::selection(&written.file), model.main());

        // The apps' items: three exchanges, one with a failed tool call.
        let items = crate::session::file_items(1, &written.file, 1);
        let text = items.to_string();
        assert_eq!(text.matches("Fix the login").count(), 2);
        assert!(text.contains("npm test") && text.contains("One fails."), "{text}");

        // The last message is at the end the seed asked for.
        let file = std::fs::read_to_string(&written.file).unwrap();
        let last: Value = serde_json::from_str(file.lines().last().unwrap()).unwrap();
        assert_eq!(last["message"]["timestamp"], json!(1_700_000_060_000u64));
        assert_eq!(last["timestamp"], "2023-11-14T22:14:20.000Z");
    }
}
