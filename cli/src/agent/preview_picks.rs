//! A session's agent needs the user to pick one of a preview's variants (`preview_pick`): an input question about the
//! newest revision of the preview it names, which the apps also answer in the Review Panel. It never times out, and it
//! says only which design the user wants: it approves nothing. The user's drafts on that preview go to the agent with the
//! answer.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::oneshot;

use crate::{
    daemon::Daemon,
    previews::PickedFrom,
    session::{
        SessionCmd, SessionKey,
        question::{
            Asker, Choice, Choosable, Class, Field, Input, Offer, Picked, Question, Subject,
            answer::{Checked, Given, Kind, Unfit},
        },
    },
};

/// The question's one field: the variant, by its name, or the user's own words. The apps answer it from the panel.
const VARIANT: &str = "variant";

/// The request on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewPick {
    /// The preview's.
    pub title: String,
    /// One line.
    pub question: String,
}

/// The user's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickAnswer {
    Picked(PickedVariant),
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PickedVariant {
    /// A variant, by its name.
    Variant(String),
    /// None of them as it is: what the user wants, in their words.
    Own(String),
}

/// The pick in the session's queue. Dropping it closes its reply: it closed unanswered.
#[derive(Debug)]
pub struct Asked {
    from: PickedFrom,
    question: String,
    reply: oneshot::Sender<PickAnswer>,
}

impl Asked {
    fn new(from: PickedFrom, question: String) -> (Self, oneshot::Receiver<PickAnswer>) {
        let (reply, answer) = oneshot::channel();
        (Self { from, question, reply }, answer)
    }

    pub fn question(&self) -> Question {
        let PickedFrom { on, title, variants } = &self.from;
        Question {
            class: Class::Input,
            title: self.question.clone(),
            asker: Asker::Agent { reason: None },
            subject: Some(Subject::Preview {
                preview: on.preview,
                revision: on.revision,
                title: title.clone(),
            }),
            notes: Vec::new(),
            details: Vec::new(),
            link: None,
            fields: vec![Field {
                id: VARIANT.into(),
                label: String::new(),
                input: Input::Choice(Choice {
                    options: variants.iter().map(|name| Choosable::new(name, name)).collect(),
                    chosen: None,
                    own: true,
                }),
            }],
            answers: vec![Offer::Send.labeled("Send"), Offer::Dismiss.labeled("Skip")],
        }
    }

    pub fn abandoned(&self) -> bool {
        self.reply.is_closed()
    }

    pub fn answer(self, answer: PickAnswer) {
        let _ = self.reply.send(answer);
    }
}

/// The user's answer to a pick's question.
pub fn read_answer(answer: &Checked) -> Result<PickAnswer, Unfit> {
    match answer.answer {
        Kind::Send => match answer.fields().get(VARIANT) {
            Some(Given::Picked(Picked::Option(name))) => Ok(PickAnswer::Picked(PickedVariant::Variant(name.clone()))),
            Some(Given::Picked(Picked::Own(text))) => {
                Ok(PickAnswer::Picked(PickedVariant::Own(text.trim().to_string())))
            }
            Some(Given::Text(_) | Given::Chosen(_) | Given::Settings(_)) => Err(Unfit::NotAValue(VARIANT.into())),
            None => Err(Unfit::Missing(VARIANT.into())),
        },
        Kind::Dismiss => Ok(PickAnswer::Skipped),
        other
        @ (Kind::Once | Kind::UntilSettled | Kind::Session | Kind::Always | Kind::Deny | Kind::Yes | Kind::No) => {
            Err(Unfit::NotOffered(other))
        }
    }
}

/// What the agent's tool gets back, one line.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
// Their names on the wire.
#[allow(clippy::enum_variant_names)]
pub enum PreviewPickResponse {
    PreviewPicked {
        choice: PickedVariant,
        #[serde(skip_serializing_if = "Option::is_none")]
        comments: Option<PickComments>,
    },
    /// The user chose not to say.
    PreviewPickSkipped,
    /// It closed unanswered: its run was cancelled or ended, or the session did.
    PreviewPickClosed,
    /// It wasn't asked.
    PreviewPickRefused { message: String },
}

/// The comments that came with the choice: what a sent message has.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PickComments {
    pub text: String,
    /// pi's image blocks.
    pub images: Vec<Value>,
}

/// Asks `session`'s user. Dropping the future (the agent stopped waiting) withdraws the question.
pub async fn serve(daemon: &Arc<Daemon>, session: SessionKey, request: PreviewPick) -> PreviewPickResponse {
    let refused = |message: String| PreviewPickResponse::PreviewPickRefused { message };
    let question = request.question.trim().to_string();
    if question.is_empty() || question.contains('\n') {
        return refused("the question needs one line of text".into());
    }
    let from = {
        let daemon = daemon.clone();
        tokio::task::spawn_blocking(move || daemon.picked_from(session, &request.title)).await
    };
    let from = match from
        .map_err(|e| e.to_string())
        .and_then(|r| r.map_err(|e| e.to_string()))
    {
        Ok(from) => from,
        Err(message) => return refused(message),
    };
    let preview = from.on.preview;
    let Some(handle) = daemon.session(session) else {
        return PreviewPickResponse::PreviewPickClosed;
    };
    let (asked, answer) = Asked::new(from, question);
    if handle.tx.send(SessionCmd::Pick { asked }).is_err() {
        return PreviewPickResponse::PreviewPickClosed;
    }
    // Wakes the session when the agent stops waiting, so the question leaves every client at once.
    let _wake = super::socket::WakeOnDrop(handle.tx.clone());
    match answer.await {
        Ok(PickAnswer::Picked(choice)) => {
            // The choice counts without them: they stay drafts, to send.
            let comments = daemon.take_comments(preview).await.unwrap_or_else(|e| {
                crate::log!("session {session}: the comments on preview {preview} didn't go with the pick: {e}");
                None
            });
            PreviewPickResponse::PreviewPicked {
                choice,
                comments: comments.map(|written| PickComments {
                    text: written.text,
                    images: written.images,
                }),
            }
        }
        Ok(PickAnswer::Skipped) => PreviewPickResponse::PreviewPickSkipped,
        Err(_) => PreviewPickResponse::PreviewPickClosed,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::previews::RevisionRef;

    fn asked() -> (Asked, oneshot::Receiver<PickAnswer>) {
        let from = PickedFrom {
            on: RevisionRef {
                preview: 3,
                revision: 2,
            },
            title: "Settings".into(),
            variants: vec!["Cards".into(), "List".into()],
        };
        Asked::new(from, "Which one?".into())
    }

    /// It says which design, and nothing else: no approval's answer fits it.
    #[test]
    fn a_pick_is_an_input_question_about_its_revision() {
        let (asked, mut answer) = asked();
        let question = asked.question();
        assert_eq!(question.class, Class::Input);
        assert_eq!(
            serde_json::to_value(&question.subject).unwrap(),
            json!({"kind": "preview", "preview": 3, "revision": 2, "title": "Settings"})
        );
        assert_eq!(question.plain_yes(), None, "a notification can't pick");
        let read = |answer: Value| read_answer(&question.check(serde_json::from_value(answer).unwrap())?);
        let picked = |given: Value| read(json!({"answer": "send", "fields": {"variant": given}}));
        assert_eq!(
            picked(json!({"own": " A with B's header "})),
            Ok(PickAnswer::Picked(PickedVariant::Own("A with B's header".into())))
        );
        assert!(picked(json!({"option": "Table"})).is_err());
        assert!(read(json!({"answer": "send"})).is_err(), "nothing picked");
        assert_eq!(read(json!({"answer": "once"})), Err(Unfit::NotOffered(Kind::Once)));
        assert_eq!(read(json!({"answer": "dismiss"})), Ok(PickAnswer::Skipped));
        asked.answer(picked(json!({"option": "List"})).unwrap());
        let PickAnswer::Picked(choice) = answer.try_recv().unwrap() else {
            panic!("picked")
        };
        assert_eq!(
            serde_json::to_value(PreviewPickResponse::PreviewPicked { choice, comments: None }).unwrap(),
            json!({"type": "preview_picked", "choice": {"variant": "List"}})
        );
    }
}
