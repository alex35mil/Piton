//! A chat's earlier sessions as turns: what the archive indexes for full-text search and what `chat_history_read`
//! returns. A pi file is read (never written) as pi's entries, its active branch from the last entry back, and cut into
//! turns: one user message and the assistant text that answered it. Tool calls, thinking, and compaction summaries are
//! left out: the archive keeps what was said.

use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    path::Path,
};

use serde::Serialize;
use serde_json::Value;

/// One exchange of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Turn {
    /// Its position in the session, from 0.
    pub turn: u32,
    /// The user message's time, Unix milliseconds.
    pub at: u64,
    pub user: String,
    pub assistant: String,
}

impl Turn {
    /// The text the index holds for it.
    pub fn text(&self) -> String {
        format!("user: {}\nassistant: {}", self.user, self.assistant)
    }

    /// The turn with each side cut to `max_chars` characters.
    pub fn capped(&self, max_chars: usize) -> Turn {
        Turn {
            user: cap(&self.user, max_chars),
            assistant: cap(&self.assistant, max_chars),
            ..self.clone()
        }
    }
}

fn cap(text: &str, max_chars: usize) -> String {
    match text.chars().count() > max_chars {
        true => format!(
            "{}…",
            text.chars().take(max_chars.saturating_sub(1)).collect::<String>()
        ),
        false => text.to_string(),
    }
}

/// The turns of the pi file at `file`; none when it can't be read.
pub fn turns_of(file: &Path) -> std::io::Result<Vec<Turn>> {
    let reader = BufReader::new(std::fs::File::open(file)?);
    let entries: Vec<Value> = reader
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_str(&line).ok())
        .collect();
    Ok(turns(&entries))
}

/// The turns of pi's entries (the file's lines; the header and other kinds are skipped).
pub fn turns(entries: &[Value]) -> Vec<Turn> {
    let by_id: HashMap<&str, &Value> = entries
        .iter()
        .filter_map(|e| e.get("id").and_then(Value::as_str).map(|id| (id, e)))
        .collect();
    // The active branch: from the last entry back through its parents.
    let mut branch = Vec::new();
    let mut cursor = entries.iter().rev().find_map(|e| e.get("id").and_then(Value::as_str));
    while let Some(id) = cursor {
        let Some(entry) = by_id.get(id) else { break };
        branch.push(*entry);
        cursor = entry.get("parentId").and_then(Value::as_str);
        if branch.len() > entries.len() {
            break;
        }
    }
    branch.reverse();
    let mut turns: Vec<Turn> = Vec::new();
    for entry in branch {
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(message) = entry.get("message") else { continue };
        let text = text_of(message.get("content"));
        match message.get("role").and_then(Value::as_str) {
            Some("user") => turns.push(Turn {
                turn: turns.len() as u32,
                at: message.get("timestamp").and_then(Value::as_u64).unwrap_or_default(),
                user: text,
                assistant: String::new(),
            }),
            Some("assistant") => {
                if let Some(turn) = turns.last_mut()
                    && !text.is_empty()
                {
                    if !turn.assistant.is_empty() {
                        turn.assistant.push_str("\n\n");
                    }
                    turn.assistant.push_str(&text);
                }
            }
            Some(_) | None => {}
        }
    }
    turns
}

/// The text of a message's content: a string, or its text blocks joined.
fn text_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        Some(Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_)) | None => String::new(),
    }
}

/// The turns around `turn`: `around` on each side, at most [`READ_LIMIT`] in all.
pub fn window(turns: &[Turn], turn: u32, around: u32) -> &[Turn] {
    let around = around.min(READ_LIMIT / 2) as usize;
    let at = (turn as usize).min(turns.len());
    let start = at.saturating_sub(around);
    let end = (at + around + 1).min(turns.len());
    &turns[start..end]
}

/// The most turns one read returns.
pub const READ_LIMIT: u32 = 9;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn message(id: &str, parent: Option<&str>, role: &str, content: Value, at: u64) -> Value {
        json!({"type":"message","id":id,"parentId":parent,"message":{"role":role,"content":content,"timestamp":at}})
    }

    #[test]
    fn turns_follow_the_active_branch_and_keep_only_what_was_said() {
        let entries = vec![
            json!({"type":"session","id":"s","cwd":"/p"}),
            message("a", None, "user", json!("first"), 1),
            message(
                "b",
                Some("a"),
                "assistant",
                json!([{"type":"thinking","thinking":"hm"},{"type":"text","text":"one"},{"type":"toolCall","name":"bash"}]),
                2,
            ),
            json!({"type":"message","id":"c","parentId":"b","message":{"role":"toolResult","content":[{"type":"text","text":"out"}]}}),
            message("d", Some("c"), "assistant", json!([{"type":"text","text":"two"}]), 3),
            // An abandoned branch.
            message("x", Some("d"), "user", json!("abandoned"), 4),
            json!({"type":"compaction","id":"e","parentId":"d","summary":"we talked"}),
            message("f", Some("e"), "user", json!([{"type":"text","text":"second"}]), 5),
        ];
        let turns = turns(&entries);
        assert_eq!(turns.len(), 2);
        assert_eq!((turns[0].turn, turns[0].at, turns[0].user.as_str()), (0, 1, "first"));
        assert_eq!(turns[0].assistant, "one\n\ntwo");
        assert_eq!((turns[1].user.as_str(), turns[1].assistant.as_str()), ("second", ""));
        assert_eq!(turns[0].text(), "user: first\nassistant: one\n\ntwo");
        assert_eq!(turns[0].capped(3).assistant, "on…");
    }

    #[test]
    fn a_window_is_centered_and_capped() {
        let turns: Vec<Turn> = (0..20)
            .map(|i| Turn {
                turn: i,
                at: 0,
                user: String::new(),
                assistant: String::new(),
            })
            .collect();
        let ids = |w: &[Turn]| w.iter().map(|t| t.turn).collect::<Vec<_>>();
        assert_eq!(ids(window(&turns, 5, 1)), [4, 5, 6]);
        assert_eq!(ids(window(&turns, 0, 2)), [0, 1, 2]);
        assert_eq!(window(&turns, 10, 100).len(), READ_LIMIT as usize);
        assert_eq!(ids(window(&turns, 19, 1)), [18, 19]);
    }
}
