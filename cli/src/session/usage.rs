//! What a run used: the tokens and the cost pi reports for each response as it ends, and the model they're for. This is the
//! only reader of them in pi's records, a session's pi's and a reviewer's alike. They make the same total as pi's
//! `get_session_stats` (`docs/pi-findings.md`, "Usage"). `state/runs.rs` keeps them, and no text goes there.

use serde_json::{Map, Value};

use crate::pi::models::{ModelRef, SessionModel, ThinkingLevel};

/// Whose tokens they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsedBy {
    Model {
        model: ModelRef,
        /// None: pi didn't say.
        thinking: Option<ThinkingLevel>,
    },
    /// pi names no model: a tool used them by itself, or an extension did for its own compaction.
    Unnamed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Used {
    pub by: UsedBy,
    pub tokens: Tokens,
    /// US dollars, as pi reports it. None: it didn't.
    pub cost: Option<f64>,
}

/// What one response of the session's own agent used.
#[derive(Debug, Clone, PartialEq)]
pub struct ResponseUsage {
    /// When its run started (Unix ms). None: between runs, such as a compaction the user asked for.
    pub run_started: Option<u64>,
    pub used: Used,
}

impl Used {
    /// What pi's record says was used, if it does. `current` is what the pi runs on: it compacts with that, and its
    /// record of a compaction doesn't name it.
    pub fn of_record(record: &Map<String, Value>, current: impl FnOnce() -> Option<UsedBy>) -> Option<Self> {
        let text = |map: &Map<String, Value>, key: &str| map.get(key).and_then(Value::as_str).map(str::to_string);
        let object = |key: &str| record.get(key).and_then(Value::as_object);
        match record.get("type").and_then(Value::as_str)? {
            "message_end" => {
                let message = object("message")?;
                let by = match message.get("role").and_then(Value::as_str)? {
                    "assistant" => UsedBy::Model {
                        model: ModelRef {
                            provider: text(message, "provider")?,
                            // The one that answered, where the provider says another did.
                            id: text(message, "responseModel").or_else(|| text(message, "model"))?,
                        },
                        thinking: text(message, "thinkingLevel").and_then(|level| ThinkingLevel::parse(&level)),
                    },
                    "toolResult" => UsedBy::Unnamed,
                    _ => return None,
                };
                Self::new(by, message.get("usage"))
            }
            "compaction_end" => {
                let usage = object("result")?.get("usage");
                Self::new(current().unwrap_or(UsedBy::Unnamed), usage)
            }
            "entry_appended" => {
                let entry = object("entry")?;
                let by = match entry.get("type").and_then(Value::as_str)? {
                    "usage" => UsedBy::Model {
                        model: ModelRef {
                            provider: text(entry, "provider")?,
                            id: text(entry, "model")?,
                        },
                        thinking: None,
                    },
                    // pi's own compaction is `compaction_end`.
                    "compaction" => UsedBy::Unnamed,
                    _ => return None,
                };
                Self::new(by, entry.get("usage"))
            }
            _ => None,
        }
    }

    fn new(by: UsedBy, usage: Option<&Value>) -> Option<Self> {
        let usage = usage?.as_object()?;
        let tokens = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
        Some(Self {
            by,
            tokens: Tokens {
                input: tokens("input"),
                output: tokens("output"),
                cache_read: tokens("cacheRead"),
                cache_write: tokens("cacheWrite"),
            },
            cost: usage
                .get("cost")
                .and_then(|cost| cost.get("total"))
                .and_then(Value::as_f64),
        })
    }
}

impl From<SessionModel> for UsedBy {
    fn from(on: SessionModel) -> Self {
        UsedBy::Model {
            model: on.model,
            thinking: Some(on.thinking),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn read(record: Value) -> Option<Used> {
        let current = || {
            Some(UsedBy::Model {
                model: ModelRef::new("faux", "current"),
                thinking: Some(ThinkingLevel::Low),
            })
        };
        Used::of_record(record.as_object().unwrap(), current)
    }

    fn usage() -> Value {
        json!({"input": 10, "output": 2, "cacheRead": 300, "cacheWrite": 4, "totalTokens": 316,
               "cost": {"input": 1, "output": 1, "cacheRead": 1, "cacheWrite": 1, "total": 0.25}})
    }

    fn by(model: &str, thinking: Option<ThinkingLevel>) -> UsedBy {
        UsedBy::Model {
            model: ModelRef::new("faux", model),
            thinking,
        }
    }

    #[test]
    fn each_record_with_usage_says_whose_it_is() {
        let asked = json!({"role": "assistant", "provider": "faux", "model": "asked", "thinkingLevel": "high", "usage": usage()});
        let mut answered = asked.clone();
        answered["responseModel"] = json!("answered");
        answered["thinkingLevel"] = json!("a new one");
        let cases = [
            (
                json!({"type": "message_end", "message": asked}),
                by("asked", Some(ThinkingLevel::High)),
            ),
            (
                json!({"type": "message_end", "message": answered}),
                by("answered", None),
            ),
            (
                json!({"type": "message_end", "message": {"role": "toolResult", "usage": usage()}}),
                UsedBy::Unnamed,
            ),
            (
                json!({"type": "compaction_end", "result": {"summary": "s", "usage": usage()}}),
                by("current", Some(ThinkingLevel::Low)),
            ),
            (
                json!({"type": "entry_appended", "entry": {"type": "usage", "kind": "cache_warm", "provider": "faux", "model": "warm", "usage": usage()}}),
                by("warm", None),
            ),
            (
                json!({"type": "entry_appended", "entry": {"type": "compaction", "usage": usage()}}),
                UsedBy::Unnamed,
            ),
        ];
        for (record, by) in cases {
            let tokens = Tokens {
                input: 10,
                output: 2,
                cache_read: 300,
                cache_write: 4,
            };
            let cost = Some(0.25);
            assert_eq!(read(record.clone()), Some(Used { by, tokens, cost }), "{record}");
        }
    }

    #[test]
    fn records_without_usage_say_nothing() {
        for record in [
            json!({"type": "message_end", "message": {"role": "user", "content": "hi"}}),
            json!({"type": "message_end", "message": {"role": "toolResult", "content": []}}),
            json!({"type": "message_start", "message": {"role": "assistant", "provider": "faux", "model": "m", "usage": usage()}}),
            json!({"type": "message_update", "message": {"role": "assistant", "provider": "faux", "model": "m", "usage": usage()}}),
            json!({"type": "turn_end", "message": {"role": "assistant", "provider": "faux", "model": "m", "usage": usage()}}),
            json!({"type": "compaction_end", "aborted": true}),
            json!({"type": "compaction_end", "result": {"summary": "s"}}),
            json!({"type": "entry_appended", "entry": {"type": "custom", "data": {"usage": usage()}}}),
        ] {
            assert_eq!(read(record.clone()), None, "{record}");
        }
    }

    #[test]
    fn a_cost_pi_leaves_out_is_unknown() {
        let used = read(json!({"type": "message_end", "message": {"role": "toolResult", "usage": {"input": 1}}}));
        assert_eq!(used.unwrap().cost, None);
    }
}
