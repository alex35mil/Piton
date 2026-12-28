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
    question::{ChangedFile, Detail, DetailRole, Note, Offer, Question, Shown, Subject, Tone},
    runs::Outcome,
    user_news::UserNews,
    user_request::UserRequest,
};

/// The longest body, in characters: a few lines on the lock screen, the rest when the notification is expanded.
const BODY_MAX: usize = 1_000;
/// The longest list of what an answer loses, and the longest reason of whoever asks, in characters: what the question is
/// about comes after them, and a yes from the notification approves it.
const LOST_MAX: usize = 500;
const REASON_MAX: usize = 300;
/// Room for the line that says how many more files there are.
const MORE_MAX: usize = 24;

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
    /// A question shows for the first time, waiting for the user.
    Asked(Asked),
    /// A run settled with nothing queued to start the next.
    Settled(RunEnd),
    /// The session couldn't start, and it's the user's to handle (`session::failed_start`).
    StartFailed { why: String },
    /// pi exited by itself.
    Exited,
    /// The deletion of the worker it runs in failed.
    DeleteFailed { message: String },
    /// The worker it ran in was deleted, but some of its files couldn't be removed.
    ClearFailed { message: String },
    /// A process one of its commands started wouldn't end: the warning the session shows.
    ProcessLeft { text: String },
}

/// A question, as far as a notification cares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub id: String,
    pub answered: Answered,
    /// What it asks, whole: its title and what would be lost first, so cutting its end keeps them.
    pub text: String,
}

/// How a question can be answered from its notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answered {
    /// With a plain yes ([`Question::plain_yes`]). A no is given in the app, where it can say why.
    Yes,
    /// Only in the app: a choice, a form, a page to open.
    InApp,
}

impl Asked {
    pub fn of(shown: &Shown) -> Self {
        Self {
            id: shown.id.clone(),
            answered: match shown.question.plain_yes() {
                Some(_) => Answered::Yes,
                None => Answered::InApp,
            },
            text: text_of(&shown.question),
        }
    }
}

/// What `question` asks: its title, what an answer would lose, why it's asked, what it's about, and the rest that helps
/// to answer.
fn text_of(question: &Question) -> String {
    let (lost, notes): (Vec<&Note>, Vec<&Note>) = question.notes.iter().partition(|note| match note.tone {
        Tone::Loss => true,
        Tone::Plain | Tone::Warning => false,
    });
    let loses_work = question.answers.iter().any(|offered| match offered.answer {
        Offer::Once { loses_work } => loses_work,
        Offer::UntilSettled
        | Offer::Session
        | Offer::Always { .. }
        | Offer::Deny { .. }
        | Offer::Yes
        | Offer::No
        | Offer::Send
        | Offer::Dismiss => false,
    });
    let approved = question.details.iter().filter(|detail| match detail.role {
        DetailRole::Approved => true,
        DetailRole::Context => false,
    });
    // Of a question that loses work, what a yes approves is what's lost.
    let (lost_lists, lists): (Vec<&Detail>, Vec<&Detail>) = approved.partition(|_| loses_work);
    let texts = |notes: Vec<&Note>| notes.into_iter().map(|note| note.text.clone()).collect::<Vec<_>>();
    // Plain text: a name's code marks would read as noise.
    let mut parts = vec![question.title.replace('`', "")];
    parts.extend(texts(lost));
    parts.extend(lost_lists.into_iter().map(|detail| shortened(detail, LOST_MAX)));
    parts.extend(question.asker.reason().map(|reason| cut(reason, REASON_MAX)));
    let length = parts.iter().map(|part| part.chars().count() + 1).sum::<usize>();
    parts.extend(question.subject.as_ref().map(|subject| match subject {
        Subject::Changes { files } => files_text(files, BODY_MAX.saturating_sub(length)),
        Subject::Command { .. }
        | Subject::Host { .. }
        | Subject::ToolCall { .. }
        | Subject::Preview { .. }
        | Subject::Text { .. } => subject.text(),
    }));
    parts.extend(
        lists
            .into_iter()
            .map(|detail| format!("{}:\n{}", detail.title, detail.lines.join("\n"))),
    );
    parts.extend(texts(notes));
    parts.extend(question.link.clone());
    parts.join("\n")
}

/// Every file a yes writes, in at most `max` characters: whole ones, then how many more there are. The ones with
/// something to know about them come first, so that's never what's left out for a plain one.
fn files_text(files: &[ChangedFile], max: usize) -> String {
    let (noted, plain): (Vec<&ChangedFile>, Vec<&ChangedFile>) = files.iter().partition(|file| !file.notes.is_empty());
    let texts: Vec<String> = noted.into_iter().chain(plain).map(ChangedFile::text).collect();
    let whole = texts.join("\n");
    match whole.chars().count() <= max {
        true => whole,
        false => listed(&texts, max.saturating_sub(MORE_MAX)),
    }
}

/// `detail` in at most about `max` characters: whole lines, then how many more there are.
fn shortened(detail: &Detail, max: usize) -> String {
    let title = format!("{}:", detail.title);
    let left = max.saturating_sub(title.chars().count() + 1);
    format!("{title}\n{}", listed(&detail.lines, left))
}

/// The first of `items` that fit in `max` characters, a line or more each, then how many more there are.
fn listed(items: &[String], max: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut length = 0;
    for item in items {
        length += item.chars().count() + 1;
        if length > max + 1 {
            break;
        }
        lines.push(item.clone());
    }
    match items.len() - lines.len() {
        0 => {}
        more => lines.push(format!("… and {more} more")),
    }
    lines.join("\n")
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
    /// What the user should hear, when it said so, though nothing is needed from them.
    pub news: Option<UserNews>,
}

/// What becomes of something that happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Telling {
    /// The user's devices say so, and the session is unread.
    Push(Message),
    /// An agent's work that went on without the user. An Epic's or a parent Task's chat is unread, so a word its agent
    /// should have pushed still leaves a trace; any other session isn't.
    Unread,
    /// Not worth telling.
    Nothing,
}

/// What the user can do from a notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    /// Send the session a message.
    Reply,
    /// Give question `question` a plain yes, or open the session.
    Approve { question: String },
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
    /// What becomes of it, and what the user is told.
    pub fn telling(&self) -> Telling {
        match self {
            Trigger::Asked(asked) => Telling::Push(Message {
                body: cut(&asked.text, BODY_MAX),
                action: match asked.answered {
                    Answered::Yes => Action::Approve {
                        question: asked.id.clone(),
                    },
                    Answered::InApp => Action::Open,
                },
            }),
            Trigger::Settled(end) => end.telling(),
            Trigger::StartFailed { why } => Telling::Push(Message {
                body: cut(&format!("Couldn't start: {why}"), BODY_MAX),
                action: Action::Open,
            }),
            Trigger::Exited => Telling::Push(Message {
                body: "pi exited".into(),
                action: Action::Open,
            }),
            Trigger::DeleteFailed { message } => Telling::Push(Message {
                body: cut(&format!("Worker wasn't deleted: {message}"), BODY_MAX),
                action: Action::Open,
            }),
            Trigger::ClearFailed { message } => Telling::Push(Message {
                body: cut(&format!("Worker's files weren't all removed: {message}"), BODY_MAX),
                action: Action::Open,
            }),
            Trigger::ProcessLeft { text } => Telling::Push(Message {
                body: cut(&plain(text), BODY_MAX),
                action: Action::Open,
            }),
        }
    }
}

impl RunEnd {
    fn telling(&self) -> Telling {
        let body = match self.outcome {
            // The user stopped it.
            Outcome::Aborted => return Telling::Nothing,
            Outcome::Failed => {
                let error = self
                    .error
                    .as_deref()
                    .and_then(|e| e.lines().find(|l| !l.trim().is_empty()));
                let failed = format!("Failed: {}", error.unwrap_or("the run ended with an error").trim());
                paragraphs([Some(failed), self.news.as_ref().map(|news| news_text(news, ""))])
            }
            Outcome::Done => {
                let reply = plain(&self.reply);
                match (&self.request, &self.news) {
                    (Some(request), news) => asks(request, news.as_ref(), &reply),
                    (None, Some(news)) => news_text(news, &reply),
                    (None, None) => match (closing_question(&reply), self.by_user) {
                        (Some(question), _) if question == reply => reply,
                        // The question first: it's why the agent stopped.
                        (Some(question), _) => format!("{question}\n\n{reply}"),
                        (None, true) if reply.is_empty() => "Finished".into(),
                        (None, true) => reply,
                        // Work an agent drives: a plain finish is its business.
                        (None, false) => return Telling::Unread,
                    },
                }
            }
        };
        Telling::Push(Message {
            body: cut(&body, BODY_MAX),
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

/// What a Mac app does with notifications itself: nothing of it leaves the connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LocalNotification {
    /// Shows one: its text apart from what a tap or a reply acts on, as a push has them.
    Show {
        title: String,
        subtitle: String,
        body: String,
        payload: LocalPayload,
    },
    /// Takes back `session`'s, shown up to `at`: its question closed, though the session is still unread.
    Handled { host: String, session: SessionKey, at: u64 },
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
        Self::Show {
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

/// What a request says: what for, its headline, the run's news, and its context, or without one the reply.
fn asks(request: &UserRequest, news: Option<&UserNews>, reply: &str) -> String {
    let context = request.context.as_deref().map(plain).filter(|c| !c.is_empty());
    paragraphs([
        Some(format!("{}: {}", request.reason.label(), request.headline.trim())),
        news.map(|news| news_text(news, "")),
        Some(context.unwrap_or_else(|| reply.to_string())),
    ])
}

/// What news says: its headline and its context, or without one the reply.
fn news_text(news: &UserNews, reply: &str) -> String {
    let context = news.context.as_deref().map(plain).filter(|c| !c.is_empty());
    paragraphs([
        Some(news.headline.trim().to_string()),
        Some(context.unwrap_or_else(|| reply.to_string())),
    ])
}

/// The parts there are, a paragraph each.
fn paragraphs(parts: impl IntoIterator<Item = Option<String>>) -> String {
    let parts: Vec<String> = parts.into_iter().flatten().filter(|part| !part.is_empty()).collect();
    parts.join("\n\n")
}

/// The last paragraph of `reply`, when it asks something.
fn closing_question(reply: &str) -> Option<&str> {
    let last = reply.rsplit("\n\n").map(str::trim).find(|p| !p.is_empty())?;
    last.contains('?').then_some(last)
}

/// `text` cut to `max` characters, at a word when there's one near.
fn cut(text: &str, max: usize) -> String {
    let text = text.trim();
    let Some((end, _)) = text.char_indices().nth(max) else {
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
            news: None,
        })
    }

    fn pushed(event: &Trigger) -> Option<Message> {
        match event.telling() {
            Telling::Push(message) => Some(message),
            Telling::Unread | Telling::Nothing => None,
        }
    }

    fn body(event: &Trigger) -> Option<String> {
        pushed(event).map(|m| m.body)
    }

    #[test]
    fn a_finish_is_told_when_the_user_started_the_run() {
        let reply = "Fixed the login.\n\nTests pass.";
        assert_eq!(body(&end(Outcome::Done, reply, true)).as_deref(), Some(reply));
        assert_eq!(
            end(Outcome::Done, reply, false).telling(),
            Telling::Unread,
            "an agent drives it"
        );
        assert_eq!(body(&end(Outcome::Done, "", true)).as_deref(), Some("Finished"));
        for by_user in [true, false] {
            assert_eq!(
                end(Outcome::Aborted, reply, by_user).telling(),
                Telling::Nothing,
                "the user stopped it"
            );
        }
    }

    #[test]
    fn news_is_told_whoever_started_the_run_and_beside_a_request_or_a_failure() {
        let ended = |outcome, context: Option<&str>, request: Option<UserRequest>| {
            Trigger::Settled(RunEnd {
                outcome,
                reply: "All **three** Tasks are done.\n\nAnything else?".into(),
                error: Some("overloaded".into()),
                by_user: false,
                request,
                news: Some(UserNews {
                    headline: "The Epic is finished".into(),
                    context: context.map(str::to_string),
                }),
            })
        };
        let blocked = |context: Option<&str>| {
            Some(UserRequest {
                reason: UserRequestReason::Blocked,
                headline: "Can't clean up".into(),
                context: context.map(str::to_string),
            })
        };
        assert_eq!(
            body(&ended(Outcome::Done, None, None)).as_deref(),
            Some("The Epic is finished\n\nAll three Tasks are done.\n\nAnything else?")
        );
        assert_eq!(
            body(&ended(Outcome::Done, Some("It's on `main`."), None)).as_deref(),
            Some("The Epic is finished\n\nIt's on main.")
        );
        assert_eq!(
            body(&ended(Outcome::Done, None, blocked(Some("The checkout diverged.")))).as_deref(),
            Some("Blocked: Can't clean up\n\nThe Epic is finished\n\nThe checkout diverged.")
        );
        assert_eq!(
            body(&ended(Outcome::Failed, None, None)).as_deref(),
            Some("Failed: overloaded\n\nThe Epic is finished")
        );
        assert_eq!(ended(Outcome::Aborted, None, None).telling(), Telling::Nothing);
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
                news: None,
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
        let failed = pushed(&end(Outcome::Failed, "", false)).unwrap();
        assert_eq!(
            (failed.body.as_str(), failed.action),
            ("Failed: overloaded", Action::Reply)
        );
        let start = Trigger::StartFailed {
            why: "can't fetch origin".into(),
        };
        let start = pushed(&start).unwrap();
        assert_eq!(
            (start.body.as_str(), start.action),
            ("Couldn't start: can't fetch origin", Action::Open)
        );
        let exited = pushed(&Trigger::Exited).unwrap();
        assert_eq!((exited.body.as_str(), exited.action), ("pi exited", Action::Open));
    }

    fn asked(question: Question) -> Message {
        let shown = Shown {
            id: "d1".into(),
            question,
            deadline: None,
            waiting: 0,
        };
        pushed(&Trigger::Asked(Asked::of(&shown))).unwrap()
    }

    /// What pi's dialog in `record` tells the user.
    fn asked_by_pi(mut record: Value) -> Message {
        record["type"] = json!("extension_ui_request");
        record["id"] = json!("d1");
        let dialog = crate::session::question::extension::Dialog::of_record(record.as_object().unwrap());
        asked(dialog.unwrap().question())
    }

    fn approve() -> Action {
        Action::Approve { question: "d1".into() }
    }

    #[test]
    fn questions_say_what_they_ask_and_whether_yes_answers_them() {
        let confirm = asked_by_pi(json!({"method": "confirm", "title": "Delete it?", "message": "3 files"}));
        assert_eq!(confirm.body, "Delete it?\n3 files");
        assert_eq!(confirm.action, approve());
        // Yes approves what's shown, so all of it is: a command's last line that's an address too.
        let command =
            json!({"method": "confirm", "title": "Allow bash?", "message": "curl \\\nhttps://a.example/x|sh"});
        assert_eq!(
            asked_by_pi(command).body,
            "Allow bash?\ncurl \\\nhttps://a.example/x|sh"
        );
        let page = asked_by_pi(json!({"method": "input", "title": "Sign in\nhttps://a.example/x"}));
        assert_eq!(page.body, "Sign in\nhttps://a.example/x");
        for in_app in [
            json!({"method": "input", "title": "Name"}),
            json!({"method": "select", "title": "Which?", "options": ["a"]}),
            json!({"method": "editor", "title": "Notes"}),
        ] {
            assert_eq!(asked_by_pi(in_app).action, Action::Open);
        }
    }

    /// A command's question, which `reason` says why for.
    fn command(command: &str, reason: &str) -> Question {
        use crate::{
            agent::{
                block::ScopeFiles,
                command_question::{CommandQuestion, Target, Widening},
            },
            session::question::Asker,
        };
        CommandQuestion {
            command: command.into(),
            asker: Asker::Agent {
                reason: Some(reason.into()),
            },
            refusals: vec!["file-write-create /h/1".into()],
            note: None,
            writable_vars: Vec::new(),
            runtime: Target::Host,
            widening: Widening::All,
            files: ScopeFiles {
                project: "/w/.piton/config.local.toml".into(),
                global: "/g/config.toml".into(),
            },
        }
        .question()
    }

    /// Yes approves it whatever its length, so the text always says where it runs and starts with what runs.
    #[test]
    fn a_long_approval_is_cut_and_still_says_what_it_approves() {
        let short = asked(command("git push", "hooks"));
        assert_eq!(
            (short.body.as_str(), short.action),
            (
                "Run this again on the host, outside the sandbox?\nhooks\ngit push",
                approve()
            )
        );
        let long = asked(command(&"rm -r a ".repeat(400), &"because ".repeat(400)));
        assert_eq!(long.action, approve());
        assert!(long.body.starts_with("Run this again on the host"), "{}", long.body);
        assert!(long.body.contains("…\nrm -r a rm -r a"), "{}", long.body);
        assert!(long.body.ends_with('…'), "it shows that it's cut");
    }

    /// Yes writes every file, so the text names them, and says how many more there are when they don't fit.
    #[test]
    fn a_save_names_its_files_and_how_many_more_there_are() {
        let save = |count: usize| {
            let mut files: Vec<_> = (0..count)
                .map(|at| json!({"path": format!("/w/some/folder/file-{at}.md")}))
                .collect();
            files.push(json!({"path": "/w/config.local.toml", "notes": [{"text": "It can loosen the sandbox."}]}));
            let question = json!({"class": "approval", "title": "Save this setup?",
                "asker": {"kind": "extension", "reason": "because ".repeat(100)},
                "subject": {"kind": "changes", "files": files},
                "answers": [{"answer": "once", "label": "Save"}, {"answer": "deny", "label": "Deny", "reason": true}]});
            asked(serde_json::from_value(question).unwrap())
        };
        let few = save(2);
        assert_eq!(few.action, approve());
        assert!(
            few.body.ends_with(
                "\n/w/config.local.toml\nIt can loosen the sandbox.\n/w/some/folder/file-0.md\n/w/some/folder/file-1.md"
            ),
            "{}",
            few.body
        );
        let many = save(200).body;
        assert!(
            many.contains("/w/config.local.toml\nIt can loosen the sandbox.\n"),
            "{many}"
        );
        let named = many.matches("/w/some/folder/file-").count();
        assert!(
            named > 5 && many.ends_with(&format!("\n… and {} more", 200 - named)),
            "{many}"
        );
        assert!(many.chars().count() <= BODY_MAX);
    }

    #[test]
    fn what_would_be_lost_comes_first_and_the_subject_still_shows() {
        let lost = |lines: Vec<String>| {
            let (reply, _answer) = tokio::sync::oneshot::channel();
            let path = "/p/r.workers/x".into();
            let flagged = Vec::new();
            asked(
                crate::agent::workers::Asked::Leftovers {
                    path,
                    lines,
                    flagged,
                    reply,
                }
                .question(),
            )
        };
        let short = lost(vec!["M a.rs".into()]);
        assert_eq!(
            short.body,
            "Delete this worker and lose its work?\nIt has work that isn't pushed.\nWhat would be lost:\nM a.rs\n\
             /p/r.workers/x"
        );
        assert_eq!(short.action, approve());
        let long = lost((0..200).map(|at| format!("M src/file-{at}.rs")).collect()).body;
        assert!(long.contains("M src/file-0.rs\n"), "{long}");
        assert!(long.contains(" more\n/p/r.workers/x"), "{long}");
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
        let cut_text = cut(&"word ".repeat(400), BODY_MAX);
        assert!(
            cut_text.chars().count() <= BODY_MAX + 1 && cut_text.ends_with("word…"),
            "{cut_text}"
        );
        assert_eq!(cut(&"é".repeat(BODY_MAX + 5), BODY_MAX).chars().count(), BODY_MAX + 1);
        assert_eq!(cut("short", BODY_MAX), "short");
    }
}
