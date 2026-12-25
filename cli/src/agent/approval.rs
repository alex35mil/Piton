//! `approve`: code in pi's process asks the user to approve something it's about to do: the permission prompts (a command,
//! a tool call, a file change), a chat's memory change, anything else. The daemon asks; the caller does it once approved.
//!
//! The caller says what it asks ([`ApprovalRequest`]) and which broader answers make sense: "for this session", under a
//! key only the caller reads, which the session keeps and answers later requests with; and "always", which saves allow
//! rules in `[tools.permissions]`. Only a client answers.
//!
//! A file change is pi's file review for `rpc` clients. pi.nvim writes the file itself as the user accepts it there, so
//! the caller hears that the change is made already ([`ApprovalOutcome::Applied`]).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    answer::{Offer as Offers, Once},
    block::{PersistScope, ScopeFiles, scope_of},
    command_question::suggested_pattern,
    write::ReviewAnswer,
};
use crate::{
    config::PermissionRule,
    daemon::Daemon,
    session::{
        SessionCmd, SessionKey,
        file_change::FileChange,
        file_review::{Current, ReviewTitle},
        question::{
            self, Class, Detail, EntryPart, Field, Input, Note, Offer, Question, Subject, Text,
            answer::{Checked, Kind, Unfit},
        },
    },
};

/// The most rules one "always" offers: more isn't quick to read or edit in a question.
const MAX_RULES: usize = 5;

/// What's asked.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRequest {
    /// In one line of plain text.
    pub title: String,
    pub asker: Asker,
    pub subject: About,
    #[serde(default)]
    pub notes: Vec<Note>,
    #[serde(default)]
    pub details: Vec<Detail>,
    /// The first answer's label, for something better said than "Allow once".
    #[serde(default)]
    pub allow: Option<String>,
    #[serde(default)]
    pub session: Option<SessionScope>,
    #[serde(default)]
    pub always: Option<Always>,
}

/// Who asks, with why. Never Piton itself: the caller is code in pi's process.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Asker {
    Agent {
        #[serde(default)]
        reason: Option<String>,
    },
    Extension {
        #[serde(default)]
        reason: Option<String>,
    },
}

impl From<&Asker> for question::Asker {
    fn from(asker: &Asker) -> Self {
        match asker {
            Asker::Agent { reason } => question::Asker::Agent { reason: reason.clone() },
            Asker::Extension { reason } => question::Asker::Extension { reason: reason.clone() },
        }
    }
}

/// What it's about.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum About {
    Command {
        command: String,
    },
    ToolCall {
        tool: String,
        #[serde(default)]
        server: Option<String>,
        #[serde(default)]
        arguments: std::collections::BTreeMap<String, String>,
    },
    /// pi's `write` or `edit`: its diff is shown.
    Change(FileChange),
    Host {
        host: String,
    },
    Text {
        text: String,
    },
}

/// What "for this session" covers.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionScope {
    /// Requests with the same key are approved without asking until the session's pi ends. Only the caller reads it.
    pub key: String,
    /// The answer's label, which says what's covered.
    pub label: String,
}

/// What "always" would allow.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Always {
    /// These commands: a rule for each, with the pattern a blocked command's question suggests.
    Commands(Vec<String>),
    /// These permission rules.
    Rules(Vec<String>),
}

impl Always {
    /// The rules it starts with, each once.
    fn rules(&self) -> Vec<String> {
        let all: Vec<String> = match self {
            Always::Commands(commands) => commands
                .iter()
                .map(|command| format!("bash({})", suggested_pattern(command)))
                .collect(),
            Always::Rules(rules) => rules.clone(),
        };
        let mut seen = std::collections::BTreeSet::new();
        all.into_iter().filter(|rule| seen.insert(rule.clone())).collect()
    }
}

/// `change` as pi's file review. The caller names no current content: the daemon reads the file.
fn review_of(change: &FileChange) -> ReviewTitle {
    let tool = match change {
        FileChange::Write { .. } => "write",
        FileChange::Edit { .. } => "edit",
    };
    ReviewTitle {
        prompt: format!("{tool}: {}", change.path().display()),
        change: change.clone(),
        current: Current::Unknown,
    }
}

impl About {
    fn subject(&self) -> Subject {
        match self {
            About::Command { command } => Subject::Command {
                command: command.clone(),
            },
            About::ToolCall {
                tool,
                server,
                arguments,
            } => Subject::ToolCall {
                tool: tool.clone(),
                server: server.clone(),
                arguments: arguments.clone(),
            },
            About::Change(change) => review_of(change).subject(),
            About::Host { host } => Subject::Host { host: host.clone() },
            About::Text { text } => Subject::Text { text: text.clone() },
        }
    }
}

/// The id of the text field for rule `at`.
fn rule_field(at: usize) -> String {
    format!("rule{at}")
}

impl ApprovalRequest {
    /// The rules "always" offers; none when it isn't offered.
    fn offered_rules(&self) -> Vec<String> {
        let rules = self.always.as_ref().map(Always::rules).unwrap_or_default();
        match rules.len() > MAX_RULES {
            true => Vec::new(),
            false => rules,
        }
    }

    /// The change it's about, as pi's file review.
    pub fn review(&self) -> Option<ReviewTitle> {
        match &self.subject {
            About::Change(change) => Some(review_of(change)),
            About::Command { .. } | About::ToolCall { .. } | About::Host { .. } | About::Text { .. } => None,
        }
    }

    /// The question; `files` is where "always" saves, when the project has a place.
    pub fn question(&self, files: Option<&ScopeFiles>) -> Question {
        let once = self.allow.as_deref().unwrap_or("Allow once");
        let mut answers = vec![Offer::Once { loses_work: false }.labeled(once)];
        answers.extend(self.session.iter().map(|scope| Offer::Session.labeled(&scope.label)));
        let rules = self.offered_rules();
        if let (Some(files), false) = (files, rules.is_empty()) {
            let fields = rule_fields(&rules, files);
            answers.push(Offer::Always { fields }.labeled("Always allow"));
        }
        answers.push(Offer::Deny { reason: true }.labeled("Deny"));
        Question {
            class: Class::Approval,
            title: self.title.clone(),
            asker: (&self.asker).into(),
            subject: Some(self.subject.subject()),
            notes: self.notes.clone(),
            details: self.details.clone(),
            link: None,
            fields: Vec::new(),
            answers,
        }
    }
}

/// The rules to edit, then where they're saved, with the entry as they make it.
fn rule_fields(rules: &[String], files: &ScopeFiles) -> Vec<Field> {
    let mut entry = vec![EntryPart::Text("[tools.permissions]\nallow = [\"".into())];
    for at in 0..rules.len() {
        if at > 0 {
            entry.push(EntryPart::Text("\", \"".into()));
        }
        entry.push(EntryPart::Value(rule_field(at)));
    }
    entry.push(EntryPart::Text("\"]".into()));
    let label = |at: usize| match rules.len() {
        1 => "Rule (`*` is any text)".to_string(),
        _ => format!("Rule {} (`*` is any text)", at + 1),
    };
    rules
        .iter()
        .enumerate()
        .map(|(at, rule)| Field {
            id: rule_field(at),
            label: label(at),
            input: Input::Text(Text {
                value: rule.clone(),
                placeholder: None,
                multiline: false,
                required: true,
            }),
        })
        .chain([files.field(|_| entry.clone())])
        .collect()
}

/// Requests with the same key, until the session's pi ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForSession;

impl Offers for ForSession {
    const OFFERED: bool = true;
}

/// Allow rules to save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedRules {
    pub scope: PersistScope,
    pub rules: Vec<PermissionRule>,
}

impl Offers for SavedRules {
    const OFFERED: bool = true;
}

/// The user's answer: once, for the session, always, or deny, with why.
pub type Answer = super::answer::Answer<Once<()>, ForSession, SavedRules, Option<String>>;

/// The user's answer to `request`'s question.
pub fn read_answer(request: &ApprovalRequest, answer: &Checked) -> Result<Answer, Unfit> {
    Ok(match answer.answer {
        Kind::Once => Answer::Narrowest(Once(())),
        Kind::Session => Answer::Session(ForSession),
        Kind::Always => {
            let rule = |at: usize| {
                let field = rule_field(at);
                PermissionRule::new(answer.text(&field)?).map_err(|why| Unfit::Invalid { field, why })
            };
            Answer::Always(SavedRules {
                scope: scope_of(answer)?,
                rules: (0..request.offered_rules().len()).map(rule).collect::<Result<_, _>>()?,
            })
        }
        Kind::Deny => Answer::Deny(answer.reason.clone()),
        other @ (Kind::UntilSettled | Kind::Yes | Kind::No | Kind::Send | Kind::Dismiss) => {
            return Err(Unfit::NotOffered(other));
        }
    })
}

/// What came of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ApprovalOutcome {
    /// The caller goes ahead.
    Approved,
    /// The user accepted a file change in their editor, which wrote it already: `content` is their own version, when
    /// they changed it.
    Applied {
        #[serde(skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        notes: Vec<Value>,
    },
    /// With why, or the user's notes on a file change, when they gave some.
    Denied {
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        notes: Vec<Value>,
    },
    /// No answer: it isn't a denial, and it isn't approved.
    NotAnswered { reason: String },
}

impl From<ReviewAnswer> for ApprovalOutcome {
    fn from(answer: ReviewAnswer) -> Self {
        match answer {
            ReviewAnswer::Accepted => ApprovalOutcome::Approved,
            ReviewAnswer::Applied { content, notes } => ApprovalOutcome::Applied { content, notes },
            ReviewAnswer::Rejected { notes } => ApprovalOutcome::Denied { reason: None, notes },
        }
    }
}

/// What `approve` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ApprovalResponse {
    Approval(ApprovalOutcome),
    /// The session ended before the user answered.
    Ended,
}

/// Asks `session`'s user, as long as it takes. Dropping the future (the caller stopped waiting) withdraws the question.
pub async fn serve(daemon: &Daemon, session: SessionKey, request: ApprovalRequest) -> ApprovalResponse {
    let Some(handle) = daemon.session(session) else {
        return ApprovalResponse::Ended;
    };
    // Wakes the session when the caller stops waiting, so it closes the question at once.
    let _wake = super::socket::WakeOnDrop(handle.tx.clone());
    let (reply, outcome) = tokio::sync::oneshot::channel();
    if handle.tx.send(SessionCmd::Approve { request, reply }).is_err() {
        return ApprovalResponse::Ended;
    }
    outcome
        .await
        .map_or(ApprovalResponse::Ended, ApprovalResponse::Approval)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::session::question::rpc::{Steps, every_option};

    fn request(changes: Value) -> ApprovalRequest {
        let mut request = json!({
            "title": "Run this command?", "asker": {"kind": "agent", "reason": "to publish"},
            "subject": {"kind": "command", "command": "git push origin main"}
        });
        for (key, value) in changes.as_object().unwrap() {
            request[key] = value.clone();
        }
        serde_json::from_value(request).unwrap()
    }

    fn files() -> ScopeFiles {
        ScopeFiles {
            project: "/w/.piton/config.local.toml".into(),
            global: "/g/config.toml".into(),
        }
    }

    fn read(request: &ApprovalRequest, answer: Value) -> Result<Answer, Unfit> {
        let question = request.question(Some(&files()));
        read_answer(request, &question.check(serde_json::from_value(answer).unwrap())?)
    }

    fn dialog(request: &ApprovalRequest) -> (String, Vec<String>) {
        let question = request.question(Some(&files()));
        let dialog = Steps::new(&question).dialog(&question, "d");
        (
            dialog["title"].as_str().unwrap().to_string(),
            serde_json::from_value(dialog["options"].clone()).unwrap(),
        )
    }

    /// The least a caller says: once, or deny with a reason.
    #[test]
    fn what_is_not_said_is_not_offered() {
        let request = request(json!({"allow": "Save"}));
        let (text, options) = dialog(&request);
        assert!(text.contains("git push origin main") && text.contains("Why: to publish"));
        assert_eq!(options[1..], ["Save", "Deny"]);
        assert_eq!(
            read(&request, json!({"answer": "once"})),
            Ok(Answer::Narrowest(Once(())))
        );
        assert_eq!(
            read(&request, json!({"answer": "deny", "reason": "later"})),
            Ok(Answer::Deny(Some("later".into())))
        );
        assert_eq!(
            read(&request, json!({"answer": "session"})),
            Err(Unfit::NotOffered(Kind::Session))
        );
    }

    /// Always: a rule per command, each to edit, saved together; one the extension couldn't read is refused.
    #[test]
    fn always_offers_a_rule_for_each_command() {
        let request = request(json!({
            "session": {"key": "k", "label": "Allow for this session"},
            "always": {"commands": ["git push origin main", "cargo test", "git push --tags", "git push origin x"]}
        }));
        let (text, options) = dialog(&request);
        assert!(
            text.contains("allow = [\"bash(git push *)\", \"bash(cargo test *)\"]` in /w/.piton/config.local.toml"),
            "{text}"
        );
        assert_eq!(options[2], "Allow for this session");
        let always = |first: &str| {
            json!({"answer": "always", "fields": {
                "rule0": first, "rule1": "bash(cargo *)", "scope": {"option": "global"}
            }})
        };
        assert_eq!(
            read(&request, always("bash(git *)")),
            Ok(Answer::Always(SavedRules {
                scope: PersistScope::Global,
                rules: vec![
                    PermissionRule::new("bash(git *)").unwrap(),
                    PermissionRule::new("bash(cargo *)").unwrap()
                ],
            }))
        );
        assert!(matches!(
            read(&request, always("mcp__github__x")),
            Err(Unfit::Invalid { field, .. }) if field == "rule0"
        ));
        assert_eq!(
            every_option(&request.question(Some(&files()))),
            [Kind::Once, Kind::Session, Kind::Deny],
            "always asks two rules, one after the other"
        );
    }

    #[test]
    fn too_many_rules_or_no_place_offers_no_always() {
        let commands: Vec<String> = (0..=MAX_RULES).map(|i| format!("tool{i} run")).collect();
        let many = request(json!({"always": {"commands": commands}}));
        assert!(many.question(Some(&files())).offers(Kind::Always).is_none());
        let one = request(json!({"always": {"rules": ["mcp(github, merge_pull_request)"]}}));
        assert!(one.question(Some(&files())).offers(Kind::Always).is_some());
        assert!(one.question(None).offers(Kind::Always).is_none());
    }

    /// A change is pi's file review, with a diff for the apps.
    #[test]
    fn a_change_is_a_file_review() {
        let request = request(json!({"title": "Edit a.rs?", "subject": {
            "kind": "change", "toolName": "edit",
            "toolInput": {"path": "/w/a.rs", "edits": [{"oldText": "a", "newText": "b"}]}
        }}));
        let review = request.review().unwrap();
        assert_eq!(review.prompt, "edit: /w/a.rs");
        assert_eq!(ReviewTitle::of_dialog(&review.dialog("d")), Some(review));
        assert!(matches!(
            request.question(None).subject,
            Some(Subject::Changes { files }) if files.len() == 1 && files[0].path == "/w/a.rs"
        ));
    }

    #[test]
    fn requests_parse_strictly() {
        let parse = |value: Value| serde_json::from_value::<ApprovalRequest>(value);
        let base = json!({"title": "t", "asker": {"kind": "extension"}, "subject": {"kind": "text", "text": "x"}});
        assert!(parse(base.clone()).is_ok());
        for (key, value) in [
            ("extra", json!(1)),
            ("asker", json!({"kind": "piton"})),
            ("subject", json!({"kind": "change", "toolName": "rm", "toolInput": {}})),
            ("always", json!({"everything": []})),
        ] {
            let mut bad = base.clone();
            bad[key] = value;
            assert!(parse(bad).is_err(), "{key}");
        }
    }
}
