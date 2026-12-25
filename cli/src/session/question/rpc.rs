//! A question as pi's dialogs (`extension_ui_request`), for `rpc` clients (`piton attach`, so pi.nvim). pi's dialogs hold
//! one thing each, so a question is asked in steps, and what they come to is the same [`Answer`] a `view` client sends.
//!
//! - **An approval or a notice** is a `select` of its answers. The first option decides nothing (clients highlight it, and
//!   pi's `select` has no unselected state), so Enter alone never answers. A choice that's part of the question (where a
//!   command runs) is an option that switches it and shows the question again. "Always" is an option for each place it
//!   can be saved in, and asks its text after. A denial that takes a reason asks for it after.
//! - **An input question** asks its fields one after another, then it's answered.
//!
//! Dismissing any step says no, without a reason.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use super::{
    Choice, Choosable, Class, DetailRole, EntryPart, Field, Input, Offer, Picked, Question, Reveals, Saves,
    answer::{Answer, Given, Kind},
    visible,
};

/// The first option of an approval or a notice: choosing it shows the question again.
pub const CHOOSE_BELOW: &str = "Choose an answer below";
const DONE: &str = "Done";
const OWN: &str = "Something else…";
/// What the reason's `input` asks (`session/task/asking.rs` is what a denial does).
const WHY: &str = "Why not? The agent gets your reason and goes on. Leave it empty to stop the run.";

/// How many lines of context a dialog lists: pi's `select` can't fold. What a yes approves is always whole.
const LISTED: usize = 10;

/// How far a question got: what's filled in, and what its dialog asks now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Steps {
    values: BTreeMap<String, Given>,
    /// The fields asked already.
    asked: BTreeSet<String>,
    /// The answer chosen, while its own fields are asked.
    answer: Option<Kind>,
    step: Step,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    /// Which answer.
    Answers,
    /// A field's value; a [`Input::Settings`]'s rows.
    Field(String),
    /// One setting's option.
    Setting { field: String, setting: String },
    /// The user's own answer, for a field or one of its settings.
    Own { field: String, setting: Option<String> },
    /// Why the user denies it.
    Reason,
}

/// What a client's answer to a step's dialog comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// Another step, or this one again: a new dialog.
    Ask(Steps),
    Answered(Answer),
}

/// What an option of the answers' dialog does.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Act {
    AskAgain,
    Answer(Kind),
    /// An answer, with one of its choices made.
    AnswerWith {
        kind: Kind,
        field: String,
        option: String,
    },
    /// Another option for one of the question's choices.
    Switch {
        field: String,
        option: String,
    },
}

impl Steps {
    /// The first step of `question`.
    pub fn new(question: &Question) -> Self {
        let steps = Self {
            values: BTreeMap::new(),
            asked: BTreeSet::new(),
            answer: None,
            step: Step::Answers,
        };
        match steps.clone().advance(question) {
            Next::Ask(first) => first,
            // Nothing to ask: its answers are shown all the same.
            Next::Answered(_) => steps,
        }
    }

    /// The fields the user sees: the question's, then the chosen answer's.
    fn fields<'a>(&self, question: &'a Question) -> Vec<&'a Field> {
        let mut fields = visible(&question.fields, &self.values);
        if let Some(kind) = self.answer {
            fields.extend(visible(answer_fields(question, kind), &self.values));
        }
        fields
    }

    /// Gives every field that shows what it opens with, the ones those reveal included.
    fn fill(&mut self, question: &Question) {
        loop {
            let opened: Vec<(String, Given)> = self
                .fields(question)
                .into_iter()
                .filter(|field| !self.values.contains_key(&field.id))
                .filter_map(|field| Some((field.id.clone(), opens_with(field)?)))
                .collect();
            if opened.is_empty() {
                return;
            }
            self.values.extend(opened);
        }
    }

    /// The next thing to ask, or the answer when nothing is left.
    fn advance(mut self, question: &Question) -> Next {
        self.fill(question);
        let unasked = self
            .fields(question)
            .into_iter()
            .find(|field| !self.asked.contains(&field.id) && !switched(question, field))
            .map(|field| field.id.clone());
        if let Some(field) = unasked {
            self.step = Step::Field(field);
            return Next::Ask(self);
        }
        // A form that was filled in is sent; everything else has its answers to choose from.
        let sends = !question.fields.is_empty() && question.offers(Kind::Send).is_some();
        match self.answer.or(sends.then_some(Kind::Send)) {
            Some(kind) => {
                self.answer = Some(kind);
                Next::Answered(self.answered(question, kind))
            }
            None => {
                self.step = Step::Answers;
                Next::Ask(self)
            }
        }
    }

    /// The answer with the values that show, as a `view` client sends it.
    fn answered(&self, question: &Question, answer: Kind) -> Answer {
        let shown: BTreeSet<&str> = self.fields(question).iter().map(|field| field.id.as_str()).collect();
        Answer {
            answer,
            fields: self
                .values
                .iter()
                .filter(|(id, _)| shown.contains(id.as_str()))
                .map(|(id, given)| (id.clone(), given.clone()))
                .collect(),
            reason: None,
        }
    }

    /// This step's dialog, in pi's format.
    pub fn dialog(&self, question: &Question, id: &str) -> Value {
        let ask = self.ask(question);
        let mut title = self.text(question);
        if !ask.label.is_empty() {
            title.push_str(&format!("\n\n{}", ask.label));
        }
        if !ask.about.is_empty() {
            title.push_str(&format!("\n\n{}", ask.about.join("\n")));
        }
        let mut record = json!({"type": "extension_ui_request", "id": id, "title": title});
        match ask.input {
            Asked::Select(options) => {
                record["method"] = json!("select");
                record["options"] = json!(options);
            }
            Asked::Text {
                value,
                placeholder,
                multiline,
            } => {
                record["method"] = json!(if multiline { "editor" } else { "input" });
                record["prefill"] = json!(value);
                if let Some(placeholder) = placeholder {
                    record["placeholder"] = json!(placeholder);
                }
            }
        }
        record
    }

    /// A client's `extension_ui_response` to this step's dialog. One it doesn't offer says no, as a dismissal does.
    pub fn respond(mut self, question: &Question, response: &Map<String, Value>) -> Next {
        let no = Next::Answered(declined(question));
        let Some(value) = response.get("value").and_then(Value::as_str) else {
            return no;
        };
        match self.step.clone() {
            Step::Answers => {
                let act = answer_options(question, &self.values)
                    .into_iter()
                    .find(|(label, _)| label == value)
                    .map(|(_, act)| act);
                match act {
                    None => no,
                    Some(Act::AskAgain) => Next::Ask(self),
                    Some(Act::Answer(kind)) if takes_reason(question, kind) => {
                        self.answer = Some(kind);
                        self.step = Step::Reason;
                        Next::Ask(self)
                    }
                    // A no takes nothing of what's filled in.
                    Some(Act::Answer(kind)) if !kind.takes_fields() => Next::Answered(Answer {
                        answer: kind,
                        fields: BTreeMap::new(),
                        reason: None,
                    }),
                    Some(Act::Answer(kind)) => {
                        self.answer = Some(kind);
                        self.advance(question)
                    }
                    Some(Act::AnswerWith { kind, field, option }) => {
                        self.answer = Some(kind);
                        self.asked.insert(field.clone());
                        self.values.insert(field, Given::Picked(Picked::Option(option)));
                        self.advance(question)
                    }
                    Some(Act::Switch { field, option }) => {
                        self.values.insert(field, Given::Picked(Picked::Option(option)));
                        self.advance(question)
                    }
                }
            }
            Step::Field(id) => {
                let Some(field) = self.field(question, &id) else {
                    return no;
                };
                match &field.input {
                    Input::Choice(choice) => match choice.answered(value) {
                        Some(Some(picked)) => {
                            self.values.insert(id.clone(), Given::Picked(picked));
                            self.asked.insert(id);
                            self.advance(question)
                        }
                        Some(None) => {
                            self.step = Step::Own {
                                field: id,
                                setting: None,
                            };
                            Next::Ask(self)
                        }
                        None => no,
                    },
                    Input::Choices { options, .. } => {
                        let mut chosen = match self.values.get(&id) {
                            Some(Given::Chosen(chosen)) => chosen.clone(),
                            Some(Given::Picked(_) | Given::Text(_) | Given::Settings(_)) | None => Vec::new(),
                        };
                        if value == DONE {
                            self.asked.insert(id);
                            return self.advance(question);
                        }
                        let toggled = options
                            .iter()
                            .find(|option| checked_label(&option.label, chosen.contains(&option.id)) == value);
                        let Some(option) = toggled else { return no };
                        match chosen.iter().position(|chosen| *chosen == option.id) {
                            Some(at) => {
                                chosen.remove(at);
                            }
                            None => chosen.push(option.id.clone()),
                        }
                        self.values.insert(id, Given::Chosen(chosen));
                        Next::Ask(self)
                    }
                    Input::Text(text) => {
                        // An empty one that's needed is asked again.
                        if text.required && value.trim().is_empty() {
                            return Next::Ask(self);
                        }
                        self.values.insert(id.clone(), Given::Text(value.to_string()));
                        self.asked.insert(id);
                        self.advance(question)
                    }
                    Input::Settings { settings } => {
                        let values = self.settings(&id);
                        let setting = match value == DONE {
                            true => match settings.iter().find(|setting| !values.contains_key(&setting.id)) {
                                None => {
                                    self.asked.insert(id);
                                    return self.advance(question);
                                }
                                unset @ Some(_) => unset,
                            },
                            false => settings.iter().find(|setting| {
                                setting_label(&setting.label, &setting.choice, values.get(&setting.id)) == value
                            }),
                        };
                        let Some(setting) = setting else { return no };
                        self.step = Step::Setting {
                            field: id,
                            setting: setting.id.clone(),
                        };
                        Next::Ask(self)
                    }
                }
            }
            Step::Setting { field, setting } => {
                let Some(choice) = self.setting(question, &field, &setting) else {
                    return no;
                };
                match choice.answered(value) {
                    Some(Some(picked)) => self.set(field, setting, picked),
                    Some(None) => {
                        self.step = Step::Own {
                            field,
                            setting: Some(setting),
                        };
                        Next::Ask(self)
                    }
                    None => no,
                }
            }
            Step::Own { field, setting } => {
                if value.trim().is_empty() {
                    return Next::Ask(self);
                }
                let own = Picked::Own(value.to_string());
                match setting {
                    Some(setting) => self.set(field, setting, own),
                    None => {
                        self.values.insert(field.clone(), Given::Picked(own));
                        self.asked.insert(field);
                        self.advance(question)
                    }
                }
            }
            Step::Reason => Next::Answered(Answer {
                reason: Some(value.to_string()),
                ..declined(question)
            }),
        }
    }

    /// Setting `setting` of `field` is `picked`: the rows show again.
    fn set(mut self, field: String, setting: String, picked: Picked) -> Next {
        let mut values = self.settings(&field);
        values.insert(setting, picked);
        self.values.insert(field.clone(), Given::Settings(values));
        self.step = Step::Field(field);
        Next::Ask(self)
    }

    fn settings(&self, field: &str) -> BTreeMap<String, Picked> {
        match self.values.get(field) {
            Some(Given::Settings(values)) => values.clone(),
            Some(Given::Picked(_) | Given::Chosen(_) | Given::Text(_)) | None => BTreeMap::new(),
        }
    }

    fn field<'a>(&self, question: &'a Question, id: &str) -> Option<&'a Field> {
        self.fields(question).into_iter().find(|field| field.id == id)
    }

    fn setting<'a>(&self, question: &'a Question, field: &str, id: &str) -> Option<&'a Choice> {
        match &self.field(question, field)?.input {
            Input::Settings { settings } => settings.iter().find(|s| s.id == id).map(|s| &s.choice),
            Input::Choice(_) | Input::Choices { .. } | Input::Text(_) => None,
        }
    }

    fn ask(&self, question: &Question) -> Ask {
        let choice_options = |choice: &Choice| {
            let own = choice.own.then(|| OWN.to_string());
            Asked::Select(
                choice
                    .options
                    .iter()
                    .map(|option| option.label.clone())
                    .chain(own)
                    .collect(),
            )
        };
        let own_text = || Asked::Text {
            value: String::new(),
            placeholder: None,
            multiline: false,
        };
        let answers = || Ask {
            label: String::new(),
            about: Vec::new(),
            input: Asked::Select(
                answer_options(question, &self.values)
                    .into_iter()
                    .map(|(label, _)| label)
                    .collect(),
            ),
        };
        match &self.step {
            Step::Answers => answers(),
            Step::Field(id) => {
                let Some(field) = self.field(question, id) else {
                    return answers();
                };
                let about = match &field.input {
                    Input::Choice(choice) => about_options(&choice.options),
                    Input::Choices { options, .. } => about_options(options),
                    Input::Text(_) => Vec::new(),
                    Input::Settings { settings } => settings
                        .iter()
                        .filter_map(|setting| Some(format!("- {}: {}", setting.label, setting.description.as_ref()?)))
                        .collect(),
                };
                let input = match &field.input {
                    Input::Choice(choice) => choice_options(choice),
                    Input::Choices { options, .. } => {
                        let chosen = match self.values.get(id) {
                            Some(Given::Chosen(chosen)) => chosen.as_slice(),
                            Some(Given::Picked(_) | Given::Text(_) | Given::Settings(_)) | None => &[],
                        };
                        let rows = options
                            .iter()
                            .map(|option| checked_label(&option.label, chosen.contains(&option.id)));
                        Asked::Select(rows.chain([DONE.to_string()]).collect())
                    }
                    Input::Text(text) => Asked::Text {
                        value: text.value.clone(),
                        placeholder: text.placeholder.clone(),
                        multiline: text.multiline,
                    },
                    Input::Settings { settings } => {
                        let values = self.settings(id);
                        let rows = settings
                            .iter()
                            .map(|s| setting_label(&s.label, &s.choice, values.get(&s.id)));
                        Asked::Select(rows.chain([DONE.to_string()]).collect())
                    }
                };
                Ask {
                    label: field.label.clone(),
                    about,
                    input,
                }
            }
            Step::Setting { field, setting } => match self.setting(question, field, setting) {
                Some(choice) => Ask {
                    label: setting_name(self.field(question, field), setting),
                    about: about_options(&choice.options),
                    input: choice_options(choice),
                },
                None => answers(),
            },
            Step::Own { field, setting } => Ask {
                label: match (self.field(question, field), setting) {
                    (field, Some(setting)) => setting_name(field, setting),
                    (Some(field), None) => field.label.clone(),
                    (None, None) => String::new(),
                },
                about: Vec::new(),
                input: own_text(),
            },
            Step::Reason => Ask {
                label: WHY.into(),
                about: Vec::new(),
                input: own_text(),
            },
        }
    }

    /// The question in plain text, with what the chosen options reveal.
    fn text(&self, question: &Question) -> String {
        let reveals: Vec<&Reveals> = self
            .fields(question)
            .into_iter()
            .filter_map(|field| Some(field.chosen(self.values.get(&field.id)?)))
            .flatten()
            .map(|option| &option.reveals)
            .collect();
        let title = reveals.iter().filter_map(|r| r.title.as_ref()).next_back();
        let mut parts = vec![title.unwrap_or(&question.title).clone()];
        parts.extend(question.subject.as_ref().map(super::Subject::text));
        parts.extend(question.asker.reason().map(|reason| format!("Why: {reason}")));
        let notes = question.notes.iter().chain(reveals.iter().flat_map(|r| &r.notes));
        parts.extend(notes.map(|note| note.text.clone()));
        let details = question.details.iter().chain(reveals.iter().flat_map(|r| &r.details));
        parts.extend(details.map(|detail| {
            let mut lines = vec![format!("{}:", detail.title)];
            let listed = match detail.role {
                DetailRole::Context => LISTED.min(detail.lines.len()),
                DetailRole::Approved => detail.lines.len(),
            };
            lines.extend(detail.lines.iter().take(listed).map(|line| format!("- {line}")));
            if detail.lines.len() > listed {
                lines.push(format!("- and {} more", detail.lines.len() - listed));
            }
            lines.join("\n")
        }));
        parts.extend(self.saved(question));
        parts.extend(question.link.clone());
        parts.join("\n\n")
    }

    /// What each "always" saves, or, once one is chosen, what that one does; nothing once another answer is.
    fn saved(&self, question: &Question) -> Option<String> {
        if self.answer.is_some_and(|kind| kind != Kind::Always) {
            return None;
        }
        let (label, fields) = question.answers.iter().find_map(|offered| match &offered.answer {
            Offer::Always { fields } => Some((&offered.label, fields)),
            Offer::Once { .. }
            | Offer::UntilSettled
            | Offer::Session
            | Offer::Deny { .. }
            | Offer::Yes
            | Offer::No
            | Offer::Send
            | Offer::Dismiss => None,
        })?;
        let mut values = self.values.clone();
        for field in fields {
            if let (false, Some(opens)) = (values.contains_key(&field.id), opens_with(field)) {
                values.insert(field.id.clone(), opens);
            }
        }
        let chosen = |field: &Field, id: &str| {
            self.answer.is_none() || values.get(&field.id) == Some(&Given::Picked(Picked::Option(id.to_string())))
        };
        let lines: Vec<String> = fields
            .iter()
            .filter_map(|field| match &field.input {
                Input::Choice(choice) => Some((field, choice)),
                Input::Choices { .. } | Input::Text(_) | Input::Settings { .. } => None,
            })
            .flat_map(|(field, choice)| choice.options.iter().map(move |option| (field, option)))
            .filter(|(field, option)| chosen(field, &option.id))
            .filter_map(|(_, option)| {
                let saves = option.reveals.saves.as_ref()?;
                Some(format!(
                    "- {}: saves `{}` in {}",
                    joined(label, &option.label),
                    saves.text(&values).replace('\n', ", "),
                    saves.file
                ))
            })
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}

/// Picks every option of `question`'s first dialog, and takes what a next step opens with: each comes to an answer the
/// question takes, or shows it again. The answers it came to, in the options' order.
#[cfg(test)]
pub fn every_option(question: &Question) -> Vec<Kind> {
    let steps = Steps::new(question);
    let options = steps.dialog(question, "d")["options"].as_array().unwrap().clone();
    let mut answers = Vec::new();
    for option in options {
        let mut next = steps
            .clone()
            .respond(question, json!({"value": option}).as_object().unwrap());
        if let Next::Ask(asked) = &next
            && let Some(value) = asked.dialog(question, "d").get("prefill")
        {
            next = asked
                .clone()
                .respond(question, json!({"value": value}).as_object().unwrap());
        }
        if let Next::Answered(answer) = next {
            let fits = question.check(answer.clone());
            assert!(fits.is_ok(), "{option}: {answer:?} is refused: {fits:?}");
            answers.push(answer.answer);
        }
    }
    answers
}

struct Ask {
    label: String,
    /// What its options mean, a line each: pi's `select` shows only their labels.
    about: Vec<String>,
    input: Asked,
}

enum Asked {
    Select(Vec<String>),
    Text {
        value: String,
        placeholder: Option<String>,
        multiline: bool,
    },
}

/// The no every step's dismissal gives: the question's own.
fn declined(question: &Question) -> Answer {
    let no = [Kind::Deny, Kind::No, Kind::Dismiss]
        .into_iter()
        .find(|kind| question.offers(*kind).is_some())
        .unwrap_or(Kind::Dismiss);
    Answer {
        answer: no,
        fields: BTreeMap::new(),
        reason: None,
    }
}

fn answer_fields(question: &Question, kind: Kind) -> &[Field] {
    match question.offers(kind).map(|offered| &offered.answer) {
        Some(Offer::Always { fields }) => fields,
        Some(
            Offer::Once { .. }
            | Offer::UntilSettled
            | Offer::Session
            | Offer::Deny { .. }
            | Offer::Yes
            | Offer::No
            | Offer::Send
            | Offer::Dismiss,
        )
        | None => &[],
    }
}

/// Whether answer `kind` says why.
fn takes_reason(question: &Question, kind: Kind) -> bool {
    match question.offers(kind).map(|offered| &offered.answer) {
        Some(Offer::Deny { reason }) => *reason,
        Some(
            Offer::Once { .. }
            | Offer::UntilSettled
            | Offer::Session
            | Offer::Always { .. }
            | Offer::Yes
            | Offer::No
            | Offer::Send
            | Offer::Dismiss,
        )
        | None => false,
    }
}

/// Whether `field` is a choice among an approval's or a notice's answers, which has a value already, rather than a step
/// of its own.
fn switched(question: &Question, field: &Field) -> bool {
    let own_step = match question.class {
        Class::Input => true,
        Class::Approval | Class::Notice => false,
    };
    match &field.input {
        Input::Choice(choice) => !own_step && choice.chosen.is_some() && question.fields.contains(field),
        Input::Choices { .. } | Input::Text(_) | Input::Settings { .. } => false,
    }
}

/// The answers' dialog: each option with what it does.
fn answer_options(question: &Question, values: &BTreeMap<String, Given>) -> Vec<(String, Act)> {
    let mut options = match question.class {
        Class::Approval | Class::Notice => vec![(CHOOSE_BELOW.to_string(), Act::AskAgain)],
        Class::Input => Vec::new(),
    };
    for offered in &question.answers {
        let kind = offered.answer.kind();
        let fields = answer_fields(question, kind);
        let choice = fields.iter().find_map(|field| match &field.input {
            Input::Choice(choice) => Some((field, choice)),
            Input::Choices { .. } | Input::Text(_) | Input::Settings { .. } => None,
        });
        match choice {
            None => options.push((offered.label.clone(), Act::Answer(kind))),
            Some((field, choice)) => {
                // More to ask after it.
                let more = if fields.len() > 1 { "…" } else { "" };
                options.extend(choice.options.iter().map(|option| {
                    (
                        format!("{}{more}", joined(&offered.label, &option.label)),
                        Act::AnswerWith {
                            kind,
                            field: field.id.clone(),
                            option: option.id.clone(),
                        },
                    )
                }));
            }
        }
    }
    for field in question.fields.iter().filter(|field| switched(question, field)) {
        let Input::Choice(choice) = &field.input else { continue };
        let others = choice
            .options
            .iter()
            .filter(|option| values.get(&field.id) != Some(&Given::Picked(Picked::Option(option.id.clone()))));
        options.extend(others.map(|option| {
            (
                format!("Switch to: {}", option.label),
                Act::Switch {
                    field: field.id.clone(),
                    option: option.id.clone(),
                },
            )
        }));
    }
    options
}

/// `answer` and an option of it as one label: "Always allow" and "In this project".
fn joined(answer: &str, option: &str) -> String {
    let mut letters = option.chars();
    let option: String = letters
        .next()
        .into_iter()
        .flat_map(char::to_lowercase)
        .chain(letters)
        .collect();
    format!("{answer} {option}")
}

/// The options with more to say than their label: which is recommended, and what each means.
fn about_options(options: &[Choosable]) -> Vec<String> {
    options
        .iter()
        .filter_map(|option| {
            let label = &option.label;
            match (option.recommended, &option.description) {
                (true, Some(description)) => Some(format!("- {label} (recommended): {description}")),
                (true, None) => Some(format!("- {label} (recommended)")),
                (false, Some(description)) => Some(format!("- {label}: {description}")),
                (false, None) => None,
            }
        })
        .collect()
}

fn checked_label(label: &str, chosen: bool) -> String {
    format!("[{}] {label}", if chosen { "x" } else { " " })
}

fn setting_label(label: &str, choice: &Choice, picked: Option<&Picked>) -> String {
    let value = match picked {
        Some(Picked::Own(own)) => own.as_str(),
        Some(option @ Picked::Option(_)) => choice.picked(option).map_or("", |option| &option.label),
        None => "choose…",
    };
    format!("{label}: {value}")
}

fn setting_name(field: Option<&Field>, id: &str) -> String {
    match field.map(|field| &field.input) {
        Some(Input::Settings { settings }) => settings
            .iter()
            .find(|setting| setting.id == id)
            .map(|setting| setting.label.clone())
            .unwrap_or_default(),
        Some(Input::Choice(_) | Input::Choices { .. } | Input::Text(_)) | None => String::new(),
    }
}

impl Choice {
    /// What a dialog's `value` picks: an option, or (`Some(None)`) the user's own, to be typed next.
    fn answered(&self, value: &str) -> Option<Option<Picked>> {
        match self.options.iter().find(|option| option.label == value) {
            Some(option) => Some(Some(Picked::Option(option.id.clone()))),
            None if self.own && value == OWN => Some(None),
            None => None,
        }
    }
}

/// What a field holds as it opens; none for a choice the user has to make. A setting with no value yet is left out.
fn opens_with(field: &Field) -> Option<Given> {
    match &field.input {
        Input::Choice(choice) => choice.chosen.clone().map(Given::Picked),
        Input::Choices { chosen, .. } => Some(Given::Chosen(chosen.clone())),
        Input::Text(text) => Some(Given::Text(text.value.clone())),
        Input::Settings { settings } => Some(Given::Settings(
            settings
                .iter()
                .filter_map(|setting| Some((setting.id.clone(), setting.choice.chosen.clone()?)))
                .collect(),
        )),
    }
}

impl Saves {
    /// The entry as it's saved with `values`.
    fn text(&self, values: &BTreeMap<String, Given>) -> String {
        self.entry
            .iter()
            .map(|part| match part {
                EntryPart::Text(text) => text.clone(),
                EntryPart::Value(field) => match values.get(field) {
                    Some(Given::Text(value)) => value.replace('\\', "\\\\").replace('"', "\\\""),
                    Some(Given::Picked(_) | Given::Chosen(_) | Given::Settings(_)) | None => String::new(),
                },
                EntryPart::Chosen { field, texts } => match values.get(field) {
                    Some(Given::Picked(Picked::Option(option))) => texts.get(option).cloned().unwrap_or_default(),
                    Some(Given::Picked(Picked::Own(_)) | Given::Chosen(_) | Given::Text(_) | Given::Settings(_))
                    | None => String::new(),
                },
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(value: Value) -> Question {
        serde_json::from_value(value).unwrap()
    }

    /// An approval with a switch, and an "always" with a text and a place.
    fn approval() -> Question {
        question(json!({
            "class": "approval", "title": "Run again?", "asker": {"kind": "agent", "reason": "hooks"},
            "subject": {"kind": "command", "command": "git push"},
            "details": [{"title": "Blocked", "lines": (0..12).map(|i| format!("/h/{i}")).collect::<Vec<_>>()}],
            "fields": [{"id": "runtime", "label": "Run in", "kind": "choice", "chosen": {"option": "sandbox"}, "options": [
                {"id": "sandbox", "label": "Sandbox"},
                {"id": "host", "label": "Host", "reveals": {"title": "Run on the host?", "notes": [{"text": "As you."}]}}
            ]}],
            "answers": [
                {"answer": "once", "label": "Allow once"},
                {"answer": "always", "label": "Always allow", "fields": [
                    {"id": "pattern", "label": "Commands that match", "kind": "text", "value": "git \"push\" *", "required": true},
                    {"id": "scope", "kind": "choice", "chosen": {"option": "project"}, "options": [
                        {"id": "project", "label": "In this project", "reveals": {"saves": {"file": "/w/c.toml", "entry": [
                            {"text": "pattern = \""}, {"value": "pattern"}, {"text": "\"\n"},
                            {"chosen": {"field": "runtime", "texts": {"sandbox": "in", "host": "out"}}}
                        ]}}},
                        {"id": "global", "label": "Everywhere"}
                    ]}
                ]},
                {"answer": "deny", "label": "Deny"}
            ]
        }))
    }

    fn respond(steps: Steps, question: &Question, value: &str) -> Next {
        steps.respond(question, json!({"value": value}).as_object().unwrap())
    }

    fn asked(next: Next) -> Steps {
        match next {
            Next::Ask(steps) => steps,
            Next::Answered(answer) => panic!("answered: {answer:?}"),
        }
    }

    fn answered(question: &Question, next: Next) -> Answer {
        match next {
            Next::Answered(answer) => {
                question.check(answer.clone()).expect("what the steps come to fits");
                answer
            }
            Next::Ask(steps) => panic!("asks: {:?}", steps.step),
        }
    }

    fn picked(option: &str) -> Given {
        Given::Picked(Picked::Option(option.into()))
    }

    #[test]
    fn an_approval_is_one_select_that_enter_alone_never_answers() {
        let question = approval();
        let steps = Steps::new(&question);
        let dialog = steps.dialog(&question, "d1");
        assert_eq!(
            (dialog["method"].as_str(), dialog["id"].as_str()),
            (Some("select"), Some("d1"))
        );
        assert_eq!(
            dialog["options"],
            json!([
                CHOOSE_BELOW,
                "Allow once",
                "Always allow in this project…",
                "Always allow everywhere…",
                "Deny",
                "Switch to: Host"
            ])
        );
        let title = dialog["title"].as_str().unwrap();
        for part in [
            "Run again?\n\ngit push\n\nWhy: hooks",
            "- /h/9\n- and 2 more",
            "saves `pattern = \"git \\\"push\\\" *\", in` in /w/c.toml",
        ] {
            assert!(title.contains(part), "{part} in {title}");
        }
        assert_eq!(asked(respond(steps.clone(), &question, CHOOSE_BELOW)), steps);
        let once = answered(&question, respond(steps.clone(), &question, "Allow once"));
        assert_eq!(once.answer, Kind::Once);
        assert_eq!(once.fields, [("runtime".to_string(), picked("sandbox"))].into());
        for no in [
            json!({"value": "Deny"}),
            json!({"value": "Yes"}),
            json!({"cancelled": true}),
        ] {
            let no = steps.clone().respond(&question, no.as_object().unwrap());
            assert_eq!(answered(&question, no).answer, Kind::Deny);
        }
        assert_eq!(
            every_option(&question),
            [Kind::Once, Kind::Always, Kind::Always, Kind::Deny]
        );
    }

    #[test]
    fn a_switch_shows_the_question_again() {
        let question = approval();
        let host = asked(respond(Steps::new(&question), &question, "Switch to: Host"));
        let dialog = host.dialog(&question, "d2");
        let title = dialog["title"].as_str().unwrap();
        assert!(
            title.starts_with("Run on the host?") && title.contains("As you."),
            "{title}"
        );
        assert!(
            dialog["options"]
                .as_array()
                .unwrap()
                .contains(&json!("Switch to: Sandbox"))
        );
        let once = answered(&question, respond(host, &question, "Allow once"));
        assert_eq!(once.fields["runtime"], picked("host"));
    }

    /// A denial that takes a reason asks for it: sent with it, or without when it's left empty or dismissed. One that
    /// takes none is sent at once.
    #[test]
    fn denying_asks_why() {
        let mut question = approval();
        question.answers.pop();
        question.answers.push(Offer::Deny { reason: true }.labeled("Deny"));
        let why = asked(respond(Steps::new(&question), &question, "Deny"));
        let dialog = why.dialog(&question, "d2");
        assert_eq!(
            (dialog["method"].as_str(), dialog["prefill"].as_str()),
            (Some("input"), Some(""))
        );
        let title = dialog["title"].as_str().unwrap();
        assert!(title.starts_with("Run again?") && title.ends_with(WHY), "{title}");
        assert!(!title.contains("saves"), "nothing's saved: {title}");
        let denied = |response: Value| {
            let next = why.clone().respond(&question, response.as_object().unwrap());
            let Next::Answered(answer) = next else {
                panic!("answered")
            };
            let checked = question.check(answer).unwrap();
            assert_eq!(checked.answer, Kind::Deny);
            checked.reason
        };
        assert_eq!(denied(json!({"value": " use npm "})).as_deref(), Some("use npm"));
        assert_eq!(denied(json!({"value": ""})), None);
        assert_eq!(denied(json!({"cancelled": true})), None);
    }

    #[test]
    fn always_asks_its_text_after_its_place() {
        let question = approval();
        let text = asked(respond(Steps::new(&question), &question, "Always allow everywhere…"));
        let dialog = text.dialog(&question, "d2");
        assert_eq!(
            (dialog["method"].as_str(), dialog["prefill"].as_str()),
            (Some("input"), Some("git \"push\" *"))
        );
        assert!(
            !dialog["title"].as_str().unwrap().contains("/w/c.toml"),
            "only the chosen place"
        );
        let again = asked(respond(text, &question, " "));
        let always = answered(&question, respond(again, &question, "git *"));
        assert_eq!(always.answer, Kind::Always);
        assert_eq!(always.fields["scope"], picked("global"));
        assert_eq!(always.fields["pattern"], Given::Text("git *".into()));
    }

    /// pi's `select` has only labels: what the options mean is in the text above them.
    #[test]
    fn a_choice_says_what_its_options_mean() {
        let question = question(json!({
            "class": "input", "title": "Which first?", "asker": {"kind": "agent"},
            "fields": [{"id": "task", "kind": "choice", "options": [
                {"id": "a", "label": "Parser", "description": "The rest needs it.", "recommended": true},
                {"id": "b", "label": "CLI", "description": "Small."},
                {"id": "c", "label": "Docs"}
            ]}],
            "answers": [{"answer": "send", "label": "Send"}, {"answer": "dismiss", "label": "Skip"}]
        }));
        let dialog = Steps::new(&question).dialog(&question, "d");
        assert_eq!(dialog["options"], json!(["Parser", "CLI", "Docs"]));
        assert_eq!(
            dialog["title"],
            "Which first?\n\n- Parser (recommended): The rest needs it.\n- CLI: Small."
        );
    }

    /// A form asks each field in turn, the revealed ones after their option, and is sent after the last.
    #[test]
    fn a_form_asks_field_by_field() {
        let question = question(json!({
            "class": "input", "title": "Use this setup?", "asker": {"kind": "agent"},
            "fields": [
                {"id": "project", "label": "Project", "kind": "choice", "own": true, "options": [
                    {"id": "new", "label": "New", "reveals": {"fields": [{"id": "name", "label": "Name", "kind": "text"}]}}
                ]},
                {"id": "labels", "label": "Labels", "kind": "choices", "chosen": ["a"],
                    "options": [{"id": "a", "label": "A"}, {"id": "b", "label": "B"}]},
                {"id": "statuses", "label": "Statuses", "kind": "settings", "settings": [
                    {"id": "done", "label": "Done", "options": [{"id": "d", "label": "Closed"}], "chosen": {"option": "d"}},
                    {"id": "review", "label": "Review", "own": true, "options": [{"id": "r", "label": "Review"}]}
                ]}
            ],
            "answers": [{"answer": "send", "label": "Continue"}, {"answer": "dismiss", "label": "Later"}]
        }));
        let steps = Steps::new(&question);
        assert_eq!(steps.dialog(&question, "d")["options"], json!(["New", OWN]));
        let name = asked(respond(steps.clone(), &question, "New"));
        assert_eq!(name.dialog(&question, "d")["method"], "input");
        let labels = asked(respond(name, &question, "Piton"));
        assert_eq!(
            labels.dialog(&question, "d")["options"],
            json!(["[x] A", "[ ] B", DONE])
        );
        let labels = asked(respond(labels, &question, "[ ] B"));
        let statuses = asked(respond(labels, &question, DONE));
        assert_eq!(
            statuses.dialog(&question, "d")["options"],
            json!(["Done: Closed", "Review: choose…", DONE])
        );
        // One has no value yet: "Done" asks for it.
        let review = asked(respond(statuses, &question, DONE));
        assert_eq!(review.dialog(&question, "d")["options"], json!(["Review", OWN]));
        let own = asked(respond(review, &question, OWN));
        let statuses = asked(respond(own, &question, "Looking"));
        let sent = answered(&question, respond(statuses, &question, DONE));
        assert_eq!(sent.answer, Kind::Send);
        assert_eq!(sent.fields["labels"], Given::Chosen(vec!["a".into(), "b".into()]));
        assert_eq!(
            sent.fields["statuses"],
            Given::Settings(
                [
                    ("done".to_string(), Picked::Option("d".into())),
                    ("review".to_string(), Picked::Own("Looking".into()))
                ]
                .into()
            )
        );
        // The user's own answer reveals nothing: the name isn't asked.
        let own = asked(respond(steps.clone(), &question, OWN));
        let labels = asked(respond(own, &question, "Mine"));
        assert_eq!(labels.step, Step::Field("labels".into()));
        let dismissed = steps.respond(&question, json!({"cancelled": true}).as_object().unwrap());
        assert_eq!(answered(&question, dismissed).answer, Kind::Dismiss);
    }
}
