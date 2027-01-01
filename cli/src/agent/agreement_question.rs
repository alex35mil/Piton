//! The question about what a project's files propose (`crate::agreements`), in a session that just started there. Piton asks
//! it, never an agent, and only a client answers. Nothing waits on it: until there's an answer nothing is sent, and "not
//! now" leaves it undecided, so the next start asks again (`daemon/agreements.rs`).

use std::path::PathBuf;

use tokio::sync::oneshot;

use crate::{
    agreements::{Answer, Subject},
    session::question::{
        Asker, Choice, Choosable, Class, Detail, Field, Input, Note, Offer, Question, Subject as Shown,
        answer::{Checked, Kind, Unfit},
    },
};

const DECISION: &str = "decision";
const ALLOW: &str = "allow";
const DENY: &str = "deny";

/// A subject to ask about, and where a decision goes. Dropped without one, nothing is decided.
#[derive(Debug)]
pub struct Asked {
    pub subject: Subject,
    /// The project's source.
    pub project: PathBuf,
    pub reply: oneshot::Sender<Answer>,
}

impl Asked {
    pub fn question(&self) -> Question {
        Question {
            class: Class::Notice,
            title: self.subject.title(),
            asker: Asker::Piton,
            subject: Some(Shown::Text {
                text: self.project.display().to_string(),
            }),
            notes: vec![
                Note::warning(self.subject.reason()),
                Note::plain("Your answer is only for exactly this. When any of it changes, Piton asks again."),
            ],
            details: vec![Detail::approved("What you allow", self.subject.lines())],
            link: None,
            fields: vec![Field {
                id: DECISION.into(),
                label: "Decision".into(),
                input: Input::Choice(Choice {
                    // The first is where a client's highlight starts: a stray Return must not send a token.
                    options: vec![Choosable::new(DENY, "Don't allow"), Choosable::new(ALLOW, "Allow")],
                    chosen: None,
                    own: false,
                }),
            }],
            answers: vec![Offer::Send.labeled("Save"), Offer::Dismiss.labeled("Not now")],
        }
    }

    pub fn abandoned(&self) -> bool {
        self.reply.is_closed()
    }

    pub fn answer(self, answer: Option<Answer>) {
        if let Some(answer) = answer {
            let _ = self.reply.send(answer);
        }
    }
}

/// A client's answer; none for "not now".
pub fn read_answer(answer: &Checked) -> Result<Option<Answer>, Unfit> {
    match answer.answer {
        Kind::Send => match answer.option(DECISION)? {
            ALLOW => Ok(Some(Answer::Allowed)),
            DENY => Ok(Some(Answer::Denied)),
            _ => Err(Unfit::NotAValue(DECISION.into())),
        },
        Kind::Dismiss => Ok(None),
        other
        @ (Kind::Once | Kind::UntilSettled | Kind::Session | Kind::Always | Kind::Deny | Kind::Yes | Kind::No) => {
            Err(Unfit::NotOffered(other))
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{agreements::remotes::Remotes, config::tables::shipping::Landing, session::question::rpc};

    fn question() -> Question {
        let subject = Subject::Landing {
            lands_by: Landing::PushOnly,
            remotes: Remotes::for_tests(&["git@github.com:o/r"], &[], None),
        };
        Asked {
            subject,
            project: "/p/app".into(),
            reply: oneshot::channel().0,
        }
        .question()
    }

    #[test]
    fn only_a_saved_choice_decides() {
        let question = question();
        let read = |answer: serde_json::Value| {
            let checked = question.check(serde_json::from_value(answer).unwrap())?;
            read_answer(&checked)
        };
        let save = |option: &str| json!({"answer": "send", "fields": {DECISION: {"option": option}}});
        assert_eq!(read(save(ALLOW)), Ok(Some(Answer::Allowed)));
        assert_eq!(read(save(DENY)), Ok(Some(Answer::Denied)));
        assert_eq!(read(json!({"answer": "dismiss"})), Ok(None));
        assert!(read(json!({"answer": "send"})).is_err(), "no choice made");
        assert_eq!(question.plain_yes(), None, "never from a notification");
        let Input::Choice(choice) = &question.fields[0].input else {
            panic!("a choice")
        };
        assert_eq!((choice.options[0].id.as_str(), &choice.chosen), (DENY, &None));
    }

    /// Escape in pi.nvim is "not now", not a no.
    #[test]
    fn a_dismissed_dialog_decides_nothing() {
        let question = question();
        let steps = rpc::Steps::new(&question);
        let shown = steps.dialog(&question, "d").to_string();
        assert!(shown.contains("only pushing the branch"), "{shown}");
        match steps.respond(&question, json!({"cancelled": true}).as_object().unwrap()) {
            rpc::Next::Answered(answer) => {
                let checked = question.check(answer).unwrap();
                assert_eq!(read_answer(&checked), Ok(None));
            }
            rpc::Next::Ask(_) => panic!("answered at once"),
        }
    }
}
