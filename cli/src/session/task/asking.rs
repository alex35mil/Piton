//! The session task's side of its questions (`questions.rs`): what each asks as it shows, sending it to every client, and
//! taking an answer from either protocol.

use super::*;
use crate::{
    agent::{
        block::{self, Connecting, ScopeFiles},
        command_question,
    },
    session::{
        question::{
            Owner, Question,
            answer::{Answer, Checked, Unfit},
            extension,
        },
        questions::{Refused, Rendered, Responded, Showed, Taken},
    },
};

impl SessionTask {
    /// A question waits its turn, and shows at once when it's its own.
    pub(super) fn enqueue(&mut self, ask: Ask) {
        self.enqueue_of(ask, Owner::Run);
    }

    fn enqueue_of(&mut self, ask: Ask, owner: Owner) {
        crate::log!("session {}: asking a {} question", lock(&self.shared).key, ask.kind());
        self.questions.enqueue(ask, self.in_run(owner));
        self.ask_next();
        self.sync_shared();
        self.publish_view_state();
    }

    /// Whether a question of `owner`'s is the run's now, so it ends with it.
    fn in_run(&self, owner: Owner) -> bool {
        match owner {
            Owner::Run => self.replay.run_active(),
            Owner::Command => false,
        }
    }

    /// Whether a question of `owner`'s comes too late: the user aborted the run, which asks nothing more. pi's abort waits
    /// for the run, and the run for its answer.
    pub(super) fn aborted(&self, owner: Owner) -> bool {
        match owner {
            Owner::Run => self.replay.aborting(),
            Owner::Command => false,
        }
    }

    /// Code in pi's process asks a form. One that comes too late is dropped: its asker hears it closed.
    pub(super) fn ask_form(&mut self, asked: crate::agent::form::Asked, owner: Owner) {
        if !self.aborted(owner) {
            self.enqueue_of(Ask::Form(asked), owner);
        }
    }

    /// pi asks `dialog`, in its record `line`: it waits its turn like every question.
    pub(super) fn enqueue_pi(
        &mut self,
        dialog: extension::Dialog,
        record: &Map<String, Value>,
        line: Arc<str>,
        owner: Owner,
    ) {
        let expires = record
            .get("timeout")
            .and_then(Value::as_u64)
            .map(|ms| Instant::now() + Duration::from_millis(ms));
        let ask = Ask::Extension(PiDialog { dialog, line, expires });
        self.questions.enqueue(ask, self.in_run(owner));
    }

    /// Shows the next question when it's another one's turn. Called after everything that can change whose it is.
    pub(super) fn ask_next(&mut self) {
        // Out of the task while its questions are rendered from the rest of it.
        let mut questions = std::mem::take(&mut self.questions);
        let showed = questions.next(Instant::now(), self.config.approval_timeout, |ask| self.render(ask));
        self.questions = questions;
        if let Some(Showed { dialog, first }) = showed {
            self.send_dialog(&dialog);
            if first && let Some(shown) = self.questions.view() {
                self.tell_asked(&shown);
            }
        }
    }

    /// A question's dialog, to every attached client.
    fn send_dialog(&self, dialog: &Arc<str>) {
        for tx in self.clients.values() {
            let _ = tx.send(Frame::Record(dialog.clone()));
        }
    }

    /// What `ask` asks now; none when it's answered without asking.
    fn render(&self, ask: Ask) -> Option<(Ask, Rendered)> {
        let mut review = None;
        let (ask, question) = match ask {
            Ask::Protected(change) => {
                let question = match &change {
                    PendingChange::Write(write) => {
                        // The file as it is now, so the diff is against what the write replaces.
                        let before = std::fs::read_to_string(&write.path).ok();
                        let change =
                            crate::agent::write_review(&write.path, write.controls, before.as_deref(), &write.content);
                        crate::agent::write_question(review.insert(change), write.controls)
                    }
                    PendingChange::Delete(delete) => {
                        let entry = crate::agent::Entry::at(&delete.path);
                        crate::agent::delete_question(&delete.path, delete.controls, entry.as_ref())
                    }
                    PendingChange::Rename(rename) => crate::agent::rename_question(
                        &rename.from,
                        rename.from_controls,
                        &rename.to,
                        rename.to_controls,
                    ),
                };
                (Ask::Protected(change), question)
            }
            Ask::Command(command) => {
                let question = command.question.question();
                (Ask::Command(command), question)
            }
            Ask::Process(process) => {
                // The stream may have opened or closed since it was queued: decide liftability now.
                let process = self.refresh_live(process);
                let question = block::process_question(
                    &process.process,
                    &process.refusal,
                    &process.live,
                    process.offer.as_ref(),
                    &self.scope_files()?,
                );
                (Ask::Process(process), question)
            }
            Ask::Network(network) => {
                let who = network
                    .waiting
                    .first()
                    .map_or(Connecting::Command(None), |first| self.who(&first.user));
                let question = block::network_question(&who, &network.to, &self.scope_files()?);
                (Ask::Network(network), question)
            }
            // The user allowed deletes for the session while it waited: answered without asking.
            Ask::Worker(asked) if self.worker_deletes_allowed && asked.covered_by_session() => {
                asked.approve_for_session();
                return None;
            }
            Ask::Worker(asked) => {
                let question = asked.question();
                (Ask::Worker(asked), question)
            }
            Ask::SessionStart(asked) => {
                let question = asked.question();
                (Ask::SessionStart(asked), question)
            }
            Ask::Lift(lift) => {
                let question = crate::agent::lift::question(&lift.targets, &lift.reason);
                (Ask::Lift(lift), question)
            }
            Ask::Form(asked) => {
                let question = asked.question();
                (Ask::Form(asked), question)
            }
            Ask::Extension(pi) => {
                let question: Question = pi.dialog.question();
                (Ask::Extension(pi), question)
            }
        };
        Some((ask, Rendered { question, review }))
    }

    /// Where this session's "always" answers save: sandboxed sessions only, which are the ones that ask with them.
    fn scope_files(&self) -> Option<ScopeFiles> {
        let files = self.commands.as_ref()?.scope_files();
        files
            .inspect_err(|e| crate::log!("session {}: a question can't be asked: {e}", lock(&self.shared).key))
            .ok()
    }

    /// A `view` client's answer to question `id` (`session.answer`).
    pub(super) fn answer_question(&mut self, id: &str, answer: Answer) -> Result<(), Refused> {
        let (taken, checked) = self.questions.answer(id, answer)?;
        let done = self.answer(taken, &checked).map_err(Refused::from);
        self.after_answer();
        done
    }

    /// An `rpc` client's answer to a dialog (`extension_ui_response`): whether pi takes it, since it's pi's own.
    pub(super) fn respond(&mut self, response: &Map<String, Value>) -> bool {
        let Some(dialog) = response.get("id").and_then(Value::as_str) else {
            return false;
        };
        let for_pi = match self.questions.respond(dialog, response) {
            // Already answered by another client, expired, or unknown: pi would ignore it.
            Responded::Unknown => return false,
            Responded::Step(next) => {
                if let Some(next) = next {
                    self.send_dialog(&next);
                }
                false
            }
            Responded::Answered(taken, checked) => {
                if let Err(unfit) = self.answer(taken, &checked) {
                    let key = lock(&self.shared).key;
                    crate::log!("session {key}: an answer wasn't taken: {unfit}");
                    // The client closed the dialog as it answered.
                    if let Some(dialog) = self.questions.dialog() {
                        self.send_dialog(&dialog);
                    }
                }
                false
            }
            Responded::Reviewed(taken) => {
                match taken.into_ask() {
                    Ask::Protected(PendingChange::Write(write)) => {
                        self.finish_protected_write(write, crate::agent::read_review_answer(response));
                    }
                    // Only a write has a review of its own; pi's are pi's dialogs.
                    Ask::Protected(PendingChange::Delete(_) | PendingChange::Rename(_))
                    | Ask::Command(_)
                    | Ask::Process(_)
                    | Ask::Network(_)
                    | Ask::Worker(_)
                    | Ask::SessionStart(_)
                    | Ask::Lift(_)
                    | Ask::Form(_)
                    | Ask::Extension(_) => {}
                }
                false
            }
            Responded::Pi => true,
        };
        self.after_answer();
        for_pi
    }

    /// A question was answered, or asks its next step: the next may show, and every client sees it.
    fn after_answer(&mut self) {
        self.ask_next();
        // The status first, then the state with it: the question closes in every client.
        self.sync_shared();
        self.publish_view_state();
    }

    /// The user's answer, in the terms of the question's kind. One the kind doesn't take leaves the question open.
    fn answer(&mut self, taken: Taken, answer: &Checked) -> Result<(), Unfit> {
        // Read before the question is taken apart: a refusal puts it back whole.
        let (ask, place) = taken.split();
        let refused = match ask {
            Ask::Protected(change) => self.answer_protected(change, answer).map_err(|refused| {
                let (change, unfit) = *refused;
                (Ask::Protected(change), unfit)
            }),
            Ask::Command(command) => match command_question::read_answer(answer) {
                Ok(answer) => {
                    self.decide_command(*command, answer);
                    Ok(())
                }
                Err(unfit) => Err((Ask::Command(command), unfit)),
            },
            Ask::Process(process) => match block::read_process_answer(answer) {
                Ok(answer) => {
                    self.answer_process(process, answer);
                    Ok(())
                }
                Err(unfit) => Err((Ask::Process(process), unfit)),
            },
            Ask::Network(network) => match block::read_network_answer(answer) {
                Ok(answer) => {
                    self.answer_network(network, answer);
                    Ok(())
                }
                Err(unfit) => Err((Ask::Network(network), unfit)),
            },
            Ask::Worker(asked) => match asked.answer(answer) {
                Ok(crate::agent::workers::Answered::ForSession) => {
                    self.worker_deletes_allowed = true;
                    Ok(())
                }
                Ok(crate::agent::workers::Answered::Done) => Ok(()),
                Err(refused) => {
                    let (asked, unfit) = *refused;
                    Err((Ask::Worker(asked), unfit))
                }
            },
            Ask::SessionStart(asked) => match crate::agent::session_starts::read_answer(answer) {
                Ok(answer) => {
                    asked.answer(answer);
                    Ok(())
                }
                Err(unfit) => Err((Ask::SessionStart(asked), unfit)),
            },
            Ask::Lift(lift) => match crate::agent::lift::read_answer(answer) {
                Ok(answer) => {
                    self.answer_lift(lift, answer);
                    Ok(())
                }
                Err(unfit) => Err((Ask::Lift(lift), unfit)),
            },
            Ask::Form(asked) => match crate::agent::form::read_answer(answer) {
                Ok(answer) => {
                    asked.answer(answer);
                    Ok(())
                }
                Err(unfit) => Err((Ask::Form(asked), unfit)),
            },
            Ask::Extension(pi) => match pi.dialog.response(answer) {
                Ok(response) => {
                    self.write_to_pi(&response);
                    Ok(())
                }
                Err(unfit) => Err((Ask::Extension(pi), unfit)),
            },
        };
        refused.map_err(|(ask, unfit)| {
            self.questions.put_back(place.with(ask));
            unfit
        })
    }

    /// Drops questions whose asker stopped waiting, and ends the showing one when it can't be answered any more; then
    /// the next shows.
    pub(super) fn settle(&mut self) {
        let ended = self.questions.settle();
        self.after_ended(ended);
    }

    /// A question ended unanswered (its kind told its asker), and the next shows.
    pub(super) fn after_ended(&mut self, ended: Option<Ended>) {
        self.log_ended(ended);
        self.after_answer();
    }

    pub(super) fn log_ended(&self, ended: Option<Ended>) {
        let Some(Ended { kind, why, .. }) = ended else { return };
        let key = lock(&self.shared).key;
        let how = match why {
            Unanswered::RunEnded => "ended with the run",
            Unanswered::TimedOut => "timed out",
            Unanswered::AskerLeft => "was withdrawn",
        };
        crate::log!("session {key}: a {kind} question {how}");
    }

    /// A worker operation's question: answered "for this session" at once when the user allowed deletes earlier
    /// in this session; otherwise asked in its turn.
    pub(super) fn worker_question(&mut self, asked: crate::agent::workers::Asked) {
        if self.worker_deletes_allowed && asked.covered_by_session() {
            asked.approve_for_session();
            return;
        }
        self.enqueue(Ask::Worker(asked));
    }
}
