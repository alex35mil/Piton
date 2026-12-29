//! A user's message as they compose it: text, with typed references ([`Reference`]) at their places. Drafts and prompt boxes
//! hold it. pi takes and keeps only text, so [`MessageText::written`] makes the text the agent gets, and [`MessageText::read`]
//! finds the references in one again: for a queued message opened for editing, and for the conversation, whose only record is
//! pi's file ([`written_in`]). Nothing else knows how a reference is written.

use std::{ops::Range, sync::LazyLock};

use regex_lite::Regex;
use serde::{Deserialize, Serialize};

/// Something the user points the agent at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reference {
    /// A file of the session's checkout, by its path from the checkout's top folder.
    File { path: FilePath },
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
        }
    }

    /// What its chip shows: a file's folder and name. The apps' `Reference.label` is the same.
    pub fn label(&self) -> &str {
        match self {
            Reference::File { path } => match path.0.rmatch_indices('/').nth(1) {
                Some((at, _)) => &path.0[at + 1..],
                None => &path.0,
            },
        }
    }

    /// All of what it points at, in words: a file's whole path.
    pub fn target(&self) -> &str {
        match self {
            Reference::File { path } => &path.0,
        }
    }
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

    /// The message whose [`written`](Self::written) text is `text`.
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
        self.with(|reference| reference.written())
    }

    /// The text as a line of a list shows it: each reference by its label.
    pub fn shown(&self) -> String {
        self.with(|reference| reference.label().to_string())
    }

    fn with(&self, reference: impl Fn(&Reference) -> String) -> String {
        self.0
            .iter()
            .map(|part| match part {
                Part::Text(text) => text.clone(),
                Part::Reference(r) => reference(r),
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

/// Every reference in `text`, in order.
fn find(text: &str) -> Vec<(Range<usize>, Reference)> {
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
