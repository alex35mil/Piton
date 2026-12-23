//! `[chats]`: how each kind of chat runs: `[chats.assistant]` (the app's chat), `[chats.project]`, and
//! `[chats.workstream]` (an Epic's or a parent Task's). Every key is optional and the nearest level that sets it wins; the
//! defaults are the chat's (`crate::chat::Settings`). A workstream's chat never rotates, so it takes no rotation,
//! carry-over, or history keys.

use serde::{Deserialize, Serialize};

use super::{Merge, TableValue, nearer};
use crate::config::{
    Choice, ConfigDuration,
    model::key::{Issue, Key},
};

/// How each kind of chat runs: the Assistant (read from the global `config.toml`), each project's chat, and each
/// workstream's (an Epic's or a parent Task's). Each key merges on its own, the nearest level winning; unset keys take the defaults shown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct ChatsTable {
    #[serde(skip_serializing_if = "RotatingChat::is_empty")]
    pub assistant: RotatingChat,
    #[serde(skip_serializing_if = "RotatingChat::is_empty")]
    pub project: RotatingChat,
    #[serde(skip_serializing_if = "WorkstreamChat::is_empty")]
    pub workstream: WorkstreamChat,
}

/// The Assistant's or a project's chat: a chain of pi sessions, rotated after an idle gap or past its context budget.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct RotatingChat {
    /// The gap since the last message after which the next prompt starts a new session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_gap: Option<ConfigDuration>,
    /// How large a session's context grows before the chat acts: a number of tokens (past it, a long run's earlier steps
    /// are summarized, and a settled session starts a new one), or `"window"`: the model's whole context window, where
    /// pi's own compaction takes over and the chat never starts a new session for its size. Default: `"window"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_budget: Option<ContextBudget>,
    #[serde(skip_serializing_if = "CarryOver::is_empty")]
    pub carry_over: CarryOver,
    /// Whether each message carries its date and time, and the gap since the last one. Default: true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamps: Option<bool>,
    /// The agent's search of the chat's earlier sessions, used when the user refers back.
    #[serde(skip_serializing_if = "HistorySearch::is_empty")]
    pub history_search: HistorySearch,
    /// The chat's essential memory: a small file of preferences and facts loaded into every session.
    #[serde(skip_serializing_if = "Memory::is_empty")]
    pub memory: Memory,
}

/// A workstream's chat (an Epic's or a parent Task's): one session, with pi's own compaction.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct WorkstreamChat {
    /// Whether each message carries its date and time, and the gap since the last one. Default: true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamps: Option<bool>,
    /// The chat's essential memory: a small file of preferences and facts loaded into every session.
    #[serde(skip_serializing_if = "Memory::is_empty")]
    pub memory: Memory,
}

/// What a new session carries over from the one before it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct CarryOver {
    /// The last exchanges carried over.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exchanges: Option<u32>,
    /// Each carried message's cap, in characters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_length: Option<u32>,
}

/// The agent's search of the chat's earlier sessions.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct HistorySearch {
    /// Whether the agent can search earlier sessions. Default: true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Hits a search returns at most.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub results: Option<u32>,
    /// Each hit's snippet cap, in characters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_length: Option<u32>,
}

/// The chat's essential memory.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct Memory {
    /// The memory file's budget, in estimated tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget: Option<u32>,
    /// How the agent writes to memory: `autonomous`, `save-explicit` (the default), `always-ask`, or `manual`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub write_mode: Option<WriteMode>,
}

/// How a chat's agent writes to its memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum WriteMode {
    /// Saves what it judges worth keeping, without telling the user.
    Autonomous,
    /// Saves what the user states outright and says so; asks before saving a guess.
    SaveExplicit,
    /// Asks before every save.
    AlwaysAsk,
    /// Never writes: only the user edits memory.
    Manual,
}

impl WriteMode {
    pub const CHOICES: [Choice; 4] = [
        Choice::described("autonomous", "Saves what it judges worth keeping, without telling you"),
        Choice::titled(
            "save-explicit",
            "Save Explicit",
            "Saves what you state outright and says so; asks before saving a guess",
        ),
        Choice::titled("always-ask", "Always Ask", "Asks before every save"),
        Choice::described("manual", "Never saves; only you edit memory"),
    ];
}

impl RotatingChat {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl WorkstreamChat {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl CarryOver {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl HistorySearch {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl Memory {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A chat's context budget: a number of tokens, or the model's context window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ContextBudget {
    Tokens(u64),
    Window(WindowWord),
}

/// The word `"window"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowWord {
    Window,
}

crate::config::model::schema::described!(ContextBudget, "ContextBudget", {
    "oneOf": [
        { "type": "integer", "minimum": 1, "description": "Tokens." },
        { "const": "window", "description": "The model's context window: pi's own compaction." }
    ]
});

impl TableValue for ChatsTable {
    /// Counts of zero can't run a chat: a zero budget would rotate after every run, and a zero cap carries nothing.
    fn check(&self) -> Result<(), Issue> {
        let zero = |keys: &[&str]| Err(Issue::new(Key::of(keys), "must be more than 0"));
        for (scope, chat) in [("assistant", &self.assistant), ("project", &self.project)] {
            if chat.context_budget == Some(ContextBudget::Tokens(0)) {
                return zero(&["chats", scope, "context_budget"]);
            }
            if chat.carry_over.message_length == Some(0) {
                return zero(&["chats", scope, "carry_over", "message_length"]);
            }
            if chat.history_search.results == Some(0) {
                return zero(&["chats", scope, "history_search", "results"]);
            }
            if chat.history_search.result_length == Some(0) {
                return zero(&["chats", scope, "history_search", "result_length"]);
            }
            if chat.memory.budget == Some(0) {
                return zero(&["chats", scope, "memory", "budget"]);
            }
        }
        if self.workstream.memory.budget == Some(0) {
            return zero(&["chats", "workstream", "memory", "budget"]);
        }
        Ok(())
    }
}

impl Merge for ChatsTable {
    fn merge(&mut self, n: Self) {
        self.assistant.merge(n.assistant);
        self.project.merge(n.project);
        nearer(&mut self.workstream.timestamps, n.workstream.timestamps);
        self.workstream.memory.merge(n.workstream.memory);
    }
}

impl RotatingChat {
    fn merge(&mut self, n: Self) {
        nearer(&mut self.idle_gap, n.idle_gap);
        nearer(&mut self.context_budget, n.context_budget);
        nearer(&mut self.carry_over.exchanges, n.carry_over.exchanges);
        nearer(&mut self.carry_over.message_length, n.carry_over.message_length);
        nearer(&mut self.timestamps, n.timestamps);
        nearer(&mut self.history_search.enabled, n.history_search.enabled);
        nearer(&mut self.history_search.results, n.history_search.results);
        nearer(&mut self.history_search.result_length, n.history_search.result_length);
        self.memory.merge(n.memory);
    }
}

impl Memory {
    fn merge(&mut self, n: Self) {
        nearer(&mut self.budget, n.budget);
        nearer(&mut self.write_mode, n.write_mode);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearer_keys_win_one_by_one() {
        let mut far: ChatsTable = toml::from_str(
            "[assistant]\nidle_gap = '30m'\ncontext_budget = 30000\nmemory = { budget = 1500, write_mode = 'manual' }",
        )
        .unwrap();
        let near: ChatsTable = toml::from_str(
            "[assistant]\nidle_gap = '5m'\nmemory = { write_mode = 'save-explicit' }\n[workstream]\ntimestamps = false",
        )
        .unwrap();
        near.check().unwrap();
        far.merge(near);
        assert_eq!(far.assistant.idle_gap, Some(ConfigDuration::from_millis(300_000)));
        assert_eq!(far.assistant.context_budget, Some(ContextBudget::Tokens(30000)));
        let window: ChatsTable = toml::from_str("[project]\ncontext_budget = 'window'").unwrap();
        assert_eq!(
            window.project.context_budget,
            Some(ContextBudget::Window(WindowWord::Window))
        );
        assert!(toml::from_str::<ChatsTable>("[project]\ncontext_budget = 'huge'").is_err());
        assert_eq!(far.assistant.memory.budget, Some(1500));
        assert_eq!(far.assistant.memory.write_mode, Some(WriteMode::SaveExplicit));
        assert_eq!(far.workstream.timestamps, Some(false));
        assert!(far.project.is_empty());
    }

    #[test]
    fn a_parent_chat_takes_no_rotation_keys_and_counts_are_positive() {
        for key in [
            "idle_gap = '1m'",
            "context_budget = 1",
            "carry_over = {}",
            "history_search = {}",
        ] {
            assert!(
                toml::from_str::<ChatsTable>(&format!("[workstream]\n{key}")).is_err(),
                "{key}"
            );
        }
        for bad in [
            "[project]\ncontext_budget = 0",
            "[assistant]\ncarry_over = { message_length = 0 }",
            "[assistant]\nhistory_search = { results = 0 }",
            "[workstream]\nmemory = { budget = 0 }",
        ] {
            let table: ChatsTable = toml::from_str(bad).unwrap();
            assert!(table.check().is_err(), "{bad}");
        }
        assert!(toml::from_str::<ChatsTable>("[assistant]\nmemory = { write_mode = 'sometimes' }").is_err());
        // Keys and tables this file had before.
        for gone in [
            "[project]\nmax_running = 2",
            "[app]\nidle_gap = '1m'",
            "[parent]\ntimestamps = true",
            "[project]\ntoken_budget = 1",
            "[project]\nstamps = true",
            "[project]\ncarry_over = { max_chars = 1 }",
            "[project]\nhistory_search = { hits = 1 }",
            "[project]\nhistory_search = { max_chars = 1 }",
        ] {
            assert!(toml::from_str::<ChatsTable>(gone).is_err(), "{gone}");
        }
    }
}
