//! Notifications on the user's devices: what happened in a session, whether it's worth telling the user, and its text.
//!
//! - [`presence`]: which sessions the user is looking at, so theirs aren't sent.
//! - [`held`]: what happened while they seemed to be, until it's clear whether they saw it.
//! - [`relay`]: where they go: one address, which hands them to Apple.
//!
//! The daemon's side (the sessions' hooks, the devices, retries) is `daemon/notifications.rs`. See "Notifications" in
//! docs/design.md.

pub mod held;
pub mod presence;
pub mod relay;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::session::{SessionKey, file_review::ReviewTitle, runs::Outcome, user_request::UserRequest};

/// The longest body, in characters: a few lines on the lock screen, the rest when the notification is expanded.
const BODY_MAX: usize = 1_000;

/// Whether the user's devices are told by push, and through which relay (`[notifications.push]` in the host file). While
/// they aren't, the open Mac apps show notifications themselves ([`LocalNotification`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushDelivery {
    /// The user hasn't turned push on.
    Off,
    /// Turned on, with no relay to send to yet.
    NoRelay,
    Relay(String),
}

impl PushDelivery {
    /// Whether the user turned push on, for the apps to show and to register for it.
    pub fn turned_on(&self) -> bool {
        match self {
            PushDelivery::Off => false,
            PushDelivery::NoRelay | PushDelivery::Relay(_) => true,
        }
    }
}

/// What happened in a session that the user may hear about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trigger {
    /// A dialog shows, waiting for the user.
    Asked(Dialog),
    /// A run settled with nothing queued to start the next.
    Settled(RunEnd),
    /// The session couldn't start, and it's the user's to handle (`session::failed_start`).
    StartFailed { why: String },
    /// pi exited by itself.
    Exited,
    /// The deletion of the worker it runs in failed.
    DeleteFailed { message: String },
    /// A process one of its commands started wouldn't end: the warning the session shows.
    ProcessLeft { text: String },
}

/// A dialog, as far as a notification cares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialog {
    pub id: String,
    pub kind: DialogKind,
    /// What it asks, in a line or a few.
    pub text: String,
}

/// How a dialog can be answered from its notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogKind {
    /// Yes or no.
    Confirm,
    /// A line of text.
    Input,
    /// Only in the app: a choice, a file review, an editor.
    InApp,
}

impl Dialog {
    /// The dialog in a pi `extension_ui_request` record; `None` for a record that asks nothing.
    pub fn of_record(record: &Value) -> Option<Self> {
        let text = |key: &str| record.get(key).and_then(Value::as_str).unwrap_or_default().trim();
        let kind = match text("method") {
            "confirm" => DialogKind::Confirm,
            "input" => DialogKind::Input,
            "select" | "editor" => DialogKind::InApp,
            _ => return None,
        };
        let asks = match ReviewTitle::of_dialog(record) {
            // Its title is a format for editors, never text.
            Some(review) => format!("Review changes to {}", review.change.path().display()),
            None => [text("title"), text("message")]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
        };
        Some(Self {
            id: text("id").to_string(),
            kind,
            text: asks,
        })
    }
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEnd {
    pub outcome: Outcome,
    /// The text of the agent's last message; empty when it ended without any.
    pub reply: String,
    /// The error its last message ended with.
    pub error: Option<String>,
    /// Whether the user sent something the run answered, not only another agent.
    pub by_user: bool,
    /// Why it stopped for the user, when it said so.
    pub request: Option<UserRequest>,
}

/// What the user can do from a notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    /// Send the session a message.
    Reply,
    /// Answer dialog `dialog` with text.
    Answer { dialog: String },
    /// Answer dialog `dialog` with yes or no.
    Confirm { dialog: String },
    /// Open the session.
    Open,
}

/// What a notification says and offers, before the session's own names are added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    pub body: String,
    pub action: Action,
}

impl Trigger {
    /// What the user is told, or `None` when it isn't worth it.
    pub fn message(&self) -> Option<Message> {
        match self {
            Trigger::Asked(dialog) => Some(Message {
                body: cut(&dialog.text),
                action: match dialog.kind {
                    DialogKind::Confirm => Action::Confirm {
                        dialog: dialog.id.clone(),
                    },
                    DialogKind::Input => Action::Answer {
                        dialog: dialog.id.clone(),
                    },
                    DialogKind::InApp => Action::Open,
                },
            }),
            Trigger::Settled(end) => end.message(),
            Trigger::StartFailed { why } => Some(Message {
                body: cut(&format!("Couldn't start: {why}")),
                action: Action::Open,
            }),
            Trigger::Exited => Some(Message {
                body: "pi exited".into(),
                action: Action::Open,
            }),
            Trigger::DeleteFailed { message } => Some(Message {
                body: cut(&format!("Worker wasn't deleted: {message}")),
                action: Action::Open,
            }),
            Trigger::ProcessLeft { text } => Some(Message {
                body: cut(&plain(text)),
                action: Action::Open,
            }),
        }
    }
}

impl RunEnd {
    fn message(&self) -> Option<Message> {
        let body = match self.outcome {
            // The user stopped it.
            Outcome::Aborted => return None,
            Outcome::Failed => {
                let error = self
                    .error
                    .as_deref()
                    .and_then(|e| e.lines().find(|l| !l.trim().is_empty()));
                format!("Failed: {}", error.unwrap_or("the run ended with an error").trim())
            }
            Outcome::Done => {
                let reply = plain(&self.reply);
                if let Some(request) = &self.request {
                    return Some(Message {
                        body: cut(&asks(request, &reply)),
                        action: Action::Reply,
                    });
                }
                match (closing_question(&reply), self.by_user) {
                    (Some(question), _) if question == reply => reply,
                    // The question first: it's why the agent stopped.
                    (Some(question), _) => format!("{question}\n\n{reply}"),
                    (None, true) if reply.is_empty() => "Finished".into(),
                    (None, true) => reply,
                    // Work an agent drives: a plain finish is its business.
                    (None, false) => return None,
                }
            }
        };
        Some(Message {
            body: cut(&body),
            action: Action::Reply,
        })
    }
}

/// A notification with everything a device shows and needs to act on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Notification {
    /// This host's identity: a device that moved to another host acts on none of its old one's.
    pub host: String,
    pub session: SessionKey,
    /// The chat the session is, where a reply goes.
    pub chat: Option<crate::chat::ChatId>,
    /// Unix milliseconds: a later "handled" removes only what was sent before it.
    pub at: u64,
    pub title: String,
    /// The project, and the work item's reference.
    pub subtitle: String,
    #[serde(flatten)]
    pub message: Message,
}

/// A notification a Mac app shows itself: nothing of it leaves the connection. Its text apart from what a tap or a reply
/// acts on, as a push has them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LocalNotification {
    pub title: String,
    pub subtitle: String,
    pub body: String,
    pub payload: LocalPayload,
}

/// What the app acts on, in the shape of a push's own data (`relay/src/apns.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LocalPayload {
    Show {
        host: String,
        session: SessionKey,
        #[serde(skip_serializing_if = "Option::is_none")]
        chat: Option<crate::chat::ChatId>,
        at: u64,
        action: Action,
    },
}

impl From<Notification> for LocalNotification {
    fn from(n: Notification) -> Self {
        Self {
            title: n.title,
            subtitle: n.subtitle,
            body: n.message.body,
            payload: LocalPayload::Show {
                host: n.host,
                session: n.session,
                chat: n.chat,
                at: n.at,
                action: n.message.action,
            },
        }
    }
}

/// What a request says: what for, its headline, and its context, or without one the reply.
fn asks(request: &UserRequest, reply: &str) -> String {
    let context = request.context.as_deref().map(plain).filter(|c| !c.is_empty());
    let more = context.as_deref().unwrap_or(reply);
    let headline = format!("{}: {}", request.reason.label(), request.headline.trim());
    match more.is_empty() {
        true => headline,
        false => format!("{headline}\n\n{more}"),
    }
}

/// The last paragraph of `reply`, when it asks something.
fn closing_question(reply: &str) -> Option<&str> {
    let last = reply.rsplit("\n\n").map(str::trim).find(|p| !p.is_empty())?;
    last.contains('?').then_some(last)
}

/// `text` cut to [`BODY_MAX`] characters, at a word when there's one near.
fn cut(text: &str) -> String {
    let text = text.trim();
    let Some((end, _)) = text.char_indices().nth(BODY_MAX) else {
        return text.to_string();
    };
    let kept = &text[..end];
    let at = kept
        .rfind(char::is_whitespace)
        .filter(|at| *at > end / 2)
        .unwrap_or(end);
    format!("{}…", kept[..at].trim_end())
}

/// Markdown as a notification shows it: without the marks that read as noise in plain text (headings, bold, code marks,
/// link targets, fences). Paragraphs and lists keep their lines.
fn plain(markdown: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut fenced = false;
    for line in markdown.trim().lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            lines.push(line.to_string());
            continue;
        }
        let trimmed = line.trim_start();
        let hashes = trimmed.bytes().take_while(|b| *b == b'#').count();
        let text = match trimmed[hashes..].strip_prefix(' ') {
            Some(heading) if (1..=6).contains(&hashes) => heading,
            Some(_) | None => line.trim_end(),
        };
        lines.push(unlinked(text).replace("**", "").replace('`', ""));
    }
    let mut out = lines.join("\n");
    while out.contains("\n\n\n") {
        out = out.replace("\n\n\n", "\n\n");
    }
    out.trim().to_string()
}

/// `line` with each `[text](target)` as its text.
fn unlinked(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let link = after.find("](").and_then(|close| {
            let target = &after[close + 2..];
            // A bracket inside means the link starts later.
            let whole = !after[..close].contains('[');
            target
                .find(')')
                .filter(|_| whole)
                .map(|end| (&after[..close], &target[end + 1..]))
        });
        match link {
            Some((text, tail)) => {
                out.push_str(&rest[..open]);
                out.push_str(text);
                rest = tail;
            }
            None => {
                out.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::session::user_request::UserRequestReason;

    fn end(outcome: Outcome, reply: &str, by_user: bool) -> Trigger {
        Trigger::Settled(RunEnd {
            outcome,
            reply: reply.into(),
            error: Some("overloaded\nrequest 12".into()),
            by_user,
            request: None,
        })
    }

    fn body(event: &Trigger) -> Option<String> {
        event.message().map(|m| m.body)
    }

    #[test]
    fn a_finish_is_told_when_the_user_started_the_run() {
        let reply = "Fixed the login.\n\nTests pass.";
        assert_eq!(body(&end(Outcome::Done, reply, true)).as_deref(), Some(reply));
        assert_eq!(body(&end(Outcome::Done, reply, false)), None, "an agent drives it");
        assert_eq!(body(&end(Outcome::Done, "", true)).as_deref(), Some("Finished"));
        assert_eq!(body(&end(Outcome::Aborted, reply, true)), None, "the user stopped it");
    }

    #[test]
    fn a_closing_question_is_told_first_whoever_started_the_run() {
        let reply = "Two ways to do it.\n\nWhich one do you want?";
        for by_user in [true, false] {
            assert_eq!(
                body(&end(Outcome::Done, reply, by_user)).unwrap(),
                format!("Which one do you want?\n\n{reply}")
            );
        }
        assert_eq!(
            body(&end(Outcome::Done, "Ship it?", false)).as_deref(),
            Some("Ship it?")
        );
        assert_eq!(
            body(&end(
                Outcome::Done,
                "Why did it fail? The key was old.\n\nFixed.",
                false
            )),
            None,
            "a question it answered itself isn't its close"
        );
    }

    #[test]
    fn a_request_is_told_with_its_context_whoever_started_the_run() {
        let ended = |outcome, context: Option<&str>| {
            Trigger::Settled(RunEnd {
                outcome,
                reply: "The plan has **three** parts.".into(),
                error: None,
                by_user: false,
                request: Some(UserRequest {
                    reason: UserRequestReason::Approval,
                    headline: "Plan ready".into(),
                    context: context.map(str::to_string),
                }),
            })
        };
        assert_eq!(
            body(&ended(Outcome::Done, Some("Adds a `table`."))).as_deref(),
            Some("Your approval: Plan ready\n\nAdds a table.")
        );
        assert_eq!(
            body(&ended(Outcome::Done, None)).as_deref(),
            Some("Your approval: Plan ready\n\nThe plan has three parts.")
        );
        assert_eq!(body(&ended(Outcome::Aborted, None)), None, "the user stopped it");
    }

    #[test]
    fn failures_and_exits_are_always_told() {
        let failed = end(Outcome::Failed, "", false).message().unwrap();
        assert_eq!(
            (failed.body.as_str(), failed.action),
            ("Failed: overloaded", Action::Reply)
        );
        let start = Trigger::StartFailed {
            why: "can't fetch origin".into(),
        };
        let start = start.message().unwrap();
        assert_eq!(
            (start.body.as_str(), start.action),
            ("Couldn't start: can't fetch origin", Action::Open)
        );
        let exited = Trigger::Exited.message().unwrap();
        assert_eq!((exited.body.as_str(), exited.action), ("pi exited", Action::Open));
    }

    #[test]
    fn dialogs_say_what_they_ask_and_how_they_are_answered() {
        let asked = |record: Value| Trigger::Asked(Dialog::of_record(&record).unwrap()).message().unwrap();
        let confirm = asked(json!({"id": "d1", "method": "confirm", "title": "Delete it?", "message": "3 files"}));
        assert_eq!(confirm.body, "Delete it?\n3 files");
        assert_eq!(confirm.action, Action::Confirm { dialog: "d1".into() });
        let input = asked(json!({"id": "d2", "method": "input", "title": "Name"}));
        assert_eq!(input.action, Action::Answer { dialog: "d2".into() });
        let select = asked(json!({"id": "d3", "method": "select", "title": "Run it?", "options": ["Yes"]}));
        assert_eq!((select.body.as_str(), select.action), ("Run it?", Action::Open));
        assert_eq!(Dialog::of_record(&json!({"id": "s", "method": "setStatus"})), None);
    }

    #[test]
    fn a_file_review_never_shows_its_format() {
        let title = json!({"prompt": "Write?", "toolName": "write", "toolInput": {"path": "/p/a.rs", "content": "x"}});
        let record = json!({"id": "d", "method": "select", "title": title.to_string(), "options": ["Accept"]});
        assert_eq!(Dialog::of_record(&record).unwrap().text, "Review changes to /p/a.rs");
    }

    #[test]
    fn markdown_reads_as_text() {
        assert_eq!(
            plain(
                "## Done\n\n\n**Fixed** `a.rs`, see [the PR](https://x/1) and a[0].\n\n```rust\nlet a = b[0];\n```\n- one"
            ),
            "Done\n\nFixed a.rs, see the PR and a[0].\n\nlet a = b[0];\n- one"
        );
        assert_eq!(plain("#12 is done"), "#12 is done", "a reference isn't a heading");
    }

    #[test]
    fn long_text_is_cut_at_a_word() {
        let cut_text = cut(&"word ".repeat(400));
        assert!(
            cut_text.chars().count() <= BODY_MAX + 1 && cut_text.ends_with("word…"),
            "{cut_text}"
        );
        assert_eq!(cut(&"é".repeat(BODY_MAX + 5)).chars().count(), BODY_MAX + 1);
        assert_eq!(cut("short"), "short");
    }
}
