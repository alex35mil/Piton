//! A client's answer to a question, checked against it: an answer the question doesn't offer, or a value a field doesn't
//! take, is refused with why ([`Unfit`]), and the question stays open. What's left ([`Checked`]) is what the question's
//! kind reads.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{Class, Field, Input, Offer, Picked, Question, Subject, visible};

/// Which answer it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Once,
    UntilSettled,
    Session,
    Always,
    Deny,
    Yes,
    No,
    Send,
    Dismiss,
}

impl Kind {
    /// Whether it takes what the fields hold: a no needs none of it.
    pub(super) fn takes_fields(self) -> bool {
        match self {
            Kind::Once | Kind::UntilSettled | Kind::Session | Kind::Always | Kind::Yes | Kind::Send => true,
            Kind::Deny | Kind::No | Kind::Dismiss => false,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Once => "once",
            Kind::UntilSettled => "until_settled",
            Kind::Session => "session",
            Kind::Always => "always",
            Kind::Deny => "deny",
            Kind::Yes => "yes",
            Kind::No => "no",
            Kind::Send => "send",
            Kind::Dismiss => "dismiss",
        }
    }
}

/// An answer as a client sends it (`session.answer`): the answer, every field it shows by id, and why, for a denial.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub answer: Kind,
    #[serde(default)]
    pub fields: BTreeMap<String, Given>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// A field's value. The JSON's shape says which: a string, a list of option ids, `{"option"}` or `{"own"}`, or an object
/// of those by setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Given {
    Text(String),
    Chosen(Vec<String>),
    Picked(Picked),
    Settings(BTreeMap<String, Picked>),
}

/// An answer that fits its question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub answer: Kind,
    fields: BTreeMap<String, Given>,
    /// Why the user denied it, when they said.
    pub reason: Option<String>,
}

/// Why an answer doesn't fit its question.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unfit {
    #[error("this question doesn't offer `{}`", .0.name())]
    NotOffered(Kind),
    #[error("`{0}` has no value")]
    Missing(String),
    #[error("this question has no field `{0}`")]
    UnknownField(String),
    #[error("`{0}` can't have that value")]
    NotAValue(String),
    #[error("`{field}`: {why}")]
    Invalid { field: String, why: String },
    #[error("this question takes no reason")]
    NoReason,
}

impl Question {
    /// What a plain yes gives, from where the question can't be filled in (a notification): its first answer, with what
    /// its fields open with. None when a yes isn't enough, or would save something.
    pub fn plain_yes(&self) -> Option<Answer> {
        let answer = self.answers.first()?.answer.kind();
        let applies = match (self.class, answer) {
            (Class::Approval, Kind::Once | Kind::UntilSettled | Kind::Session) => true,
            (Class::Approval, Kind::Always | Kind::Deny | Kind::Yes | Kind::No | Kind::Send | Kind::Dismiss) => false,
            // The one exception: pi's own `confirm`. Its file review says yes too, but its change has to be seen.
            (Class::Input, Kind::Yes) => match &self.subject {
                Some(Subject::Changes { .. }) => false,
                Some(
                    Subject::Command { .. }
                    | Subject::Host { .. }
                    | Subject::ToolCall { .. }
                    | Subject::Preview { .. }
                    | Subject::Text { .. },
                )
                | None => true,
            },
            (
                Class::Input,
                Kind::Once
                | Kind::UntilSettled
                | Kind::Session
                | Kind::Always
                | Kind::Deny
                | Kind::No
                | Kind::Send
                | Kind::Dismiss,
            )
            | (Class::Notice, _) => false,
        };
        if !applies {
            return None;
        }
        let mut fields = BTreeMap::new();
        // Each round opens the fields the last one's options reveal.
        loop {
            let opened: Vec<(String, Given)> = visible(&self.fields, &fields)
                .into_iter()
                .filter(|field| !fields.contains_key(&field.id))
                .filter_map(|field| Some((field.id.clone(), field.opens_with()?)))
                .collect();
            if opened.is_empty() {
                break;
            }
            fields.extend(opened);
        }
        let yes = Answer {
            answer,
            fields,
            reason: None,
        };
        self.check(yes.clone()).is_ok().then_some(yes)
    }

    /// `answer`, when it fits: one the question offers, with a value for exactly the fields that show.
    pub fn check(&self, answer: Answer) -> Result<Checked, Unfit> {
        let offered = self.offers(answer.answer).ok_or(Unfit::NotOffered(answer.answer))?;
        let reason = answer
            .reason
            .map(|reason| reason.trim().to_string())
            .filter(|reason| !reason.is_empty());
        let (own, takes_reason): (&[Field], bool) = match &offered.answer {
            Offer::Always { fields } => (fields, false),
            Offer::Deny { reason } => (&[], *reason),
            Offer::Once { .. }
            | Offer::UntilSettled
            | Offer::Session
            | Offer::Yes
            | Offer::No
            | Offer::Send
            | Offer::Dismiss => (&[], false),
        };
        if reason.is_some() && !takes_reason {
            return Err(Unfit::NoReason);
        }
        let mut shown = BTreeSet::new();
        if answer.answer.takes_fields() {
            let fields = visible(&self.fields, &answer.fields);
            for field in fields.into_iter().chain(visible(own, &answer.fields)) {
                let given = answer
                    .fields
                    .get(&field.id)
                    .ok_or_else(|| Unfit::Missing(field.id.clone()))?;
                field.check(given)?;
                shown.insert(field.id.as_str());
            }
        }
        if let Some(unknown) = answer.fields.keys().find(|id| !shown.contains(id.as_str())) {
            return Err(Unfit::UnknownField(unknown.clone()));
        }
        Ok(Checked {
            answer: answer.answer,
            fields: answer.fields,
            reason,
        })
    }
}

impl Field {
    fn check(&self, given: &Given) -> Result<(), Unfit> {
        let fits = |fits: bool| match fits {
            true => Ok(()),
            false => Err(Unfit::NotAValue(self.id.clone())),
        };
        match (&self.input, given) {
            (Input::Choice(choice), Given::Picked(picked)) => fits(choice.takes(picked)),
            (Input::Choices { options, .. }, Given::Chosen(chosen)) => {
                let distinct: BTreeSet<&String> = chosen.iter().collect();
                let known = chosen.iter().all(|id| options.iter().any(|option| option.id == *id));
                fits(known && distinct.len() == chosen.len())
            }
            (Input::Text(text), Given::Text(value)) => match text.required && value.trim().is_empty() {
                true => Err(Unfit::Missing(self.id.clone())),
                false => Ok(()),
            },
            (Input::Settings { settings }, Given::Settings(values)) => {
                for setting in settings {
                    let picked = values
                        .get(&setting.id)
                        .ok_or_else(|| Unfit::Missing(setting.id.clone()))?;
                    if !setting.choice.takes(picked) {
                        return Err(Unfit::NotAValue(setting.id.clone()));
                    }
                }
                match values.keys().find(|id| !settings.iter().any(|s| s.id == **id)) {
                    Some(unknown) => Err(Unfit::UnknownField(unknown.clone())),
                    None => Ok(()),
                }
            }
            (
                Input::Choice(_) | Input::Choices { .. } | Input::Text(_) | Input::Settings { .. },
                Given::Picked(_) | Given::Chosen(_) | Given::Text(_) | Given::Settings(_),
            ) => fits(false),
        }
    }
}

impl super::Choice {
    pub fn takes(&self, picked: &Picked) -> bool {
        match picked {
            Picked::Option(id) => self.options.iter().any(|option| option.id == *id),
            Picked::Own(text) => self.own && !text.trim().is_empty(),
        }
    }
}

impl Checked {
    /// The value of every field that showed, by its id.
    pub fn fields(&self) -> &BTreeMap<String, Given> {
        &self.fields
    }

    /// The option that choice `field` has.
    pub fn option(&self, field: &str) -> Result<&str, Unfit> {
        match self.fields.get(field) {
            Some(Given::Picked(Picked::Option(id))) => Ok(id),
            Some(Given::Picked(Picked::Own(_)) | Given::Chosen(_) | Given::Text(_) | Given::Settings(_)) => {
                Err(Unfit::NotAValue(field.into()))
            }
            None => Err(Unfit::Missing(field.into())),
        }
    }

    /// Text field `field`'s value.
    pub fn text(&self, field: &str) -> Result<&str, Unfit> {
        match self.fields.get(field) {
            Some(Given::Text(text)) => Ok(text),
            Some(Given::Picked(_) | Given::Chosen(_) | Given::Settings(_)) => Err(Unfit::NotAValue(field.into())),
            None => Err(Unfit::Missing(field.into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn question(value: Value) -> Question {
        serde_json::from_value(value).unwrap()
    }

    fn check(question: &Question, answer: Value) -> Result<Checked, Unfit> {
        question.check(serde_json::from_value(answer).unwrap())
    }

    /// Every kind of field, one of them revealed by an option.
    fn form() -> Question {
        question(json!({
            "class": "input", "title": "Use this setup?", "asker": {"kind": "agent"},
            "fields": [
                {"id": "project", "kind": "choice", "own": true, "options": [
                    {"id": "new", "label": "New", "reveals": {"fields": [
                        {"id": "visible", "kind": "choice", "options": [{"id": "all", "label": "Everyone"}]}
                    ]}},
                    {"id": "old", "label": "Roadmap"}
                ]},
                {"id": "labels", "kind": "choices", "options": [{"id": "a", "label": "A"}, {"id": "b", "label": "B"}]},
                {"id": "name", "kind": "text", "required": true},
                {"id": "statuses", "kind": "settings", "settings": [
                    {"id": "done", "label": "Done", "options": [{"id": "d", "label": "Done"}], "chosen": {"option": "d"}}
                ]}
            ],
            "answers": [{"answer": "send", "label": "Continue"}, {"answer": "dismiss", "label": "Later"}]
        }))
    }

    /// The form filled in, with `changes` over it (null leaves a field out).
    fn with(changes: Value) -> Value {
        let mut fields = json!({
            "project": {"option": "old"}, "labels": ["b"], "name": "x", "statuses": {"done": {"option": "d"}}
        });
        let map = fields.as_object_mut().unwrap();
        for (key, value) in changes.as_object().unwrap() {
            if value.is_null() {
                map.remove(key);
            } else {
                map.insert(key.clone(), value.clone());
            }
        }
        json!({"answer": "send", "fields": fields})
    }

    #[test]
    fn a_filled_in_form_fits() {
        let checked = check(&form(), with(json!({}))).unwrap();
        assert_eq!(checked.option("project"), Ok("old"));
        assert_eq!(checked.text("name"), Ok("x"));
        assert!(check(&form(), with(json!({"project": {"own": "Mine"}}))).is_ok());
        assert!(check(&form(), with(json!({"labels": []}))).is_ok());
    }

    #[test]
    fn values_that_do_not_fit_are_refused() {
        let missing = |id: &str| Unfit::Missing(id.into());
        let bad = |id: &str| Unfit::NotAValue(id.into());
        for (changes, why) in [
            (json!({"name": null}), missing("name")),
            (json!({"name": "  "}), missing("name")),
            (json!({"name": ["a"]}), bad("name")),
            (json!({"project": {"option": "gone"}}), bad("project")),
            (json!({"project": {"own": " "}}), bad("project")),
            (json!({"labels": ["c"]}), bad("labels")),
            (json!({"labels": ["a", "a"]}), bad("labels")),
            (json!({"statuses": {}}), missing("done")),
            (json!({"statuses": {"done": {"own": "x"}}}), bad("done")),
            (json!({"extra": "x"}), Unfit::UnknownField("extra".into())),
        ] {
            assert_eq!(check(&form(), with(changes.clone())), Err(why), "{changes}");
        }
    }

    /// A revealed field is asked for only while its option is chosen.
    #[test]
    fn revealed_fields_count_while_they_show() {
        let new = |visible: Value| with(json!({"project": {"option": "new"}, "visible": visible}));
        assert!(check(&form(), new(json!({"option": "all"}))).is_ok());
        assert_eq!(check(&form(), new(Value::Null)), Err(Unfit::Missing("visible".into())));
        assert_eq!(
            check(&form(), with(json!({"visible": {"option": "all"}}))),
            Err(Unfit::UnknownField("visible".into()))
        );
    }

    #[test]
    fn only_offered_answers_and_a_reason_where_one_is_taken() {
        assert_eq!(
            check(&form(), json!({"answer": "once"})),
            Err(Unfit::NotOffered(Kind::Once))
        );
        assert!(check(&form(), json!({"answer": "dismiss"})).is_ok(), "needs no fields");
        assert_eq!(
            check(&form(), json!({"answer": "dismiss", "reason": "no"})),
            Err(Unfit::NoReason)
        );
        let approval = |reason: bool| {
            question(json!({
                "class": "approval", "title": "Run?", "asker": {"kind": "piton"},
                "answers": [{"answer": "once", "label": "Allow once"}, {"answer": "deny", "label": "Deny", "reason": reason}]
            }))
        };
        let denied = check(&approval(true), json!({"answer": "deny", "reason": " later "})).unwrap();
        assert_eq!(denied.reason.as_deref(), Some("later"));
        let silent = check(&approval(false), json!({"answer": "deny", "reason": "  "})).unwrap();
        assert_eq!(silent.reason, None, "an empty one is none");
        assert_eq!(
            check(&approval(false), json!({"answer": "deny", "reason": "later"})),
            Err(Unfit::NoReason)
        );
        assert!(serde_json::from_value::<Answer>(json!({"answer": "once", "extra": 1})).is_err());
    }

    /// The first answer as the question was asked; none that saves, or that needs something only the user can say.
    #[test]
    fn a_plain_yes_is_an_approvals_first_answer_as_it_was_asked() {
        let asks = |class: &str, first: &str, more: Value| {
            let mut asked = json!({"class": class, "title": "Go?", "asker": {"kind": "piton"},
                "answers": [{"answer": first, "label": "Go", "fields": []}, {"answer": "deny", "label": "Deny"}]});
            asked.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            question(asked)
        };
        let kind = |asked: Question| asked.plain_yes().map(|yes| yes.answer);
        assert_eq!(kind(asks("approval", "once", json!({}))), Some(Kind::Once));
        assert_eq!(kind(asks("approval", "session", json!({}))), Some(Kind::Session));
        assert_eq!(kind(asks("approval", "always", json!({}))), None, "it would be saved");
        assert_eq!(kind(asks("notice", "until_settled", json!({}))), None);
        assert_eq!(kind(form()), None);
        assert_eq!(kind(asks("input", "yes", json!({}))), Some(Kind::Yes), "pi's confirm");
        let review = json!({"subject": {"kind": "changes", "files": [{"path": "/a"}]}});
        assert_eq!(kind(asks("input", "yes", review.clone())), None, "pi's file review");
        assert_eq!(kind(asks("approval", "once", review)), Some(Kind::Once));

        let choice = |chosen: Value| {
            json!({"fields": [{"id": "where", "kind": "choice", "chosen": chosen, "options": [
                {"id": "sandbox", "label": "Sandbox"},
                {"id": "host", "label": "Host", "reveals": {"fields": [{"id": "why", "kind": "text", "value": "x"}]}}
            ]}]})
        };
        let yes = asks("approval", "once", choice(json!({"option": "host"})))
            .plain_yes()
            .unwrap();
        assert_eq!(yes.fields["where"], Given::Picked(Picked::Option("host".into())));
        assert_eq!(
            yes.fields["why"],
            Given::Text("x".into()),
            "what the option reveals too"
        );
        assert_eq!(
            kind(asks("approval", "once", choice(Value::Null))),
            None,
            "the user has to choose"
        );
    }
}
