//! `[chats]`: how each kind of chat runs, per scope (`[chats.app]`, `[chats.project]`, `[chats.parent]`). Every key is
//! optional and the nearest level that sets it wins; the defaults are the chat's (`crate::chat::Settings`). A parent
//! chat never rotates, so `[chats.parent]` takes no rotation, carry-over, or history keys.

use serde::{Deserialize, Serialize};

use super::{Merge, TableValue, nearer};
use crate::config::{
    ConfigDuration,
    model::key::{Issue, Key},
};

/// How each kind of chat runs: the app's chat (read from the global `config.toml`), each project's, and each Epic's or
/// parent Task's. Each key merges on its own, the nearest level winning; unset keys take the defaults shown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct ChatsTable {
    #[serde(skip_serializing_if = "RotatingChat::is_empty")]
    pub app: RotatingChat,
    #[serde(skip_serializing_if = "RotatingChat::is_empty")]
    pub project: RotatingChat,
    #[serde(skip_serializing_if = "ParentChat::is_empty")]
    pub parent: ParentChat,
}

/// An app or project chat: a chain of pi sessions, rotated after an idle gap or past a token budget.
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
    pub token_budget: Option<TokenBudget>,
    #[serde(skip_serializing_if = "CarryOver::is_empty")]
    pub carry_over: CarryOver,
    /// Whether each message carries its date and time, and the gap since the last one. Default: true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stamps: Option<bool>,
    /// The agent's search of the chat's earlier sessions, used when the user refers back.
    #[serde(skip_serializing_if = "HistorySearch::is_empty")]
    pub history_search: HistorySearch,
    /// The chat's essential memory: a small file of preferences and facts loaded into every session.
    #[serde(skip_serializing_if = "Memory::is_empty")]
    pub memory: Memory,
    /// A project's chat only (the app's starts no sessions): how many unfinished Tasks it may have started at once
    /// (`start_session`). Each of the project's sessions (a thread, or a session in a worker) has the same limit, with
    /// its own count. A Task holds its place until it's In Review or done. Default: 3.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_running: Option<u32>,
}

/// A parent's chat: one session, with pi's own compaction.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct ParentChat {
    /// How many unfinished Tasks the chat may have started at once (`start_session`). A Task holds its place until
    /// it's In Review or done. Default: 3.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_running: Option<u32>,
    /// Whether each message carries its date and time, and the gap since the last one. Default: true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stamps: Option<bool>,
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
    pub max_chars: Option<u32>,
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
    pub hits: Option<u32>,
    /// Each hit's snippet cap, in characters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_chars: Option<u32>,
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

impl RotatingChat {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl ParentChat {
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
pub enum TokenBudget {
    Tokens(u64),
    Window(WindowWord),
}

/// The word `"window"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowWord {
    Window,
}

crate::config::model::schema::described!(TokenBudget, "TokenBudget", {
    "oneOf": [
        { "type": "integer", "minimum": 1, "description": "Tokens." },
        { "const": "window", "description": "The model's context window: pi's own compaction." }
    ]
});

impl TableValue for ChatsTable {
    /// Counts of zero can't run a chat: a zero budget would rotate after every run, and a zero cap carries nothing.
    fn check(&self) -> Result<(), Issue> {
        let zero = |keys: &[&str]| Err(Issue::new(Key::of(keys), "must be more than 0"));
        if self.app.max_running.is_some() {
            return Err(Issue::new(
                Key::of(&["chats", "app", "max_running"]),
                "the app's chat starts no sessions: set it in [chats.project] or [chats.parent]",
            ));
        }
        if self.project.max_running == Some(0) {
            return zero(&["chats", "project", "max_running"]);
        }
        if self.parent.max_running == Some(0) {
            return zero(&["chats", "parent", "max_running"]);
        }
        for (scope, chat) in [("app", &self.app), ("project", &self.project)] {
            if chat.token_budget == Some(TokenBudget::Tokens(0)) {
                return zero(&["chats", scope, "token_budget"]);
            }
            if chat.carry_over.max_chars == Some(0) {
                return zero(&["chats", scope, "carry_over", "max_chars"]);
            }
            if chat.history_search.hits == Some(0) {
                return zero(&["chats", scope, "history_search", "hits"]);
            }
            if chat.history_search.max_chars == Some(0) {
                return zero(&["chats", scope, "history_search", "max_chars"]);
            }
            if chat.memory.budget == Some(0) {
                return zero(&["chats", scope, "memory", "budget"]);
            }
        }
        if self.parent.memory.budget == Some(0) {
            return zero(&["chats", "parent", "memory", "budget"]);
        }
        Ok(())
    }
}

impl Merge for ChatsTable {
    fn merge(&mut self, n: Self) {
        self.app.merge(n.app);
        self.project.merge(n.project);
        nearer(&mut self.parent.max_running, n.parent.max_running);
        nearer(&mut self.parent.stamps, n.parent.stamps);
        self.parent.memory.merge(n.parent.memory);
    }
}

impl RotatingChat {
    fn merge(&mut self, n: Self) {
        nearer(&mut self.idle_gap, n.idle_gap);
        nearer(&mut self.token_budget, n.token_budget);
        nearer(&mut self.carry_over.exchanges, n.carry_over.exchanges);
        nearer(&mut self.carry_over.max_chars, n.carry_over.max_chars);
        nearer(&mut self.stamps, n.stamps);
        nearer(&mut self.history_search.enabled, n.history_search.enabled);
        nearer(&mut self.history_search.hits, n.history_search.hits);
        nearer(&mut self.history_search.max_chars, n.history_search.max_chars);
        self.memory.merge(n.memory);
        nearer(&mut self.max_running, n.max_running);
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
            "[app]\nidle_gap = '30m'\ntoken_budget = 30000\nmemory = { budget = 1500, write_mode = 'manual' }",
        )
        .unwrap();
        let near: ChatsTable = toml::from_str(
            "[app]\nidle_gap = '5m'\nmemory = { write_mode = 'save-explicit' }\n[parent]\nstamps = false",
        )
        .unwrap();
        near.check().unwrap();
        far.merge(near);
        assert_eq!(far.app.idle_gap, Some(ConfigDuration::from_millis(300_000)));
        assert_eq!(far.app.token_budget, Some(TokenBudget::Tokens(30000)));
        let window: ChatsTable = toml::from_str("[project]\ntoken_budget = 'window'").unwrap();
        assert_eq!(
            window.project.token_budget,
            Some(TokenBudget::Window(WindowWord::Window))
        );
        assert!(toml::from_str::<ChatsTable>("[project]\ntoken_budget = 'huge'").is_err());
        assert_eq!(far.app.memory.budget, Some(1500));
        assert_eq!(far.app.memory.write_mode, Some(WriteMode::SaveExplicit));
        assert_eq!(far.parent.stamps, Some(false));
        assert!(far.project.is_empty());
    }

    #[test]
    fn a_parent_chat_takes_no_rotation_keys_and_counts_are_positive() {
        for key in [
            "idle_gap = '1m'",
            "token_budget = 1",
            "carry_over = {}",
            "history_search = {}",
        ] {
            assert!(
                toml::from_str::<ChatsTable>(&format!("[parent]\n{key}")).is_err(),
                "{key}"
            );
        }
        for bad in [
            "[project]\ntoken_budget = 0",
            "[app]\ncarry_over = { max_chars = 0 }",
            "[app]\nhistory_search = { hits = 0 }",
            "[parent]\nmemory = { budget = 0 }",
            "[project]\nmax_running = 0",
            "[parent]\nmax_running = 0",
            "[app]\nmax_running = 1",
        ] {
            let table: ChatsTable = toml::from_str(bad).unwrap();
            assert!(table.check().is_err(), "{bad}");
        }
        assert!(toml::from_str::<ChatsTable>("[app]\nmemory = { write_mode = 'sometimes' }").is_err());
    }

    /// Each chat kind has its own limit, merged on its own.
    #[test]
    fn project_and_parent_chats_have_their_own_limit() {
        let mut far: ChatsTable = toml::from_str("[project]\nmax_running = 1\n[parent]\nmax_running = 4").unwrap();
        let near: ChatsTable = toml::from_str("[parent]\nmax_running = 3").unwrap();
        far.merge(near);
        far.check().unwrap();
        assert_eq!((far.project.max_running, far.parent.max_running), (Some(1), Some(3)));
    }
}
