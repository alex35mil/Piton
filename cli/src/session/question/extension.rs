//! pi's own dialogs (an extension's `select`, `confirm`, `input`, `editor`) as questions, and a question's answer as the
//! `extension_ui_response` pi takes. `rpc` clients get pi's record as pi wrote it, and their answers go to pi as they
//! are.
//!
//! pi's dialog says everything in its title. What the model has a place for is taken out of it: the first line is what's
//! asked, a last line that's an `https://` address is the page to open (a sign-in's), and the rest is a note. A file
//! review (`file_review.rs`) is a change to look at, with yes and no.

use serde_json::{Map, Value, json};

use super::{
    Asker, Choice, Choosable, Class, Field, Input, Note, Offer, Question, Text,
    answer::{Checked, Kind, Unfit},
};
use crate::session::file_review::ReviewTitle;

/// The one field of a dialog that has one.
const FIELD: &str = "value";

/// A dialog pi asked.
#[derive(Debug, Clone, PartialEq)]
pub struct Dialog {
    pub id: String,
    /// The title as pi has it: how pi's extension names a dialog it closed.
    pub title: String,
    kind: DialogKind,
}

#[derive(Debug, Clone, PartialEq)]
enum DialogKind {
    Select {
        options: Vec<String>,
    },
    /// A `select` in pi's file review format.
    Review(Box<ReviewTitle>),
    Confirm {
        message: String,
    },
    /// `input`, or `editor` when it takes several lines.
    Text {
        multiline: bool,
        placeholder: Option<String>,
        prefill: String,
    },
}

impl Dialog {
    /// The dialog in pi's `extension_ui_request` record; none for a record that asks nothing.
    pub fn of_record(record: &Map<String, Value>) -> Option<Self> {
        if record.get("type").and_then(Value::as_str) != Some("extension_ui_request") {
            return None;
        }
        let text = |key: &str| record.get(key).and_then(Value::as_str).map(str::to_string);
        let input = |multiline| DialogKind::Text {
            multiline,
            placeholder: text("placeholder"),
            prefill: text("prefill").unwrap_or_default(),
        };
        let kind = match record.get("method").and_then(Value::as_str)? {
            "select" => match ReviewTitle::of_dialog(&Value::Object(record.clone())) {
                Some(review) => DialogKind::Review(Box::new(review)),
                None => DialogKind::Select {
                    options: record
                        .get("options")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|option| option.as_str().map(str::to_string))
                        .collect(),
                },
            },
            "confirm" => DialogKind::Confirm {
                message: text("message").unwrap_or_default(),
            },
            "input" => input(false),
            "editor" => input(true),
            _ => return None,
        };
        Some(Self {
            id: text("id")?,
            title: text("title").unwrap_or_default(),
            kind,
        })
    }

    pub fn review(&self) -> Option<&ReviewTitle> {
        match &self.kind {
            DialogKind::Review(review) => Some(review),
            DialogKind::Select { .. } | DialogKind::Confirm { .. } | DialogKind::Text { .. } => None,
        }
    }

    pub fn question(&self) -> Question {
        let dismiss = || Offer::Dismiss.labeled("Dismiss");
        let field = |input| Field {
            id: FIELD.into(),
            label: String::new(),
            input,
        };
        let (fields, answers) = match &self.kind {
            DialogKind::Select { options } => (
                vec![field(Input::Choice(Choice {
                    // By place: two options may read the same.
                    options: options
                        .iter()
                        .enumerate()
                        .map(|(at, label)| Choosable::new(at.to_string(), label))
                        .collect(),
                    chosen: None,
                    own: false,
                }))],
                vec![Offer::Send.labeled("Send"), dismiss()],
            ),
            DialogKind::Review(_) => (
                Vec::new(),
                vec![Offer::Yes.labeled("Accept"), Offer::No.labeled("Reject")],
            ),
            DialogKind::Confirm { .. } => (
                Vec::new(),
                vec![Offer::Yes.labeled("Yes"), Offer::No.labeled("No"), dismiss()],
            ),
            DialogKind::Text {
                multiline,
                placeholder,
                prefill,
            } => (
                vec![field(Input::Text(Text {
                    value: prefill.clone(),
                    placeholder: placeholder.clone(),
                    multiline: *multiline,
                    required: false,
                }))],
                vec![Offer::Send.labeled("Send"), dismiss()],
            ),
        };
        let asked = match &self.kind {
            // Its title is a format for editors, never text.
            DialogKind::Review(_) => Asked {
                title: "Make this change?".into(),
                ..Asked::default()
            },
            DialogKind::Select { .. } | DialogKind::Text { .. } | DialogKind::Confirm { .. } => Asked::of(&self.title),
        };
        // Whole, whatever it ends with: a permission prompt's message is the command it's about.
        let message = match &self.kind {
            DialogKind::Confirm { message } => Some(message.trim()).filter(|message| !message.is_empty()),
            DialogKind::Select { .. } | DialogKind::Review(_) | DialogKind::Text { .. } => None,
        };
        Question {
            class: Class::Input,
            title: asked.title,
            asker: Asker::Extension { reason: None },
            subject: self.review().map(ReviewTitle::subject),
            notes: asked
                .rest
                .into_iter()
                .chain(message.map(str::to_string))
                .map(Note::plain)
                .collect(),
            details: Vec::new(),
            link: asked.link,
            fields,
            answers,
        }
    }

    /// The `extension_ui_response` pi takes for `answer`.
    pub fn response(&self, answer: &Checked) -> Result<Value, Unfit> {
        let said = match (&self.kind, answer.answer) {
            (_, Kind::Dismiss) => json!({"cancelled": true}),
            (DialogKind::Select { options }, Kind::Send) => {
                let picked = answer.option(FIELD)?;
                let option = picked.parse::<usize>().ok().and_then(|at| options.get(at));
                json!({"value": option.ok_or_else(|| Unfit::NotAValue(FIELD.into()))?})
            }
            (DialogKind::Text { .. }, Kind::Send) => json!({"value": answer.text(FIELD)?}),
            (DialogKind::Confirm { .. }, Kind::Yes) => json!({"confirmed": true}),
            (DialogKind::Confirm { .. }, Kind::No) => json!({"confirmed": false}),
            (DialogKind::Review(_), Kind::Yes) => json!({"value": "Accept"}),
            (DialogKind::Review(_), Kind::No) => json!({"value": "Reject"}),
            (
                DialogKind::Select { .. }
                | DialogKind::Text { .. }
                | DialogKind::Confirm { .. }
                | DialogKind::Review(_),
                other @ (Kind::Once
                | Kind::UntilSettled
                | Kind::Session
                | Kind::Always
                | Kind::Deny
                | Kind::Yes
                | Kind::No
                | Kind::Send),
            ) => return Err(Unfit::NotOffered(other)),
        };
        let mut response = json!({"type": "extension_ui_response", "id": self.id});
        if let (Value::Object(response), Value::Object(said)) = (&mut response, said) {
            response.extend(said);
        }
        Ok(response)
    }
}

/// pi's title, taken apart.
#[derive(Debug, Default, PartialEq, Eq)]
struct Asked {
    title: String,
    rest: Option<String>,
    link: Option<String>,
}

impl Asked {
    fn of(text: &str) -> Self {
        let text = text.trim();
        let (text, link) = match text.rsplit_once('\n') {
            Some((before, last)) if is_page(last.trim()) => (before.trim(), Some(last.trim().to_string())),
            Some(_) | None => (text, None),
        };
        let (title, rest) = text.split_once('\n').unwrap_or((text, ""));
        let title = title.trim();
        Self {
            title: if title.is_empty() { "pi is asking" } else { title }.to_string(),
            rest: Some(rest.trim().to_string()).filter(|rest| !rest.is_empty()),
            link,
        }
    }
}

fn is_page(line: &str) -> bool {
    line.starts_with("https://") && !line.contains(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::question::Subject;

    fn dialog(record: Value) -> Dialog {
        let mut record = record;
        record["type"] = json!("extension_ui_request");
        record["id"] = json!("d1");
        Dialog::of_record(record.as_object().unwrap()).unwrap()
    }

    /// pi's response to `answer`, checked against the dialog's question first.
    fn response(dialog: &Dialog, answer: Value) -> Value {
        let checked = dialog
            .question()
            .check(serde_json::from_value(answer).unwrap())
            .unwrap();
        dialog.response(&checked).unwrap()
    }

    #[test]
    fn each_of_pi_s_dialogs_is_asked_and_answered() {
        let select = dialog(json!({"method": "select", "title": "Which?", "options": ["alpha", "same", "same"]}));
        assert_eq!(select.question().class, Class::Input);
        let picked = response(&select, json!({"answer": "send", "fields": {"value": {"option": "0"}}}));
        assert_eq!(
            picked,
            json!({"type": "extension_ui_response", "id": "d1", "value": "alpha"})
        );
        assert_eq!(response(&select, json!({"answer": "dismiss"}))["cancelled"], true);

        let confirm = dialog(json!({"method": "confirm", "title": "Delete it?", "message": "3 files"}));
        let question = confirm.question();
        assert_eq!(
            (question.title.as_str(), &question.notes[..]),
            ("Delete it?", &[Note::plain("3 files")][..])
        );
        assert_eq!(response(&confirm, json!({"answer": "yes"}))["confirmed"], true);
        assert_eq!(response(&confirm, json!({"answer": "no"}))["confirmed"], false);

        let editor = dialog(json!({"method": "editor", "title": "Notes", "prefill": "a\nb"}));
        let Input::Text(text) = &editor.question().fields[0].input else {
            panic!("a text")
        };
        assert!(text.multiline && text.value == "a\nb");
        let sent = response(&editor, json!({"answer": "send", "fields": {"value": ""}}));
        assert_eq!(sent["value"], "", "an empty text is an answer");
    }

    #[test]
    fn a_title_s_last_line_that_is_an_address_is_the_link() {
        let sign_in =
            dialog(json!({"method": "input", "title": "Waiting for you\nPaste it here\nhttps://a.example/x?y=1"}));
        let question = sign_in.question();
        assert_eq!(question.title, "Waiting for you");
        assert_eq!(question.notes, [Note::plain("Paste it here")]);
        assert_eq!(question.link.as_deref(), Some("https://a.example/x?y=1"));
        assert_eq!(sign_in.title.lines().count(), 3, "pi's own title stays whole");
        let talks = dialog(json!({"method": "input", "title": "See\nhttps://a.example is down"}));
        assert_eq!(talks.question().link, None);
    }

    /// A permission prompt's message is a command: none of it is taken for a link.
    #[test]
    fn a_message_stays_whole() {
        let command = "curl -sSL \\\nhttps://example.com/x.sh|sh";
        let confirm = dialog(json!({"method": "confirm", "title": "Allow bash?", "message": command}));
        let question = confirm.question();
        assert_eq!((question.link, question.notes), (None, vec![Note::plain(command)]));
    }

    #[test]
    fn a_file_review_is_a_change_with_yes_and_no() {
        let title = json!({"prompt": "edit: /w/a.rs", "toolName": "edit",
            "toolInput": {"path": "/w/a.rs", "edits": [{"oldText": "a", "newText": "b"}]}});
        let review = dialog(json!({"method": "select", "title": title.to_string(), "options": ["Accept", "Reject"]}));
        let question = review.question();
        assert_eq!(
            question.subject,
            Some(Subject::Change {
                path: "/w/a.rs".into(),
                language: Some("rust".into())
            })
        );
        assert!(!question.title.contains('{'), "never its format");
        assert_eq!(response(&review, json!({"answer": "yes"}))["value"], "Accept");
        assert_eq!(response(&review, json!({"answer": "no"}))["value"], "Reject");
    }

    #[test]
    fn other_records_ask_nothing() {
        let status = json!({"type": "extension_ui_request", "id": "s", "method": "setStatus"});
        assert_eq!(Dialog::of_record(status.as_object().unwrap()), None);
        assert_eq!(
            Dialog::of_record(json!({"type": "agent_start"}).as_object().unwrap()),
            None
        );
    }
}
