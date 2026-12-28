//! The user's comments on a preview: each on a part of one revision's variant, at the size it was looked at in. A comment
//! has a number in its preview, which its pin, the message the agent gets, and the agent's answer all use.
//!
//! ```text
//!   draft ──sent──▶ sent ──the agent says what it did──▶ answered (again with a later revision)
//!     ▲               │
//!     └── its message left the queue without reaching the agent
//! ```
//!
//! Only a draft is edited or deleted. A comment's picture is a file beside its revision's pages ([`super::Files`]).

use serde::{Deserialize, Serialize};

use super::{PreviewId, Revision, RevisionNumber, RevisionRef};
use crate::{state::StateError, target::Target};

/// The longest comment, in characters.
pub const TEXT_LIMIT: usize = 4_000;
/// The longest answer of the agent's, in characters.
pub const ANSWER_LIMIT: usize = 1_000;
/// The most drafts a preview has: they're sent together, each with its picture.
pub const DRAFT_LIMIT: usize = 20;
/// The largest picture, in bytes. In base64 it stays inside one message from an app (16 MiB).
pub const PICTURE_LIMIT: usize = 5 * 1024 * 1024;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// A comment's number in its preview, from 1.
pub type CommentNumber = u32;

/// A comment by its preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommentRef {
    pub preview: PreviewId,
    pub number: CommentNumber,
}

/// A comment as the apps list it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Comment {
    pub number: CommentNumber,
    pub revision: RevisionNumber,
    /// The variant's place in the revision.
    pub variant: usize,
    pub size: ViewSize,
    pub target: Target,
    pub text: String,
    /// When it was made, Unix ms.
    pub at: u64,
    pub state: CommentState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CommentState {
    /// Only the user has it.
    Draft,
    /// The agent has it, or it waits in the session's queue. `at`: Unix ms.
    Sent { at: u64 },
    /// The agent said what it did about it, showing `revision`.
    Answered {
        at: u64,
        revision: RevisionNumber,
        text: String,
    },
}

/// The size a preview was looked at in: its name in the apps, and what the page was laid out at, in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ViewSize {
    pub name: SizeName,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SizeName {
    /// The room the panel had.
    Panel,
    Wide,
    Tablet,
    Mobile,
}

impl SizeName {
    fn title(self) -> &'static str {
        match self {
            SizeName::Panel => "panel",
            SizeName::Wide => "wide screen",
            SizeName::Tablet => "tablet",
            SizeName::Mobile => "phone",
        }
    }
}

/// The app's own id for a comment it makes, so one sent twice is one comment. It names the picture's file: 1 to 64
/// letters, digits, and `-`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentKey(String);

impl CommentKey {
    pub fn parse(value: &str) -> Option<Self> {
        let valid =
            !value.is_empty() && value.len() <= 64 && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        valid.then(|| CommentKey(value.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for CommentKey {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        CommentKey::parse(&value).ok_or_else(|| serde::de::Error::custom(format!("invalid comment key {value:?}")))
    }
}

/// A comment as an app makes it.
#[derive(Debug, Clone, PartialEq)]
pub struct NewComment {
    pub on: RevisionRef,
    pub variant: usize,
    pub key: CommentKey,
    pub size: ViewSize,
    pub target: Target,
    pub text: String,
    /// The part it's about, a PNG.
    pub picture: Vec<u8>,
}

/// What the agent says it did about one comment, as it shows the next revision.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Addressed {
    pub comment: CommentNumber,
    pub did: String,
}

/// Why something about a comment didn't happen.
#[derive(Debug, thiserror::Error)]
pub enum CommentError {
    #[error("a comment needs some text")]
    Empty,
    #[error("the text is too long: at most {limit} characters")]
    TooLong { limit: usize },
    #[error("a comment's picture is a PNG of at most {PICTURE_LIMIT} bytes")]
    Picture,
    #[error("a mockup takes at most {DRAFT_LIMIT} comments at once: send these first")]
    TooMany,
    #[error("this mockup isn't kept any more")]
    Gone,
    #[error("comment {number} was already sent or deleted")]
    NotDraft { number: CommentNumber },
    #[error("there's no comment to send")]
    NothingToSend,
    #[error("the comments weren't sent: {why}")]
    NotSent { why: String },
    #[error("this mockup has no sent comment {number}{}", known(.sent))]
    NoSuchSent {
        number: CommentNumber,
        sent: Vec<CommentNumber>,
    },
    #[error("comment {number} is answered twice")]
    AnsweredTwice { number: CommentNumber },
    #[error("can't keep or read the comments' pictures: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    State(#[from] StateError),
}

fn known(sent: &[CommentNumber]) -> String {
    match sent {
        [] => ": none was sent".into(),
        numbers => {
            let numbers: Vec<String> = numbers.iter().map(ToString::to_string).collect();
            format!("; the sent ones are {}", numbers.join(", "))
        }
    }
}

/// A comment's text, trimmed, when it's one.
pub fn checked_text(text: &str) -> Result<String, CommentError> {
    checked(text, TEXT_LIMIT)
}

fn checked(text: &str, limit: usize) -> Result<String, CommentError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(CommentError::Empty);
    }
    match text.chars().count() > limit {
        true => Err(CommentError::TooLong { limit }),
        false => Ok(text.into()),
    }
}

impl NewComment {
    pub fn checked(mut self) -> Result<Self, CommentError> {
        self.text = checked_text(&self.text)?;
        self.target = self.target.checked();
        if self.picture.len() > PICTURE_LIMIT || !self.picture.starts_with(PNG) {
            return Err(CommentError::Picture);
        }
        Ok(self)
    }
}

/// The agent's answers, when each is to another of the `sent` comments.
pub fn checked_answers(answers: &[Addressed], sent: &[CommentNumber]) -> Result<Vec<Addressed>, CommentError> {
    let mut checked_answers: Vec<Addressed> = Vec::new();
    for answer in answers {
        let number = answer.comment;
        if !sent.contains(&number) {
            return Err(CommentError::NoSuchSent {
                number,
                sent: sent.to_vec(),
            });
        }
        if checked_answers.iter().any(|earlier| earlier.comment == number) {
            return Err(CommentError::AnsweredTwice { number });
        }
        checked_answers.push(Addressed {
            comment: number,
            did: checked(&answer.did, ANSWER_LIMIT)?,
        });
    }
    Ok(checked_answers)
}

/// What the agent is told of `comments` on the preview of `title`, whose pictures come with it in the same order.
pub fn message(title: &str, revisions: &[Revision], comments: &[Comment]) -> String {
    let mut parts = vec![format!(
        "Comments on the mockup \"{title}\". The pictures show the part each is about, in the same order."
    )];
    for comment in comments {
        let variant = revisions
            .iter()
            .find(|revision| revision.number == comment.revision)
            .and_then(|revision| revision.variants.get(comment.variant))
            .map(|variant| format!(", variant \"{}\"", variant.name))
            .unwrap_or_default();
        let ViewSize { name, width, height } = comment.size;
        parts.push(format!(
            "**Comment {}** on revision {}{variant}, at {} size ({width:.0} × {height:.0}), about {}:\n\n{}",
            comment.number,
            comment.revision,
            name.title(),
            comment.target.described(),
            comment.text
        ));
    }
    parts.push(
        "When you show the next revision, say in `addressed` what you did about each comment, by its number.".into(),
    );
    parts.join("\n\n")
}

/// How a send's message id starts. The session tells the daemon these ids when it drops a queued message.
const SEND_PREFIX: &str = "comments:";

/// The id of a send of `preview`'s drafts as they were after its `changes`th change: the same again when the send is
/// repeated, so the session takes it once.
pub fn send_id(preview: PreviewId, changes: u64) -> String {
    format!("{SEND_PREFIX}{preview}:{changes}")
}

/// Whether a session's message is a send of comments.
pub fn is_send(message_id: &str) -> bool {
    message_id.starts_with(SEND_PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::previews::{Content, Variant};

    fn comment(number: CommentNumber, text: &str) -> Comment {
        Comment {
            number,
            revision: 2,
            variant: 1,
            size: ViewSize {
                name: SizeName::Mobile,
                width: 390.0,
                height: 844.0,
            },
            target: Target::Position {
                on: crate::target::Surface::Page,
                x: 10.0,
                y: 20.0,
            },
            text: text.into(),
            at: 1,
            state: CommentState::Draft,
        }
    }

    #[test]
    fn the_message_says_what_each_comment_is_about() {
        let revisions = [Revision {
            number: 2,
            at: 1,
            variants: ["Cards", "List"]
                .map(|name| Variant {
                    name: name.into(),
                    content: Content::Page,
                })
                .to_vec(),
        }];
        let text = message(
            "Settings",
            &revisions,
            &[comment(3, "Bigger."), comment(5, "Why?\n\nHm.")],
        );
        let first = text.find("**Comment 3** on revision 2, variant \"List\", at phone size (390 × 844), about the point 10, 20 of the page:\n\nBigger.").unwrap();
        let second = text.find("**Comment 5**").unwrap();
        assert!(first < second && text.contains("Why?\n\nHm.") && text.contains("\"Settings\""));
    }

    #[test]
    fn a_comment_has_text_and_a_picture() {
        let new = |text: &str, picture: &[u8]| {
            NewComment {
                on: RevisionRef {
                    preview: 1,
                    revision: 1,
                },
                variant: 0,
                key: CommentKey::parse("k").unwrap(),
                size: comment(1, "").size,
                target: Target::Position {
                    on: crate::target::Surface::Page,
                    x: 0.0,
                    y: 0.0,
                },
                text: text.into(),
                picture: picture.into(),
            }
            .checked()
        };
        assert_eq!(new(" Bigger.\n", PNG).unwrap().text, "Bigger.");
        assert!(matches!(new(" \n", PNG), Err(CommentError::Empty)));
        assert!(matches!(
            new(&"x".repeat(TEXT_LIMIT + 1), PNG),
            Err(CommentError::TooLong { .. })
        ));
        assert!(matches!(new("x", b"<svg>"), Err(CommentError::Picture)));
    }

    #[test]
    fn a_key_is_never_a_path() {
        assert!(CommentKey::parse("0AF3-b").is_some());
        for bad in ["", "..", "a/b", "a b", &"x".repeat(65)] {
            assert!(CommentKey::parse(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn answers_are_to_sent_comments_each_once() {
        let answers = |numbers: &[CommentNumber], did: &str| {
            let answers: Vec<Addressed> = numbers
                .iter()
                .map(|comment| Addressed {
                    comment: *comment,
                    did: did.into(),
                })
                .collect();
            checked_answers(&answers, &[1, 3])
        };
        assert_eq!(answers(&[3, 1], " Done. ").unwrap()[0].did, "Done.");
        assert_eq!(
            answers(&[2], "Done.").unwrap_err().to_string(),
            "this mockup has no sent comment 2; the sent ones are 1, 3"
        );
        assert!(matches!(
            answers(&[1, 1], "Done."),
            Err(CommentError::AnsweredTwice { number: 1 })
        ));
        assert!(matches!(answers(&[1], " "), Err(CommentError::Empty)));
    }

    #[test]
    fn a_send_is_known_by_its_id() {
        assert!(is_send(&send_id(3, 7)));
        assert_ne!(send_id(3, 7), send_id(3, 8));
        assert!(!is_send("9E2C-1"));
    }
}
