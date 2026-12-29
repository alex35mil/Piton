//! A user's message as they compose it: text, with typed references ([`Reference`]) at their places. Drafts and prompt boxes
//! hold it. pi takes and keeps only text, so [`MessageText::written`] makes the text the agent gets, and [`MessageText::read`]
//! finds the references in one again: for a queued message opened for editing, and for the conversation, whose only record is
//! pi's file ([`written_in`]). Nothing else knows how a reference is written.

use std::{ops::Range, sync::LazyLock};

use regex_lite::Regex;
use serde::{Deserialize, Serialize};

use crate::code::{self, Detected, Language};

/// Something the user points the agent at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reference {
    /// A file of the session's checkout, by its path from the checkout's top folder.
    File { path: FilePath },
    /// A long text they pasted, which the agent gets whole.
    Paste(Paste),
}

/// A pasted text, exactly as it was, and what it's taken for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "PastedText")]
pub struct Paste {
    text: String,
    /// Follows from the text: a request's own is never read.
    content: Detected,
}

#[derive(Deserialize)]
struct PastedText {
    text: String,
}

impl From<PastedText> for Paste {
    fn from(PastedText { text }: PastedText) -> Self {
        Paste {
            content: code::detect(&text),
            text,
        }
    }
}

/// The last word of a pasted block's info string, which tells it from a block the user typed.
const PASTED: &str = "pasted";
/// The word before it for text that isn't code. Code has its language there, or nothing.
const TEXT: &str = "text";

impl Paste {
    /// A fenced block, its fence longer than any run of backticks in the text, so nothing in it ends the block.
    /// `pi/extensions/template-pastes` finds it too: `pi/tests/fixtures/pasted-blocks.json` has the cases both check.
    fn written(&self) -> String {
        let fence = "`".repeat(longest_run(&self.text).max(2) + 1);
        let info = match self.content {
            Detected::Text => format!("{TEXT} {PASTED}"),
            Detected::Code {
                language: Some(language),
            } => format!("{} {PASTED}", language.name()),
            Detected::Code { language: None } => PASTED.to_string(),
        };
        format!("{fence}{info}\n{}\n{fence}", self.text)
    }

    /// How long it is: its lines, or its characters when it has few of those. The apps' `Paste.label` is the same.
    fn label(&self) -> String {
        match self.text.lines().count() {
            lines if lines > 10 => format!("Pasted {} lines", grouped(lines)),
            _ => format!("Pasted {} characters", grouped(self.text.chars().count())),
        }
    }
}

fn longest_run(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

/// `number` with commas between its thousands.
fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut result = String::new();
    for (at, digit) in digits.char_indices() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            result.push(',');
        }
        result.push(digit);
    }
    result
}

/// A path that fits on one line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FilePath(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} isn't a path a message can have")]
pub struct BadPath(String);

impl TryFrom<String> for FilePath {
    type Error = BadPath;

    fn try_from(path: String) -> Result<Self, BadPath> {
        match path.is_empty() || path.trim() != path || path.chars().any(char::is_control) {
            true => Err(BadPath(path)),
            false => Ok(FilePath(path)),
        }
    }
}

impl From<FilePath> for String {
    fn from(path: FilePath) -> String {
        path.0
    }
}

impl Reference {
    /// As the agent gets it. pi.nvim writes files this way too, and the pi package's `file-references` rule explains it.
    fn written(&self) -> String {
        match self {
            Reference::File { path } => format!("{FILE}{}]", path.0),
            Reference::Paste(paste) => paste.written(),
        }
    }

    /// Whether it's written on lines of its own.
    fn place(&self) -> Place {
        match self {
            Reference::File { .. } => Place::Inline,
            Reference::Paste(_) => Place::Block,
        }
    }

    /// What its chip shows: a file's folder and name, or how long a paste is. The apps' `Reference.label` is the same.
    pub fn label(&self) -> String {
        match self {
            Reference::File { path } => match path.0.rmatch_indices('/').nth(1) {
                Some((at, _)) => path.0[at + 1..].to_string(),
                None => path.0.clone(),
            },
            Reference::Paste(paste) => paste.label(),
        }
    }

    /// What a sent message shows for it: a file's chip, and a paste's text.
    pub fn in_conversation(&self) -> String {
        match self {
            Reference::File { .. } => self.label(),
            Reference::Paste(paste) => paste.text.clone(),
        }
    }

    /// All of what it points at, in words: a file's whole path, a paste's text.
    pub fn target(&self) -> &str {
        match self {
            Reference::File { path } => &path.0,
            Reference::Paste(paste) => &paste.text,
        }
    }
}

/// Where a reference is in the text the agent gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Among the words around it.
    Inline,
    /// On lines of its own.
    Block,
}

const FILE: &str = "[file: ";

/// pi.nvim's reference to lines of a file, which isn't one to a whole file.
static LINES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r", lines?: \d+(-\d+)?$").expect("the lines' pattern"));

/// One piece of a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Text(String),
    Reference(Reference),
}

/// The parts in order: no empty text, and no two texts side by side.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Vec<Part>")]
pub struct MessageText(Vec<Part>);

impl From<Vec<Part>> for MessageText {
    fn from(parts: Vec<Part>) -> Self {
        let mut text = MessageText::default();
        for part in parts {
            text.push(part);
        }
        text
    }
}

impl MessageText {
    /// `text` with no references, whatever it looks like.
    #[cfg(test)]
    pub fn plain(text: impl Into<String>) -> Self {
        vec![Part::Text(text.into())].into()
    }

    /// The message whose [`written`](Self::written) text is `text`: with the line breaks around a paste it had to be given.
    pub fn read(text: &str) -> Self {
        let mut message = MessageText::default();
        let mut end = 0;
        for (range, reference) in find(text) {
            message.push(Part::Text(text[end..range.start].to_string()));
            message.push(Part::Reference(reference));
            end = range.end;
        }
        message.push(Part::Text(text[end..].to_string()));
        message
    }

    fn push(&mut self, part: Part) {
        match (self.0.last_mut(), part) {
            (_, Part::Text(text)) if text.is_empty() => {}
            (Some(Part::Text(last)), Part::Text(text)) => last.push_str(&text),
            (_, part) => self.0.push(part),
        }
    }

    /// The text the agent gets.
    pub fn written(&self) -> String {
        let mut written = String::new();
        let mut before = Place::Inline;
        for part in &self.0 {
            let (text, place) = match part {
                Part::Text(text) => (text.clone(), Place::Inline),
                Part::Reference(reference) => (reference.written(), reference.place()),
            };
            let apart = written.is_empty() || written.ends_with('\n') || text.starts_with(['\n', '\r']);
            match (before, place) {
                (Place::Inline, Place::Inline) => {}
                (Place::Block, _) | (_, Place::Block) if apart => {}
                (Place::Block, _) | (_, Place::Block) => written.push('\n'),
            }
            written.push_str(&text);
            before = place;
        }
        written
    }

    /// The first line with something in it, as a list shows it: each reference by its label.
    pub fn first_line(&self) -> Option<String> {
        let shown = self.shown();
        shown
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(str::to_string)
    }

    /// The text with each reference by its label.
    pub fn shown(&self) -> String {
        self.0
            .iter()
            .map(|part| match part {
                Part::Text(text) => text.clone(),
                Part::Reference(reference) => reference.label(),
            })
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether there's nothing in it but spaces and line breaks.
    pub fn is_blank(&self) -> bool {
        self.0.iter().all(|part| match part {
            Part::Text(text) => text.trim().is_empty(),
            Part::Reference(_) => false,
        })
    }
}

/// A reference in a sent or queued message's text, and how the text has it: the apps show the reference wherever `written` is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WrittenReference {
    pub written: String,
    pub reference: Reference,
}

/// The references in `text`, each once.
pub fn written_in(text: &str) -> Vec<WrittenReference> {
    let mut references: Vec<WrittenReference> = Vec::new();
    for (range, reference) in find(text) {
        let written = &text[range];
        if !references.iter().any(|known| known.written == written) {
            references.push(WrittenReference {
                written: written.to_string(),
                reference,
            });
        }
    }
    references
}

/// Every reference in `text`, in order. What's inside a paste is the paste's own text.
fn find(text: &str) -> Vec<(Range<usize>, Reference)> {
    let mut found = Vec::new();
    let mut from = 0;
    let within = |range: Range<usize>| {
        find_files(&text[range.clone()])
            .into_iter()
            .map(move |(file, reference)| (file.start + range.start..file.end + range.start, reference))
    };
    while let Some((range, paste)) = find_paste(text, from) {
        found.extend(within(from..range.start));
        from = range.end;
        found.push((range, Reference::Paste(paste)));
    }
    found.extend(within(from..text.len()));
    found
}

/// The first pasted block in `text` from `from` on. It starts a line, or follows a space: the `/task` it was sent with is put
/// back before it.
fn find_paste(text: &str, mut from: usize) -> Option<(Range<usize>, Paste)> {
    while let Some(at) = text[from..].find("```") {
        let start = from + at;
        let fence = &text[start..start + text[start..].bytes().take_while(|b| *b == b'`').count()];
        from = start + fence.len();
        if !(start == 0 || text[..start].ends_with(['\n', ' '])) {
            continue;
        }
        let (info, _) = text[from..].split_once('\n')?;
        let Some(content) = pasted(info) else { continue };
        let inside = from + info.len() + 1;
        let closing = format!("\n{fence}");
        let Some(end) = text[inside..]
            .match_indices(&closing)
            .map(|(at, _)| inside + at)
            .find(|at| {
                let rest = &text[at + closing.len()..];
                rest.lines().next().is_none_or(|line| line.trim().is_empty())
            })
        else {
            continue;
        };
        let paste = Paste {
            text: text[inside..end].to_string(),
            content,
        };
        return Some((start..end + closing.len(), paste));
    }
    None
}

/// What a pasted block's info string says it is; `None` for another block's.
fn pasted(info: &str) -> Option<Detected> {
    match info.split(' ').collect::<Vec<_>>()[..] {
        [PASTED] => Some(Detected::Code { language: None }),
        [TEXT, PASTED] => Some(Detected::Text),
        [name, PASTED] => Some(Detected::Code {
            language: Some(Language::from_name(name)?),
        }),
        _ => None,
    }
}

/// Every file reference in `text`, in order.
fn find_files(text: &str) -> Vec<(Range<usize>, Reference)> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find(FILE) {
        let start = from + at;
        let inside = start + FILE.len();
        from = inside;
        let Some(length) = closing(&text[inside..]) else {
            continue;
        };
        let path = &text[inside..inside + length];
        // A folder, as pi.nvim mentions one, is no file either.
        if path.ends_with('/') || LINES.is_match(path) {
            continue;
        }
        if let Ok(path) = FilePath::try_from(path.to_string()) {
            from = inside + length + 1;
            found.push((start..from, Reference::File { path }));
        }
    }
    found
}

/// Where the bracket opened before `text` closes on its line: a path can have pairs of its own (`app/[id]/page.tsx`).
fn closing(text: &str) -> Option<usize> {
    let mut depth = 0;
    for (at, character) in text.char_indices() {
        match character {
            '\n' => return None,
            '[' => depth += 1,
            ']' if depth == 0 => return Some(at),
            ']' => depth -= 1,
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn file(path: &str) -> Part {
        Part::Reference(Reference::File {
            path: path.to_string().try_into().unwrap(),
        })
    }

    fn text(text: &str) -> Part {
        Part::Text(text.into())
    }

    #[test]
    fn what_is_written_reads_back() {
        for (parts, written) in [
            (vec![], ""),
            (vec![text("hi")], "hi"),
            (vec![file("a.rs")], "[file: a.rs]"),
            (
                vec![
                    text("Fix "),
                    file("src/a b.rs"),
                    file("app/[id]/page.tsx"),
                    text(".\nNow"),
                ],
                "Fix [file: src/a b.rs][file: app/[id]/page.tsx].\nNow",
            ),
        ] {
            let message = MessageText::from(parts);
            assert_eq!(message.written(), written);
            assert_eq!(MessageText::read(written), message);
        }
    }

    fn paste(text: &str) -> Part {
        serde_json::from_value(json!({"reference": {"kind": "paste", "text": text}})).unwrap()
    }

    #[test]
    fn a_paste_is_a_block_that_nothing_in_it_ends() {
        let rust = "fn a() {\n    b();\n}";
        for (text, written) in [
            (rust, format!("```rust pasted\n{rust}\n```")),
            ("some words\n", "```text pasted\nsome words\n\n```".to_string()),
            (
                "Use this fence of ticks:\n````\nx\n````\r\n",
                "`````text pasted\nUse this fence of ticks:\n````\nx\n````\r\n\n`````".to_string(),
            ),
            (
                "words, [file: a.rs], and a paste of its own:\n```text pasted\nx\n```",
                "````text pasted\nwords, [file: a.rs], and a paste of its own:\n```text pasted\nx\n```\n````"
                    .to_string(),
            ),
        ] {
            let message = MessageText::from(vec![paste(text)]);
            assert_eq!(message.written(), written);
            assert_eq!(MessageText::read(&written), message, "{text}");
        }
    }

    #[test]
    fn a_paste_is_on_lines_of_its_own() {
        let message = MessageText::from(vec![
            text("Fix "),
            file("a.rs"),
            paste("one two"),
            paste("three four"),
            text("now"),
        ]);
        let written = "Fix [file: a.rs]\n```text pasted\none two\n```\n```text pasted\nthree four\n```\nnow";
        assert_eq!(message.written(), written);
        let read = MessageText::read(written);
        assert_eq!(read.written(), written, "no more line breaks the next time");
        assert_eq!(
            read,
            vec![
                text("Fix "),
                file("a.rs"),
                text("\n"),
                paste("one two"),
                text("\n"),
                paste("three four"),
                text("\nnow")
            ]
            .into()
        );
    }

    #[test]
    fn a_block_the_user_typed_stays_text() {
        for written in [
            "```rust\nfn a() {}\n```",
            "```text pasted\nnever closed",
            "```nothing pasted\nx\n```",
            "a```text pasted\nx\n```",
            "```text pasted",
        ] {
            assert_eq!(MessageText::read(written), MessageText::plain(written), "{written}");
        }
        let skill = MessageText::read("/task ```text pasted\nx\n```");
        assert_eq!(skill, vec![text("/task "), paste("x")].into());
    }

    #[test]
    fn a_paste_says_how_long_it_is() {
        for (text, label) in [
            ("a\n".repeat(11), "Pasted 11 lines"),
            ("a\r\n".repeat(1_200), "Pasted 1,200 lines"),
            ("é".repeat(1_001), "Pasted 1,001 characters"),
        ] {
            let message = MessageText::from(vec![Part::Text("See ".into()), paste(&text)]);
            assert_eq!(message.shown(), format!("See {label}"));
        }
        let message = MessageText::from(vec![paste(&"a\n".repeat(11)), text("\nwhy?")]);
        assert_eq!(message.first_line().as_deref(), Some("Pasted 11 lines"));
    }

    #[test]
    fn the_core_says_what_a_paste_is() {
        let sent = json!([{"reference": {"kind": "paste", "text": "{\"a\": 1}", "content": {"kind": "text"}}}]);
        let kept = json!([{"reference": {"kind": "paste", "text": "{\"a\": 1}", "content": {"kind": "code", "language": "json"}}}]);
        let message: MessageText = serde_json::from_value(sent).unwrap();
        assert_eq!(serde_json::to_value(&message).unwrap(), kept);
    }

    #[derive(Deserialize)]
    struct PastedCase {
        text: String,
        pastes: Vec<String>,
    }

    #[test]
    fn finds_the_blocks_the_pi_package_finds() {
        let cases: Vec<PastedCase> =
            serde_json::from_str(include_str!("../../../pi/tests/fixtures/pasted-blocks.json")).unwrap();
        for PastedCase { text, pastes } in cases {
            let found: Vec<String> = find(&text)
                .into_iter()
                .filter_map(|(range, reference)| match reference {
                    Reference::Paste(_) => Some(text[range].to_string()),
                    Reference::File { .. } => None,
                })
                .collect();
            assert_eq!(found, pastes, "{text}");
        }
    }

    #[test]
    fn what_only_looks_like_a_file_stays_text() {
        for written in [
            "[file: a.rs, line: 3]",
            "[file: a.rs, lines: 3-9]",
            "[file: src/]",
            "[file: ]",
            "[file: a\nb]",
            "[file: a",
            "[file:a.rs]",
            "file: a.rs",
        ] {
            assert_eq!(MessageText::read(written), MessageText::plain(written), "{written}");
        }
        assert_eq!(
            MessageText::read("[file: x [file: é.rs]"),
            vec![text("[file: x "), file("é.rs")].into(),
            "one left open hides none after it"
        );
    }

    #[test]
    fn a_label_is_the_folder_and_name() {
        for (path, label) in [("a.rs", "a.rs"), ("src/a.rs", "src/a.rs"), ("cli/src/a.rs", "src/a.rs")] {
            let message = MessageText::from(vec![text("in "), file(path)]);
            assert_eq!(message.shown(), format!("in {label}"));
        }
    }

    #[test]
    fn its_json_is_parts() {
        let message = MessageText::from(vec![text("Fix "), file("a.rs")]);
        let wire = json!([{"text": "Fix "}, {"reference": {"kind": "file", "path": "a.rs"}}]);
        assert_eq!(serde_json::to_value(&message).unwrap(), wire);
        assert_eq!(serde_json::from_value::<MessageText>(wire).unwrap(), message);
        let loose = json!([{"text": "a"}, {"text": ""}, {"text": "b"}]);
        assert_eq!(
            serde_json::from_value::<MessageText>(loose).unwrap(),
            MessageText::plain("ab")
        );
        let broken = json!([{"reference": {"kind": "file", "path": "a\nb"}}]);
        assert!(serde_json::from_value::<MessageText>(broken).is_err());
    }

    #[test]
    fn blank_is_only_spaces() {
        assert!(MessageText::plain(" \n").is_blank() && !MessageText::plain(" ").is_empty());
        assert!(!MessageText::from(vec![file("a.rs")]).is_blank());
    }

    #[test]
    fn a_text_lists_each_reference_once() {
        let found = written_in("[file: a.rs] and [file: b.rs], then [file: a.rs]");
        let written: Vec<&str> = found.iter().map(|r| r.written.as_str()).collect();
        assert_eq!(written, ["[file: a.rs]", "[file: b.rs]"]);
        assert!(written_in("nothing").is_empty());
    }
}
