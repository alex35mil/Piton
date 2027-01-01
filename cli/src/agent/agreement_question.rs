//! The question about what a project's files propose (`crate::agreements`), in a session that just started there. Piton asks
//! it, never an agent, and only a client answers. Nothing waits on it: until there's an answer nothing is sent, and "not
//! now" leaves it undecided, so the next start asks again (`daemon/agreements.rs`).

use std::path::PathBuf;

use tokio::sync::oneshot;

use crate::{
    agreements::{Answer, Subject},
    config::tables::sync::OthersIssues,
    session::question::{
        Asker, Choice, Choosable, Class, Detail, Field, Input, Note, Offer, Picked, Question, Reveals,
        Subject as Shown,
        answer::{Checked, Kind, Unfit},
    },
    tracker::connection::{ComesIn, Exchange, KeptConnection},
};

const DECISION: &str = "decision";
const ALLOW: &str = "allow";
const DENY: &str = "deny";
const PRIVATE: &str = "private";
const SHARED: &str = "shared";

/// What can come in from a tracker, the least first: an option's id and its label.
const COMES_IN: [(ComesIn, &str, &str); 4] = [
    (ComesIn::Picked, "picked", "Connect: only the issues I pick come in"),
    (
        ComesIn::AssignedToMe,
        "assigned-to-me",
        "Connect: what's assigned to me comes in",
    ),
    (
        ComesIn::Everything {
            others_issues: OthersIssues::Inbox,
        },
        "everything",
        "Connect: everything comes in, others' issues wait in the inbox",
    ),
    (
        ComesIn::Everything {
            others_issues: OthersIssues::Backlog,
        },
        "everything-backlog",
        "Connect: everything comes in, others' issues go straight to Backlog",
    ),
];

/// The field that asks about new items once the option `comes_in` is chosen.
fn new_items(comes_in: &str) -> String {
    format!("new_items.{comes_in}")
}

/// What the question takes for an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asks {
    /// A yes or a no.
    Allow,
    /// A no, or what's exchanged with the tracker. `shown` names what that's an answer to
    /// ([`crate::tracker::connection::Yes::id`]), and `over` is the paused connection there was when it was asked.
    Connect {
        shown: String,
        over: Option<Box<KeptConnection>>,
    },
}

/// What the user decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decided {
    Answer(Answer),
    Connect(Exchange),
}

/// A subject to ask about, and where a decision goes. Dropped without one, nothing is decided.
#[derive(Debug)]
pub struct Asked {
    pub subject: Subject,
    pub asks: Asks,
    /// The project's source.
    pub project: PathBuf,
    pub reply: oneshot::Sender<Decided>,
}

impl Asked {
    /// The ways to answer. The first is where a client's highlight starts: a stray Return must not send a token, or share.
    fn options(&self) -> Vec<Choosable> {
        match &self.asks {
            Asks::Allow => vec![Choosable::new(DENY, "Don't allow"), Choosable::new(ALLOW, "Allow")],
            Asks::Connect { .. } => {
                let connects = COMES_IN.iter().map(|(_, id, label)| Choosable {
                    reveals: Reveals {
                        fields: vec![Field {
                            id: new_items(id),
                            label: "New items".into(),
                            input: Input::Choice(Choice {
                                options: vec![
                                    Choosable::new(PRIVATE, "Keep them private until I share them"),
                                    Choosable::new(SHARED, "Share them on the tracker"),
                                ],
                                // Whatever the user's settings say: what's shared with this tracker is said here.
                                chosen: Some(Picked::Option(PRIVATE.into())),
                                own: false,
                            }),
                        }],
                        ..Reveals::default()
                    },
                    ..Choosable::new(*id, *label)
                });
                std::iter::once(Choosable::new(DENY, "Don't connect"))
                    .chain(connects)
                    .collect()
            }
        }
    }

    pub fn question(&self) -> Question {
        let (decides, covers) = match &self.asks {
            Asks::Allow => (
                "Your answer is only for exactly this. When any of it changes, Piton asks again.",
                "What you allow",
            ),
            Asks::Connect { .. } => (
                "Nothing is read or sent yet. Your answers are saved in the project's config.local.toml. When any of this \
                 changes, the connection pauses and Piton asks again.",
                "What you connect to",
            ),
        };
        Question {
            class: Class::Notice,
            title: self.subject.title(),
            asker: Asker::Piton,
            subject: Some(Shown::Text {
                text: self.project.display().to_string(),
            }),
            notes: vec![Note::warning(self.subject.reason()), Note::plain(decides)],
            details: vec![Detail::approved(covers, self.subject.lines())],
            link: None,
            fields: vec![Field {
                id: DECISION.into(),
                label: "Decision".into(),
                input: Input::Choice(Choice {
                    options: self.options(),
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

    pub fn answer(self, answer: Option<Decided>) {
        if let Some(answer) = answer {
            let _ = self.reply.send(answer);
        }
    }
}

/// A client's answer, which the question offered; none for "not now".
pub fn read_answer(answer: &Checked) -> Result<Option<Decided>, Unfit> {
    match answer.answer {
        Kind::Send => match answer.option(DECISION)? {
            ALLOW => Ok(Some(Decided::Answer(Answer::Allowed))),
            DENY => Ok(Some(Decided::Answer(Answer::Denied))),
            chosen => {
                let Some((comes_in, id, _)) = COMES_IN.iter().find(|(_, id, _)| *id == chosen) else {
                    return Err(Unfit::NotAValue(DECISION.into()));
                };
                let field = new_items(id);
                let share_new_items = match answer.option(&field)? {
                    SHARED => true,
                    PRIVATE => false,
                    _ => return Err(Unfit::NotAValue(field)),
                };
                Ok(Some(Decided::Connect(Exchange {
                    comes_in: *comes_in,
                    share_new_items,
                })))
            }
        },
        Kind::Dismiss => Ok(None),
        other
        @ (Kind::Once | Kind::UntilSettled | Kind::Session | Kind::Always | Kind::Deny | Kind::Yes | Kind::No) => {
            Err(Unfit::NotOffered(other))
        }
    }
}

/// Whether `answer` lets anything happen: a no, which is sent as a choice too, and "not now" don't. One that doesn't fit is
/// refused, and does nothing.
pub fn says_yes(answer: &Checked) -> bool {
    match read_answer(answer) {
        Ok(Some(Decided::Answer(Answer::Allowed) | Decided::Connect(_))) => true,
        Ok(Some(Decided::Answer(Answer::Denied)) | None) | Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{agreements::remotes::Remotes, config::tables::shipping::Landing, session::question::rpc};

    fn asked(subject: Subject, asks: Asks) -> Question {
        Asked {
            subject,
            asks,
            project: "/p/app".into(),
            reply: oneshot::channel().0,
        }
        .question()
    }

    fn question() -> Question {
        let subject = Subject::Landing {
            lands_by: Landing::PushOnly,
            remotes: Remotes::for_tests(&["git@github.com:o/r"], &[], None),
        };
        asked(subject, Asks::Allow)
    }

    #[test]
    fn only_a_saved_choice_decides() {
        let question = question();
        let read = |answer: serde_json::Value| {
            let checked = question.check(serde_json::from_value(answer).unwrap())?;
            read_answer(&checked)
        };
        let save = |option: &str| json!({"answer": "send", "fields": {DECISION: {"option": option}}});
        assert_eq!(read(save(ALLOW)), Ok(Some(Decided::Answer(Answer::Allowed))));
        assert_eq!(read(save(DENY)), Ok(Some(Decided::Answer(Answer::Denied))));
        assert!(read(save("picked")).is_err(), "only a tracker is connected");
        assert_eq!(read(json!({"answer": "dismiss"})), Ok(None));
        assert!(read(json!({"answer": "send"})).is_err(), "no choice made");
        assert_eq!(question.plain_yes(), None, "never from a notification");
        let Input::Choice(choice) = &question.fields[0].input else {
            panic!("a choice")
        };
        assert_eq!((choice.options[0].id.as_str(), &choice.chosen), (DENY, &None));
    }

    fn connecting() -> Question {
        let place = crate::tracker::connection::TrackerPlace::github("acme/app");
        let subject = Subject::Connection(crate::tracker::connection::Proposal::for_tests(place));
        asked(
            subject,
            Asks::Connect {
                shown: "x".into(),
                over: None,
            },
        )
    }

    /// Everything a user can choose comes back as they chose it, and nothing is shared that they didn't say.
    #[test]
    fn connecting_asks_what_comes_in_and_whats_shared() {
        let question = connecting();
        let read = |answer: serde_json::Value| {
            let checked = question.check(serde_json::from_value(answer).unwrap())?;
            read_answer(&checked)
        };
        for (comes_in, id, _) in COMES_IN {
            for (new, share_new_items) in [(PRIVATE, false), (SHARED, true)] {
                let fields = json!({DECISION: {"option": id}, new_items(id): {"option": new}});
                assert_eq!(
                    read(json!({"answer": "send", "fields": fields})),
                    Ok(Some(Decided::Connect(Exchange {
                        comes_in,
                        share_new_items
                    })))
                );
            }
        }
        let save = |fields: serde_json::Value| json!({"answer": "send", "fields": fields});
        let denied = Ok(Some(Decided::Answer(Answer::Denied)));
        assert_eq!(read(save(json!({DECISION: {"option": DENY}}))), denied);
        assert!(read(save(json!({DECISION: {"option": ALLOW}}))).is_err(), "not offered");
        assert!(read(json!({"answer": "send"})).is_err(), "no choice made");
        assert_eq!(read(json!({"answer": "dismiss"})), Ok(None));
        assert_eq!(question.plain_yes(), None, "never from a notification");
        let Input::Choice(choice) = &question.fields[0].input else {
            panic!("a choice")
        };
        assert_eq!((choice.options[0].id.as_str(), &choice.chosen), (DENY, &None));
        for option in &choice.options[1..] {
            let Input::Choice(new) = &option.reveals.fields[0].input else {
                panic!("a choice")
            };
            assert_eq!(new.chosen, Some(Picked::Option(PRIVATE.into())), "{}", option.id);
        }
    }

    /// A no counts also when the folder it was asked about was replaced, so it mustn't be taken for a yes.
    #[test]
    fn a_no_is_no_yes() {
        let yes = |question: &Question, answer: serde_json::Value| {
            says_yes(&question.check(serde_json::from_value(answer).unwrap()).unwrap())
        };
        let save = |fields: serde_json::Value| json!({"answer": "send", "fields": fields});
        let (allowing, connecting) = (question(), connecting());
        assert!(yes(&allowing, save(json!({DECISION: {"option": ALLOW}}))));
        let connects = json!({DECISION: {"option": "picked"}, new_items("picked"): {"option": PRIVATE}});
        assert!(yes(&connecting, save(connects)));
        for question in [&allowing, &connecting] {
            assert!(!yes(question, save(json!({DECISION: {"option": DENY}}))));
            assert!(!yes(question, json!({"answer": "dismiss"})));
        }
    }

    /// pi.nvim asks one thing after another: Return on the first option of each is a no, and a second step dismissed is
    /// "not now".
    #[test]
    fn a_dialog_connects_only_after_both_choices() {
        let question = connecting();
        let respond =
            |steps: rpc::Steps, answer: serde_json::Value| steps.respond(&question, answer.as_object().unwrap());
        let read = |next: rpc::Next| match next {
            rpc::Next::Answered(answer) => read_answer(&question.check(answer).unwrap()).unwrap(),
            rpc::Next::Ask(steps) => panic!("asks {}", steps.dialog(&question, "d")),
        };
        let first = rpc::Steps::new(&question);
        let options = first.dialog(&question, "d")["options"].clone();
        let denied = respond(first.clone(), json!({"value": options[0]}));
        assert_eq!(read(denied), Some(Decided::Answer(Answer::Denied)));
        let rpc::Next::Ask(second) = respond(first, json!({"value": options[3]})) else {
            panic!("asks about new items")
        };
        let options = second.dialog(&question, "d")["options"].clone();
        assert_eq!(read(respond(second.clone(), json!({"cancelled": true}))), None);
        let connected = respond(second, json!({"value": options[0]}));
        assert!(
            matches!(read(connected), Some(Decided::Connect(exchange)) if !exchange.share_new_items),
            "{options}"
        );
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
