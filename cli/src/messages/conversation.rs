//! Another agent's conversation as an agent reads it: a page of what the user and that agent said ([`Reading`]), or the
//! messages that have some words ([`Searching`]). Both take a conversation's files one at a time, the newest first, and
//! say when they need no more. Tool calls, their output, thinking, and messages between agents aren't part of it
//! (`session::Message`). A message is named by its time, which stays the same wherever it's read from. The daemon finds
//! the files (`daemon/agent_conversations.rs`).

use std::{ops::ControlFlow, sync::LazyLock};

use regex_lite::Regex;
use serde::Serialize;

use super::AddressRefusal;
use crate::{
    search::{Role, Said, Words, index, markdown},
    session::Message,
};

/// The most messages a page has, and how many when the agent doesn't say.
pub const MAX_PAGE: usize = 50;
pub const DEFAULT_PAGE: usize = 20;
/// The most text a page has, in bytes: below what pi lets a tool's result have (50 KB), with room for each message's
/// time.
const MAX_PAGE_TEXT: usize = 32 * 1024;
/// The most matches one search gives.
const MAX_MATCHES: usize = 20;

/// One message of the conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Spoken {
    pub role: Role,
    /// Unix milliseconds.
    pub at: i64,
    /// Its text as written, Markdown included.
    pub text: String,
    /// How many bytes of its end are left out: it's longer than a page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omitted: Option<usize>,
}

impl Spoken {
    /// `message` as it was typed or written; `None` when it has no text.
    fn new(message: &Message) -> Option<Spoken> {
        let content: Vec<&str> = message.content.iter().map(String::as_str).collect();
        let role = message.message.role;
        let written = markdown(role, &content);
        let text = match role {
            Role::User => typed(written.trim()),
            Role::Agent => written.trim().to_string(),
        };
        (!text.is_empty()).then_some(Spoken {
            role,
            at: message.message.at,
            text,
            omitted: None,
        })
    }

    /// The message with at most a page's text.
    fn cut(mut self) -> Spoken {
        if self.text.len() > MAX_PAGE_TEXT {
            let end = self.text.floor_char_boundary(MAX_PAGE_TEXT);
            self.omitted = Some(self.text.len() - end);
            self.text.truncate(end);
        }
        self
    }
}

/// What pi itself puts in place of `/skill:<name> <arguments>`: the skill's whole text, then the arguments. It's in
/// conversations from before the `skill-commands` extension, which sends a line naming the skill instead, and from pi run
/// without it.
static SKILL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^<skill name="([^"]+)" location="[^"]+">\n(?s:.*?)\n</skill>(?:\n\n((?s:.+)))?$"#)
        .expect("the skill block's pattern")
});

/// A user's message as they typed it: a skill by its command, not its text.
fn typed(text: &str) -> String {
    match SKILL.captures(text) {
        Some(skill) => match skill.get(2) {
            Some(arguments) => format!("/skill:{} {}", &skill[1], arguments.as_str()),
            None => format!("/skill:{}", &skill[1]),
        },
        None => text.to_string(),
    }
}

/// A page of a conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Page {
    /// Oldest first.
    pub messages: Vec<Spoken>,
    /// There are older ones.
    pub more: bool,
}

/// A page being read.
#[derive(Debug)]
pub struct Reading {
    before: Option<i64>,
    limit: usize,
    size: usize,
    /// Newest first.
    messages: Vec<Spoken>,
    more: bool,
}

impl Reading {
    /// The newest messages before `before` (Unix ms), `limit` of them at most.
    pub fn new(before: Option<i64>, limit: Option<usize>) -> Reading {
        Reading {
            before,
            limit: limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE),
            size: 0,
            messages: Vec::new(),
            more: false,
        }
    }

    /// Takes one file's `messages`, oldest first; `Break` once the page is full.
    pub fn take(&mut self, messages: &[Message]) -> ControlFlow<()> {
        for message in before(messages, self.before) {
            let Some(message) = Spoken::new(message).map(Spoken::cut) else {
                continue;
            };
            let full =
                self.messages.len() >= self.limit || (self.size > 0 && self.size + message.text.len() > MAX_PAGE_TEXT);
            // The next page is what's before this one's oldest: messages of one time go together.
            let together = self.messages.last().is_some_and(|last| last.at == message.at);
            if full && !together {
                self.more = true;
                return ControlFlow::Break(());
            }
            self.size += message.text.len();
            self.messages.push(message);
        }
        ControlFlow::Continue(())
    }

    pub fn page(mut self) -> Page {
        self.messages.reverse();
        Page {
            messages: self.messages,
            more: self.more,
        }
    }
}

/// A message that has the words looked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Match {
    pub role: Role,
    /// Unix milliseconds.
    pub at: i64,
    /// Its text around the words, on one line, as it reads on screen.
    pub excerpt: String,
}

/// The messages a search found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Matches {
    /// Newest first.
    pub matches: Vec<Match>,
    /// There are older ones.
    pub more: bool,
}

/// A search being made.
#[derive(Debug)]
pub struct Searching {
    words: Words,
    before: Option<i64>,
    found: Matches,
}

impl Searching {
    /// The messages before `before` (Unix ms) with every word of `query`, each a word's start.
    pub fn new(query: &str, before: Option<i64>) -> Result<Searching, ConversationRefusal> {
        Ok(Searching {
            words: Words::new(query).ok_or(ConversationRefusal::NoWords)?,
            before,
            found: Matches {
                matches: Vec::new(),
                more: false,
            },
        })
    }

    /// Takes one file's `messages`, oldest first; `Break` once there are enough matches.
    pub fn take(&mut self, messages: &[Message]) -> Result<ControlFlow<()>, ConversationRefusal> {
        let said: Vec<Said> = before(messages, self.before)
            .filter_map(|message| Said::new(message.message, &[&Spoken::new(message)?.text]))
            .collect();
        let excerpts = index::excerpts(&self.words, said.iter().map(|said| said.text.as_str())).map_err(|e| {
            ConversationRefusal::Failed {
                message: format!("the search failed: {e}"),
            }
        })?;
        for (said, excerpt) in said.iter().zip(excerpts) {
            let Some(excerpt) = excerpt else { continue };
            let matches = &mut self.found.matches;
            // As a page's: the next search is before this one's oldest.
            let together = matches.last().is_some_and(|last| last.at == said.message.at);
            if matches.len() >= MAX_MATCHES && !together {
                self.found.more = true;
                return Ok(ControlFlow::Break(()));
            }
            matches.push(Match {
                role: said.message.role,
                at: said.message.at,
                excerpt,
            });
        }
        Ok(ControlFlow::Continue(()))
    }

    pub fn matches(self) -> Matches {
        self.found
    }
}

/// The ones of `messages` before `before`, newest first.
fn before(messages: &[Message], before: Option<i64>) -> impl Iterator<Item = &Message> {
    messages
        .iter()
        .rev()
        .filter(move |message| before.is_none_or(|before| message.message.at < before))
}

/// Why a conversation isn't read, for the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConversationRefusal {
    #[error("{agent} isn't an agent of this project")]
    OtherProject { agent: String },
    #[error("that's this agent itself")]
    ToSelf,
    #[error("no agent {agent}")]
    NoSuchAgent { agent: String },
    #[error("the query has no words")]
    NoWords,
    #[error("its conversation's file can't be read any more")]
    Unreadable,
    #[error("{message}")]
    Failed { message: String },
}

impl From<AddressRefusal> for ConversationRefusal {
    fn from(refusal: AddressRefusal) -> ConversationRefusal {
        match refusal {
            AddressRefusal::OtherProject { agent } => ConversationRefusal::OtherProject { agent },
            AddressRefusal::ToSelf => ConversationRefusal::ToSelf,
            AddressRefusal::NoSuchAgent { agent } => ConversationRefusal::NoSuchAgent { agent },
            AddressRefusal::Failed { message } => ConversationRefusal::Failed { message },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::MessageRef;

    fn message(role: Role, at: i64, text: &str) -> Message {
        Message {
            item: 0,
            message: MessageRef { role, at },
            content: vec![text.to_string()],
        }
    }

    fn user(at: i64, text: &str) -> Message {
        message(Role::User, at, text)
    }

    fn times(page: &Page) -> Vec<i64> {
        page.messages.iter().map(|m| m.at).collect()
    }

    fn page(files: &[&[Message]], before: Option<i64>, limit: usize) -> Page {
        let mut reading = Reading::new(before, Some(limit));
        for file in files {
            if reading.take(file).is_break() {
                break;
            }
        }
        reading.page()
    }

    #[test]
    fn pages_go_back_through_the_files_and_say_when_more_remains() {
        let older = [user(1, "a"), user(2, "b")];
        let newer = [user(3, "c"), user(4, "  "), user(5, "d")];
        let files: [&[Message]; 2] = [&newer, &older];
        let newest = page(&files, None, 3);
        assert_eq!((times(&newest), newest.more), (vec![2, 3, 5], true));
        let rest = page(&files, Some(2), 3);
        assert_eq!((times(&rest), rest.more), (vec![1], false));
        let exact = page(&files, None, 4);
        assert_eq!((times(&exact), exact.more), (vec![1, 2, 3, 5], false));
        assert_eq!(page(&files, Some(1), 3).messages, []);
    }

    #[test]
    fn messages_of_one_time_arent_split_between_pages() {
        let messages = [user(1, "a"), user(2, "b"), user(2, "c"), user(3, "d")];
        let newest = page(&[&messages], None, 2);
        assert_eq!((times(&newest), newest.more), (vec![2, 2, 3], true));
        assert_eq!(times(&page(&[&messages], Some(2), 2)), [1]);
    }

    #[test]
    fn a_page_holds_so_much_text_and_a_longer_message_is_cut() {
        let half = "x".repeat(MAX_PAGE_TEXT / 2 + 1);
        let halves = page(&[&[user(1, &half), user(2, &half)]], None, 10);
        assert_eq!((times(&halves), halves.more), (vec![2], true));
        let long = "é".repeat(MAX_PAGE_TEXT);
        let cut = page(&[&[user(1, &long)]], None, 10);
        assert_eq!(cut.messages[0].text.len(), MAX_PAGE_TEXT);
        assert_eq!(cut.messages[0].omitted, Some(MAX_PAGE_TEXT));
        assert!(!cut.more);
    }

    #[test]
    fn a_skill_reads_as_its_command_and_markdown_stays() {
        let block =
            "<skill name=\"task\" location=\"/s/SKILL.md\">\nReferences are relative to /s.\n\n# Task\n</skill>";
        assert_eq!(typed(block), "/skill:task");
        assert_eq!(
            typed(&format!("{block}\n\n#12 Fix\nlogin")),
            "/skill:task #12 Fix\nlogin"
        );
        assert_eq!(typed("about <skill name"), "about <skill name");
        let said = page(&[&[message(Role::Agent, 1, "**one** `two`")]], None, 1);
        assert_eq!(said.messages[0].text, "**one** `two`");
    }

    #[test]
    fn a_search_finds_every_word_newest_first() {
        let older = [user(1, "the firewall blocks signing")];
        let newer = [
            user(2, "only the firewall"),
            message(Role::Agent, 3, "**Sign** past the\nfirewall"),
        ];
        let mut searching = Searching::new("sign FIRE", None).unwrap();
        for file in [&newer[..], &older[..]] {
            assert!(searching.take(file).unwrap().is_continue());
        }
        let found = searching.matches();
        assert!(!found.more);
        assert_eq!(
            found.matches,
            [
                Match {
                    role: Role::Agent,
                    at: 3,
                    excerpt: "Sign past the firewall".into()
                },
                Match {
                    role: Role::User,
                    at: 1,
                    excerpt: "the firewall blocks signing".into()
                },
            ]
        );
        let mut earlier = Searching::new("firewall", Some(2)).unwrap();
        assert!(earlier.take(&older).unwrap().is_continue());
        assert_eq!(earlier.matches().matches.len(), 1);
        assert_eq!(Searching::new(" * ", None).unwrap_err(), ConversationRefusal::NoWords);
    }

    #[test]
    fn a_search_stops_at_its_limit() {
        let many: Vec<Message> = (0..MAX_MATCHES as i64 + 1).map(|at| user(at, "word")).collect();
        let mut searching = Searching::new("word", None).unwrap();
        assert!(searching.take(&many).unwrap().is_break());
        let found = searching.matches();
        assert_eq!((found.matches.len(), found.more), (MAX_MATCHES, true));
        let mut all = Searching::new("word", None).unwrap();
        assert!(all.take(&many[1..]).unwrap().is_continue());
        assert!(!all.matches().more);
    }
}
