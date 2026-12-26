//! A form the agent (the pi package's `ask` tool) or other code in pi's process asks the user to fill in (`form` on
//! `agent.sock`), and its typed answer. It becomes an input question: it never times out, and it approves nothing. The
//! daemon sets its class and its two answers, so a form can't pose as an approval.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::{
    daemon::Daemon,
    session::{
        SessionCmd, SessionKey,
        question::{
            Asker, Choosable, Class, Detail, Field, Input, Note, Offer, Owner, Question, Subject,
            answer::{Checked, Given, Kind, Unfit},
        },
    },
};

/// The request on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormRequest {
    pub owner: Owner,
    pub form: Form,
}

/// What's asked: a question's own parts, without what the daemon decides.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Form {
    /// One line.
    pub title: String,
    pub asker: FormAsker,
    /// Why it's asked, or what the user should know to answer.
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub subject: Option<Subject>,
    #[serde(default)]
    pub notes: Vec<Note>,
    #[serde(default)]
    pub details: Vec<Detail>,
    /// A web page to open.
    #[serde(default)]
    pub link: Option<String>,
    #[serde(default)]
    pub fields: Vec<Field>,
    /// What the answer that sends the fields is called.
    #[serde(default = "send_label")]
    pub send: String,
    /// What the answer that gives none is called.
    #[serde(default = "dismiss_label")]
    pub dismiss: String,
}

fn send_label() -> String {
    "Send".into()
}

fn dismiss_label() -> String {
    "Skip".into()
}

/// Who asks: never Piton itself, which pi's process can't speak for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormAsker {
    Agent,
    Extension,
}

/// Why a form isn't shown.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FormError {
    #[error("the question needs one line of text")]
    Title,
    #[error("`{0}` isn't an http:// or https:// address")]
    Link(String),
    #[error("two fields have the id `{0}`")]
    RepeatedField(String),
    #[error("`{field}` has `{name}` twice")]
    RepeatedOption { field: String, name: String },
    #[error("`{0}` has nothing to choose from")]
    NoOptions(String),
    #[error("what's chosen in `{0}` isn't one of its options")]
    Chosen(String),
}

impl Form {
    /// Whether every client can show it and the user can answer it.
    fn check(&self) -> Result<(), FormError> {
        if self.title.trim().is_empty() || self.title.contains('\n') {
            return Err(FormError::Title);
        }
        if let Some(link) = &self.link
            && (!(link.starts_with("https://") || link.starts_with("http://")) || link.contains(char::is_whitespace))
        {
            return Err(FormError::Link(link.clone()));
        }
        check_fields(&self.fields, &mut BTreeSet::new())
    }

    fn question(&self) -> Question {
        let reason = self.reason.clone();
        Question {
            class: Class::Input,
            title: self.title.trim().into(),
            asker: match self.asker {
                FormAsker::Agent => Asker::Agent { reason },
                FormAsker::Extension => Asker::Extension { reason },
            },
            subject: self.subject.clone(),
            notes: self.notes.clone(),
            details: self.details.clone(),
            link: self.link.clone(),
            fields: self.fields.clone(),
            answers: vec![Offer::Send.labeled(&self.send), Offer::Dismiss.labeled(&self.dismiss)],
        }
    }
}

/// Checks `fields` and every one their options reveal. `ids` are the ones seen so far: an id is unique in the form.
fn check_fields<'a>(fields: &'a [Field], ids: &mut BTreeSet<&'a str>) -> Result<(), FormError> {
    for field in fields {
        if !ids.insert(&field.id) {
            return Err(FormError::RepeatedField(field.id.clone()));
        }
        let chosen = |fits: bool| match fits {
            true => Ok(()),
            false => Err(FormError::Chosen(field.id.clone())),
        };
        match &field.input {
            Input::Choice(choice) => {
                check_options(field, &choice.options, choice.own, ids)?;
                chosen(choice.chosen.as_ref().is_none_or(|picked| choice.takes(picked)))?;
            }
            Input::Choices { options, chosen: on } => {
                check_options(field, options, false, ids)?;
                chosen(on.iter().all(|id| options.iter().any(|option| option.id == *id)))?;
            }
            Input::Text(_) => {}
            Input::Settings { settings } => {
                distinct(field, settings.iter().map(|setting| &setting.id))?;
                distinct(field, settings.iter().map(|setting| &setting.label))?;
                for setting in settings {
                    let choice = &setting.choice;
                    check_options(field, &choice.options, choice.own, ids)?;
                    chosen(choice.chosen.as_ref().is_none_or(|picked| choice.takes(picked)))?;
                }
            }
        }
    }
    Ok(())
}

/// pi's dialogs tell options apart by their labels, so two can't share one.
fn check_options<'a>(
    field: &Field,
    options: &'a [Choosable],
    own: bool,
    ids: &mut BTreeSet<&'a str>,
) -> Result<(), FormError> {
    if options.is_empty() && !own {
        return Err(FormError::NoOptions(field.id.clone()));
    }
    distinct(field, options.iter().map(|option| &option.id))?;
    distinct(field, options.iter().map(|option| &option.label))?;
    options
        .iter()
        .try_for_each(|option| check_fields(&option.reveals.fields, ids))
}

fn distinct<'a>(field: &Field, names: impl Iterator<Item = &'a String>) -> Result<(), FormError> {
    let mut seen = BTreeSet::new();
    for name in names {
        if !seen.insert(name) {
            return Err(FormError::RepeatedOption {
                field: field.id.clone(),
                name: name.clone(),
            });
        }
    }
    Ok(())
}

/// The user's answer to a form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormAnswer {
    /// Every field that showed, by its id.
    Filled(BTreeMap<String, Given>),
    Skipped,
}

/// The form in the session's queue. Dropping it closes its reply: it closed unanswered.
#[derive(Debug)]
pub struct Asked {
    form: Form,
    reply: oneshot::Sender<FormAnswer>,
}

impl Asked {
    /// `form` to ask, and where its answer comes; refused when it can't be shown or answered.
    pub fn new(form: Form) -> Result<(Self, oneshot::Receiver<FormAnswer>), FormError> {
        form.check()?;
        let (reply, answer) = oneshot::channel();
        Ok((Self { form, reply }, answer))
    }

    pub fn question(&self) -> Question {
        self.form.question()
    }

    pub fn abandoned(&self) -> bool {
        self.reply.is_closed()
    }

    /// The user's answer goes to the asker.
    pub fn answer(self, answer: FormAnswer) {
        let _ = self.reply.send(answer);
    }
}

/// The user's answer to a form's question.
pub fn read_answer(answer: &Checked) -> Result<FormAnswer, Unfit> {
    match answer.answer {
        Kind::Send => Ok(FormAnswer::Filled(answer.fields().clone())),
        Kind::Dismiss => Ok(FormAnswer::Skipped),
        other
        @ (Kind::Once | Kind::UntilSettled | Kind::Session | Kind::Always | Kind::Deny | Kind::Yes | Kind::No) => {
            Err(Unfit::NotOffered(other))
        }
    }
}

/// What the asker gets back, one line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FormResponse {
    Answered {
        fields: BTreeMap<String, Given>,
    },
    /// The user chose not to answer.
    Skipped,
    /// It closed unanswered: its run was cancelled or ended, or the session did.
    Closed,
    /// It wasn't shown. Not `refused`, which is the channel's own refusal of a request it didn't handle.
    FormRefused {
        message: String,
    },
}

/// Asks `session`'s user. Dropping the future (the asker stopped waiting) withdraws the form.
pub async fn serve(daemon: &Daemon, session: SessionKey, request: FormRequest) -> FormResponse {
    let (asked, answer) = match Asked::new(request.form) {
        Ok(asked) => asked,
        Err(e) => return FormResponse::FormRefused { message: e.to_string() },
    };
    let Some(handle) = daemon.session(session) else {
        return FormResponse::Closed;
    };
    let owner = request.owner;
    if handle.tx.send(SessionCmd::Form { asked, owner }).is_err() {
        return FormResponse::Closed;
    }
    // Wakes the session when the asker stops waiting, so the form leaves every client at once.
    let _wake = super::socket::WakeOnDrop(handle.tx.clone());
    match answer.await {
        Ok(FormAnswer::Filled(fields)) => FormResponse::Answered { fields },
        Ok(FormAnswer::Skipped) => FormResponse::Skipped,
        Err(_) => FormResponse::Closed,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn form(value: Value) -> Form {
        serde_json::from_value(value).unwrap()
    }

    fn with(changes: Value) -> Form {
        let mut value = json!({"title": "Which first?", "asker": "agent", "fields": [
            {"id": "task", "kind": "choice", "own": true, "options": [{"id": "a", "label": "Parser"}, {"id": "b", "label": "CLI"}]}
        ]});
        for (key, change) in changes.as_object().unwrap() {
            value[key] = change.clone();
        }
        form(value)
    }

    /// Whatever a form says, it's an input question with a way to send it and a way out.
    #[test]
    fn a_form_is_an_input_question_and_its_answer_reads_back() {
        let form = with(json!({"reason": "All are unblocked.", "link": "http://127.0.0.1:9/x", "dismiss": "Later"}));
        let (asked, mut answer) = Asked::new(form).unwrap();
        let question = asked.question();
        assert_eq!(question.class, Class::Input);
        assert_eq!(question.asker.reason(), Some("All are unblocked."));
        let labels: Vec<&str> = question.answers.iter().map(|offered| offered.label.as_str()).collect();
        assert_eq!(labels, ["Send", "Later"]);
        let read = |answer: Value| read_answer(&question.check(serde_json::from_value(answer).unwrap())?);
        assert_eq!(read(json!({"answer": "dismiss"})), Ok(FormAnswer::Skipped));
        assert_eq!(read(json!({"answer": "once"})), Err(Unfit::NotOffered(Kind::Once)));
        let filled = read(json!({"answer": "send", "fields": {"task": {"own": "Docs"}}})).unwrap();
        asked.answer(filled);
        let FormAnswer::Filled(fields) = answer.try_recv().unwrap() else {
            panic!("filled in")
        };
        assert_eq!(
            serde_json::to_value(FormResponse::Answered { fields }).unwrap(),
            json!({"type": "answered", "fields": {"task": {"own": "Docs"}}})
        );
    }

    #[test]
    fn a_form_that_cannot_be_shown_or_answered_is_refused() {
        let choice = |more: Value| {
            let mut field = json!({"id": "f", "kind": "choice", "options": [{"id": "a", "label": "A"}]});
            for (key, value) in more.as_object().unwrap() {
                field[key] = value.clone();
            }
            field
        };
        let twice = |name: &str| FormError::RepeatedOption {
            field: "f".into(),
            name: name.into(),
        };
        let same_label = json!([{"id": "a", "label": "A"}, {"id": "b", "label": "A"}]);
        let row = |id: &str, chosen: &str| json!({"id": id, "label": "Row", "options": [{"id": "a", "label": "A"}], "chosen": {"option": chosen}});
        let settings = |rows: Value| json!([{"id": "f", "kind": "settings", "settings": rows}]);
        let reveals_itself = json!([{"id": "a", "label": "A", "reveals": {"fields": [{"id": "f", "kind": "text"}]}}]);
        for (changes, why) in [
            (json!({"title": " "}), FormError::Title),
            (json!({"title": "a\nb"}), FormError::Title),
            (
                json!({"link": "file:///etc/passwd"}),
                FormError::Link("file:///etc/passwd".into()),
            ),
            (
                json!({"fields": [choice(json!({})), choice(json!({}))]}),
                FormError::RepeatedField("f".into()),
            ),
            (
                json!({"fields": [choice(json!({"options": reveals_itself}))]}),
                FormError::RepeatedField("f".into()),
            ),
            (json!({"fields": [choice(json!({"options": same_label}))]}), twice("A")),
            (
                json!({"fields": [choice(json!({"options": []}))]}),
                FormError::NoOptions("f".into()),
            ),
            (
                json!({"fields": [choice(json!({"chosen": {"option": "z"}}))]}),
                FormError::Chosen("f".into()),
            ),
            (
                json!({"fields": [choice(json!({"kind": "choices", "chosen": ["z"]}))]}),
                FormError::Chosen("f".into()),
            ),
            (
                json!({"fields": settings(json!([row("x", "a"), row("y", "a")]))}),
                twice("Row"),
            ),
            (
                json!({"fields": settings(json!([row("x", "z")]))}),
                FormError::Chosen("f".into()),
            ),
        ] {
            assert_eq!(Asked::new(with(changes.clone())).err(), Some(why), "{changes}");
        }
        assert!(
            Asked::new(with(json!({"fields": []}))).is_ok(),
            "one that only goes on, or not"
        );
    }

    /// pi's process can't speak for Piton, nor set what the daemon decides.
    #[test]
    fn a_form_says_only_what_is_its_own() {
        for bad in [
            json!({"title": "x", "asker": "piton"}),
            json!({"title": "x", "asker": "agent", "class": "approval"}),
            json!({"title": "x", "asker": "agent", "answers": [{"answer": "once", "label": "Allow"}]}),
        ] {
            assert!(serde_json::from_value::<Form>(bad.clone()).is_err(), "{bad}");
        }
    }
}
