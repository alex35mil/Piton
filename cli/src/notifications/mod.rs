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

use crate::session::{
    SessionKey,
    question::{Input, LONE_TEXT, Shown, Subject, answer::Kind},
    runs::Outcome,
    user_request::UserRequest,
};

/// The longest body, in characters: a few lines on the lock screen, the rest when the notification is expanded.
const BODY_MAX: usize = 1_000;

/// Whether the user's devices are told anything, and through which relay (`[notifications]` in the host file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    /// The user hasn't turned notifications on.
    Off,
    /// Turned on, with no relay to send to yet.
    NoRelay,
    Relay(String),
}

impl Delivery {
    /// Whether the user turned notifications on, for the apps to show and to ask iOS for permission.
    pub fn turned_on(&self) -> bool {
        match self {
            Delivery::Off => false,
            Delivery::NoRelay | Delivery::Relay(_) => true,
        }
    }
}

/// What happened in a session that the user may hear about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trigger {
    /// A question shows for the first time, waiting for the user.
    Asked(Asked),
    /// A run settled with nothing queued to start the next.
    Settled(RunEnd),
    /// pi exited by itself.
    Exited,
    /// A process one of its commands started wouldn't end: the warning the session shows.
    ProcessLeft { text: String },
}

/// A question, as far as a notification cares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub id: String,
    pub answered: Answered,
    /// What it asks, in a line or a few.
    pub text: String,
}

/// How a question can be answered from its notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answered {
    /// Yes or no.
    YesOrNo,
    /// A line of text.
    Text,
    /// Only in the app: a choice, a change to look at, a longer text.
    InApp,
}

impl Asked {
    pub fn of(shown: &Shown) -> Self {
        let question = &shown.question;
        let text = [Some(question.title.as_str()), question.asker.reason()]
            .into_iter()
            .flatten()
            .map(str::to_string)
            .chain(question.subject.as_ref().map(Subject::text))
            .chain(question.notes.iter().map(|note| note.text.clone()))
            .chain(question.link.clone())
            .collect::<Vec<_>>()
            .join("\n");
        let answered = match (&question.fields[..], &question.subject) {
            // A change has to be seen first.
            (_, Some(Subject::Change { .. })) => Answered::InApp,
            ([], _) if question.offers(Kind::Yes).is_some() => Answered::YesOrNo,
            ([field], _) => match &field.input {
                Input::Text(text) if !text.multiline && field.id == LONE_TEXT => Answered::Text,
                Input::Text(_) | Input::Choice(_) | Input::Choices { .. } | Input::Settings { .. } => Answered::InApp,
            },
            _ => Answered::InApp,
        };
        Self {
            id: shown.id.clone(),
            answered,
            text,
        }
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
    /// Answer question `dialog` with text.
    Answer { dialog: String },
    /// Answer question `dialog` with yes or no.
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
            Trigger::Asked(asked) => Some(Message {
                body: cut(&asked.text),
                action: match asked.answered {
                    Answered::YesOrNo => Action::Confirm {
                        dialog: asked.id.clone(),
                    },
                    Answered::Text => Action::Answer {
                        dialog: asked.id.clone(),
                    },
                    Answered::InApp => Action::Open,
                },
            }),
            Trigger::Settled(end) => end.message(),
            Trigger::Exited => Some(Message {
                body: "pi exited".into(),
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
    use serde_json::{Value, json};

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
        let exited = Trigger::Exited.message().unwrap();
        assert_eq!((exited.body.as_str(), exited.action), ("pi exited", Action::Open));
    }

    fn asked(question: crate::session::question::Question) -> Message {
        let shown = Shown {
            id: "d1".into(),
            question,
            deadline: None,
            waiting: 0,
        };
        Trigger::Asked(Asked::of(&shown)).message().unwrap()
    }

    /// What pi's dialog in `record` tells the user.
    fn asked_by_pi(mut record: Value) -> Message {
        record["type"] = json!("extension_ui_request");
        record["id"] = json!("d1");
        let dialog = crate::session::question::extension::Dialog::of_record(record.as_object().unwrap());
        asked(dialog.unwrap().question())
    }

    #[test]
    fn questions_say_what_they_ask_and_how_they_are_answered() {
        let confirm = asked_by_pi(json!({"method": "confirm", "title": "Delete it?", "message": "3 files"}));
        assert_eq!(confirm.body, "Delete it?\n3 files");
        assert_eq!(confirm.action, Action::Confirm { dialog: "d1".into() });
        // Yes approves what's shown, so all of it is: a command's last line that's an address too.
        let command =
            json!({"method": "confirm", "title": "Allow bash?", "message": "curl \\\nhttps://a.example/x|sh"});
        assert_eq!(
            asked_by_pi(command).body,
            "Allow bash?\ncurl \\\nhttps://a.example/x|sh"
        );
        let page = asked_by_pi(json!({"method": "input", "title": "Sign in\nhttps://a.example/x"}));
        assert_eq!(page.body, "Sign in\nhttps://a.example/x");
        let input = asked_by_pi(json!({"method": "input", "title": "Name"}));
        assert_eq!(input.action, Action::Answer { dialog: "d1".into() });
        for in_app in [
            json!({"method": "select", "title": "Which?", "options": ["a"]}),
            json!({"method": "editor", "title": "Notes"}),
        ] {
            assert_eq!(asked_by_pi(in_app).action, Action::Open);
        }
        // The app sends a typed text under one id: a text with another is answered in the app.
        let named: crate::session::question::Question = serde_json::from_value(json!({
            "class": "input", "title": "Name?", "asker": {"kind": "agent"},
            "fields": [{"id": "name", "kind": "text"}], "answers": [{"answer": "send", "label": "Send"}]
        }))
        .unwrap();
        assert_eq!(asked(named).action, Action::Open);
        let approval = asked(
            serde_json::from_value(json!({
                "class": "approval", "title": "Run this again?", "asker": {"kind": "agent", "reason": "hooks"},
                "subject": {"kind": "command", "command": "git push"},
                "answers": [{"answer": "once", "label": "Allow once"}]
            }))
            .unwrap(),
        );
        assert_eq!(
            (approval.body.as_str(), approval.action),
            ("Run this again?\nhooks\ngit push", Action::Open)
        );
    }

    #[test]
    fn a_file_review_never_shows_its_format() {
        let title = json!({"prompt": "Write?", "toolName": "write", "toolInput": {"path": "/p/a.rs", "content": "x"}});
        let review = asked_by_pi(json!({"method": "select", "title": title.to_string(), "options": ["Accept"]}));
        assert!(
            review.body.contains("/p/a.rs") && !review.body.contains('{'),
            "{}",
            review.body
        );
        assert_eq!(review.action, Action::Open);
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
