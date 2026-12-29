//! Searching what was said in conversations: the messages a search covers ([`Said`]: the user's and the agent's, as they
//! read on screen), what's looked for inside one conversation ([`Sought`]: Find's text, or a search's words), and the words
//! a search of every session looks for ([`Words`]) in the index of all of them ([`index`]).
//!
//! Tool calls, their output, thinking, and summaries are never searched: they'd bury the messages. A message is named by
//! its role and time ([`MessageRef`]), never by a view's item id, which is new each time pi starts.

pub mod index;
mod text;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Whose message it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Agent,
}

/// A message of a conversation, wherever it's read from: the running pi's view, the file, the index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MessageRef {
    pub role: Role,
    /// Its time as pi recorded it, Unix milliseconds.
    pub at: i64,
}

/// One message as it's searched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub message: MessageRef,
    /// Its text as it reads on screen, its references as asked for.
    pub text: String,
}

/// What stands for a reference in a searched message of the user's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum References {
    /// What the conversation shows for it, for matches the apps mark.
    Shown,
    /// All it points at, for finding the message.
    Targets,
    /// What its chip in a prompt box shows, for a title.
    Labels,
}

impl Said {
    /// The message with pi's `content` as the user typed it or the agent wrote it; `None` when it shows no text.
    pub fn new(message: MessageRef, content: &[&str], references: References) -> Option<Said> {
        let text = text::shown(message.role, &markdown(message.role, content), references);
        (!text.is_empty()).then_some(Said { message, text })
    }
}

/// A `role`'s message of these text blocks as one text, joined as the apps join them.
pub fn markdown(role: Role, content: &[&str]) -> String {
    match role {
        Role::User => content.join("\n"),
        Role::Agent => content.join("\n\n"),
    }
}

/// A message content's text blocks: a string, or pi's blocks.
pub fn texts(content: &Value) -> Vec<&str> {
    match content {
        Value::String(text) => vec![text],
        Value::Array(blocks) => blocks_texts(blocks),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_) => Vec::new(),
    }
}

/// The text of pi's content `blocks`, block by block.
pub fn blocks_texts(blocks: &[Value]) -> Vec<&str> {
    blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect()
}

/// What's looked for in one conversation.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sought {
    /// Find's text, as typed.
    Text(String),
    /// A search's words: the messages with every one.
    Words(Vec<String>),
}

impl Sought {
    /// How many times each of `texts` has it, in their order: 0 for one that doesn't.
    pub fn count<'a>(&self, texts: impl Iterator<Item = &'a str>) -> Result<Vec<usize>, String> {
        match self {
            Sought::Text(text) => {
                let phrase = Phrase::new(text);
                Ok(texts
                    .map(|text| phrase.as_ref().map_or(0, |phrase| phrase.count(text)))
                    .collect())
            }
            Sought::Words(words) => match Words::new(&words.join(" ")) {
                Some(words) => index::count(&words, texts).map_err(|e| e.to_string()),
                None => Ok(texts.map(|_| 0).collect()),
            },
        }
    }
}

/// What Find looks for in one conversation: the text as typed, in any case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phrase(Vec<char>);

impl Phrase {
    /// `None` for a text with nothing in it.
    pub fn new(text: &str) -> Option<Phrase> {
        (!text.trim().is_empty()).then(|| Phrase(folded(text).collect()))
    }

    /// How many times `text` has it, none overlapping another.
    pub fn count(&self, text: &str) -> usize {
        let text: Vec<char> = folded(text).collect();
        let (mut at, mut count) = (0, 0);
        while at + self.0.len() <= text.len() {
            match text[at..].starts_with(&self.0) {
                true => {
                    count += 1;
                    at += self.0.len();
                }
                false => at += 1,
            }
        }
        count
    }
}

/// `text` without its case, for comparing.
fn folded(text: &str) -> impl Iterator<Item = char> {
    text.chars().flat_map(char::to_lowercase)
}

/// The words a search of every session looks for: a message has them all, in any order, each the start of a word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Words(Vec<String>);

impl Words {
    /// `query`'s words, cut where the index cuts them: at anything that isn't a letter or a digit. `None` without any.
    pub fn new(query: &str) -> Option<Words> {
        let mut words: Vec<String> = Vec::new();
        for word in query.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
            let word = word.to_lowercase();
            if !words.contains(&word) {
                words.push(word);
            }
        }
        (!words.is_empty()).then_some(Words(words))
    }

    pub fn list(&self) -> &[String] {
        &self.0
    }

    /// The words as an FTS5 query: each quoted, so nothing in it is the query language's own.
    fn expression(&self) -> String {
        self.0
            .iter()
            .map(|word| format!("\"{word}\"*"))
            .collect::<Vec<_>>()
            .join(" AND ")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_phrase_is_counted_in_any_case_and_never_overlaps() {
        let phrase = Phrase::new("Aa").unwrap();
        assert_eq!(phrase.count("aaaa AAx"), 3);
        assert_eq!(phrase.count("b"), 0);
        assert_eq!(Phrase::new("foo.bar(").unwrap().count("call foo.bar(1)"), 1);
        assert_eq!(Phrase::new("ÉTÉ").unwrap().count("un été"), 1);
        assert_eq!(Phrase::new("  "), None);
    }

    #[test]
    fn words_are_cut_as_the_index_cuts_them() {
        let words = Words::new("Firewall config.toml  firewall").unwrap();
        assert_eq!(words.list(), ["firewall", "config", "toml"]);
        assert_eq!(words.expression(), r#""firewall"* AND "config"* AND "toml"*"#);
        assert_eq!(Words::new(" \"*\" "), None);
    }

    #[test]
    fn a_searchs_words_are_counted_as_the_index_finds_them() {
        let texts = [
            "Signing past the firewall, re-sign: unsigned",
            "only the firewall",
            "un Été, sign",
        ];
        let count = |words: &[&str]| {
            Sought::Words(words.iter().map(|w| w.to_string()).collect())
                .count(texts.into_iter())
                .unwrap()
        };
        assert_eq!(count(&["sign", "fire"]), [3, 0, 0], "every word, each a word's start");
        assert_eq!(count(&["sign", "signing"]), [2, 0, 0], "a word both start is one match");
        assert_eq!(count(&["ete"]), [0, 0, 1]);
        assert_eq!(count(&[]), [0, 0, 0]);
        let text = Sought::Text("FIREWALL".into());
        assert_eq!(text.count(texts.into_iter()).unwrap(), [1, 1, 0]);
    }

    #[test]
    fn only_a_messages_text_is_searched() {
        let content = json!([
            {"type": "thinking", "thinking": "hidden"},
            {"type": "text", "text": "**one**"},
            {"type": "toolCall", "name": "bash"},
            {"type": "text", "text": "two"},
        ]);
        let message = MessageRef {
            role: Role::Agent,
            at: 5,
        };
        assert_eq!(
            Said::new(message, &texts(&content), References::Shown),
            Some(Said {
                message,
                text: "one\ntwo".into()
            })
        );
        assert_eq!(texts(&json!("hi")), ["hi"]);
        let call = json!([{"type": "toolCall"}]);
        assert_eq!(Said::new(message, &texts(&call), References::Shown), None);
    }
}
