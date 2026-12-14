//! A chat's essential memory: a small Markdown file of lasting preferences, one list item per entry, each citing where
//! it came from in a trailing comment, so it can be checked or replaced when a newer exchange contradicts it:
//!
//! ```markdown
//! - Prefers dark themes <!-- id=3 source=user at=1765700000000 -->
//! - Keyboard first <!-- id=4 source=session file=2026-12-14T10-00-00-000Z_x.jsonl turn=12 at=1765700000000 -->
//! ```
//!
//! Changes are per entry, so the user's edit and the agent's write never overwrite each other. The file lives in
//! Piton's state folder, which the sandbox closes: it's read and written only through the daemon.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::MemorySettings;
use crate::config::tables::chats::WriteMode;

/// Where an entry came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    /// The user wrote it (an app's memory editor).
    User,
    /// The agent saved it from a session's turn: the pi file's name, and the turn's position in it.
    Session { file: String, turn: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub id: u32,
    pub text: String,
    pub source: Source,
    /// Unix milliseconds of its last change.
    pub at: u64,
}

/// A change to one entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    Add { text: String },
    Replace { id: u32, text: String },
    Remove { id: u32 },
}

/// Who makes a change: the user (anything), or the chat's agent (its write mode and the budget apply).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Writer {
    User,
    Agent { source: Source },
}

/// Why a change is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MemoryError {
    #[error("no memory entry {id}")]
    NoEntry { id: u32 },
    #[error("a memory entry needs text")]
    Empty,
    #[error("a memory entry can't contain \"<!--\" or \"-->\"")]
    Comment,
    /// The chat's write mode is `manual`: only the user edits memory.
    #[error("this chat's memory is edited only by the user")]
    Manual,
    /// The agent's change would grow memory past its budget: merge or remove entries first.
    #[error("memory is at {size} of its {budget} tokens: merge or remove entries before adding")]
    OverBudget { budget: u32, size: u32 },
}

/// A chat's memory: its entries in order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Memory {
    pub entries: Vec<Entry>,
}

/// Memory as clients and the agent see it: its entries, size, budget, and a warning past the budget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryView {
    pub entries: Vec<Entry>,
    /// In estimated tokens.
    pub size: u32,
    pub budget: u32,
    pub write_mode: WriteMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

impl Memory {
    /// Reads the file at `path`; an absent file is an empty memory. Lines that aren't entries are dropped.
    pub fn load(path: &Path) -> std::io::Result<Memory> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Memory::parse(&text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Memory::default()),
            Err(e) => Err(e),
        }
    }

    /// Writes the file at `path` (its folder created), owner-only.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let temporary = path.with_extension("md.new");
        std::fs::write(&temporary, self.render())?;
        std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600))?;
        std::fs::rename(&temporary, path)
    }

    fn parse(text: &str) -> Memory {
        let entries = text.lines().filter_map(parse_entry).collect();
        Memory { entries }
    }

    pub fn render(&self) -> String {
        self.entries
            .iter()
            .map(|entry| {
                let source = match &entry.source {
                    Source::User => "source=user".to_string(),
                    Source::Session { file, turn } => format!("source=session file={file} turn={turn}"),
                };
                format!("- {} <!-- id={} {source} at={} -->\n", entry.text, entry.id, entry.at)
            })
            .collect()
    }

    /// Its size in estimated tokens: characters ÷ 4, rounded up.
    pub fn size(&self) -> u32 {
        let chars: usize = self.entries.iter().map(|e| e.text.chars().count() + 3).sum();
        chars.div_ceil(4) as u32
    }

    pub fn view(&self, settings: &MemorySettings) -> MemoryView {
        let size = self.size();
        MemoryView {
            entries: self.entries.clone(),
            size,
            budget: settings.budget,
            write_mode: settings.write_mode,
            warning: (size > settings.budget).then(|| {
                format!(
                    "memory is at {size} of its {} tokens: it still loads in full; merge or remove entries",
                    settings.budget
                )
            }),
        }
    }

    /// Applies `change` by `writer` at `now`: the new memory, or why it's refused.
    pub fn apply(
        &self,
        change: Change,
        writer: &Writer,
        settings: &MemorySettings,
        now: u64,
    ) -> Result<Memory, MemoryError> {
        if let Writer::Agent { .. } = writer {
            match settings.write_mode {
                WriteMode::Manual => return Err(MemoryError::Manual),
                WriteMode::Autonomous | WriteMode::SaveExplicit | WriteMode::AlwaysAsk => {}
            }
        }
        let source = match writer {
            Writer::User => Source::User,
            Writer::Agent { source } => source.clone(),
        };
        let mut next = self.clone();
        match change {
            Change::Add { text } => {
                let id = self.entries.iter().map(|e| e.id).max().map_or(1, |max| max + 1);
                next.entries.push(Entry {
                    id,
                    text: clean(&text)?,
                    source,
                    at: now,
                });
            }
            Change::Replace { id, text } => {
                let entry = next
                    .entries
                    .iter_mut()
                    .find(|e| e.id == id)
                    .ok_or(MemoryError::NoEntry { id })?;
                entry.text = clean(&text)?;
                entry.source = source;
                entry.at = now;
            }
            Change::Remove { id } => {
                let before = next.entries.len();
                next.entries.retain(|e| e.id != id);
                if next.entries.len() == before {
                    return Err(MemoryError::NoEntry { id });
                }
            }
        }
        // The agent may shrink a full memory, never grow it; the user may.
        let size = next.size();
        match writer {
            Writer::Agent { .. } if size > settings.budget && size > self.size() => Err(MemoryError::OverBudget {
                budget: settings.budget,
                size,
            }),
            Writer::Agent { .. } | Writer::User => Ok(next),
        }
    }
}

/// An entry's text on one line, without a comment marker that would break the file.
fn clean(text: &str) -> Result<String, MemoryError> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return Err(MemoryError::Empty);
    }
    if text.contains("<!--") || text.contains("-->") {
        return Err(MemoryError::Comment);
    }
    Ok(text)
}

fn parse_entry(line: &str) -> Option<Entry> {
    let rest = line.strip_prefix("- ")?;
    let (text, comment) = rest.rsplit_once(" <!-- ")?;
    let comment = comment.strip_suffix(" -->")?;
    let mut id = None;
    let mut source = None;
    let mut file = None;
    let mut turn = None;
    let mut at = None;
    for field in comment.split(' ') {
        let (key, value) = field.split_once('=')?;
        match key {
            "id" => id = value.parse().ok(),
            "source" => source = Some(value),
            "file" => file = Some(value.to_string()),
            "turn" => turn = value.parse().ok(),
            "at" => at = value.parse().ok(),
            _ => {}
        }
    }
    let source = match (source?, file, turn) {
        ("user", _, _) => Source::User,
        ("session", Some(file), Some(turn)) => Source::Session { file, turn },
        _ => return None,
    };
    Some(Entry {
        id: id?,
        text: text.to_string(),
        source,
        at: at?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(budget: u32, write_mode: WriteMode) -> MemorySettings {
        MemorySettings { budget, write_mode }
    }

    fn agent() -> Writer {
        Writer::Agent {
            source: Source::Session {
                file: "s.jsonl".into(),
                turn: 4,
            },
        }
    }

    #[test]
    fn entries_round_trip_with_their_sources() {
        let s = settings(100, WriteMode::SaveExplicit);
        let memory = Memory::default()
            .apply(
                Change::Add {
                    text: "Prefers  dark\nthemes".into(),
                },
                &Writer::User,
                &s,
                1,
            )
            .unwrap()
            .apply(
                Change::Add {
                    text: "Keyboard first".into(),
                },
                &agent(),
                &s,
                2,
            )
            .unwrap();
        let text = memory.render();
        assert_eq!(
            text,
            "- Prefers dark themes <!-- id=1 source=user at=1 -->\n\
             - Keyboard first <!-- id=2 source=session file=s.jsonl turn=4 at=2 -->\n"
        );
        assert_eq!(Memory::parse(&format!("# Memory\n\n{text}stray line\n")), memory);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chats/1/memory.md");
        assert_eq!(Memory::load(&path).unwrap(), Memory::default());
        memory.save(&path).unwrap();
        assert_eq!(Memory::load(&path).unwrap(), memory);
    }

    #[test]
    fn changes_name_their_entry_and_the_text_stays_one_line() {
        let s = settings(100, WriteMode::Autonomous);
        let memory = Memory::default()
            .apply(Change::Add { text: "a".into() }, &Writer::User, &s, 1)
            .unwrap();
        let replaced = memory
            .apply(
                Change::Replace {
                    id: 1,
                    text: "b".into(),
                },
                &agent(),
                &s,
                2,
            )
            .unwrap();
        assert_eq!(replaced.entries[0].text, "b");
        assert!(matches!(replaced.entries[0].source, Source::Session { .. }));
        assert_eq!(
            memory.apply(Change::Remove { id: 9 }, &Writer::User, &s, 3),
            Err(MemoryError::NoEntry { id: 9 })
        );
        assert_eq!(
            memory.apply(Change::Add { text: " \n".into() }, &Writer::User, &s, 3),
            Err(MemoryError::Empty)
        );
        assert_eq!(
            memory.apply(Change::Add { text: "x --> y".into() }, &Writer::User, &s, 3),
            Err(MemoryError::Comment)
        );
        assert!(
            memory
                .apply(Change::Remove { id: 1 }, &Writer::User, &s, 3)
                .unwrap()
                .entries
                .is_empty()
        );
    }

    #[test]
    fn the_agent_can_t_grow_a_full_memory_or_write_a_manual_one() {
        let s = settings(5, WriteMode::SaveExplicit);
        let long = "a long preference of many words";
        let full = Memory::default()
            .apply(Change::Add { text: long.into() }, &Writer::User, &s, 1)
            .unwrap();
        let view = full.view(&s);
        assert!(view.warning.is_some() && view.size > 5);
        assert!(matches!(
            full.apply(Change::Add { text: "more".into() }, &agent(), &s, 2),
            Err(MemoryError::OverBudget { budget: 5, .. })
        ));
        // Shrinking is fine, and the user may grow it.
        full.apply(
            Change::Replace {
                id: 1,
                text: "short".into(),
            },
            &agent(),
            &s,
            2,
        )
        .unwrap();
        full.apply(Change::Add { text: "more".into() }, &Writer::User, &s, 2)
            .unwrap();
        let manual = settings(100, WriteMode::Manual);
        assert_eq!(
            Memory::default().apply(Change::Add { text: "x".into() }, &agent(), &manual, 1),
            Err(MemoryError::Manual)
        );
        Memory::default()
            .apply(Change::Add { text: "x".into() }, &Writer::User, &manual, 1)
            .unwrap();
    }
}
