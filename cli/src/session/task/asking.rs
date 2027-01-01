//! The session task's side of its questions (`questions.rs`): what each asks as it shows, sending it to every client, and
//! taking an answer from either protocol.
//!
//! **Denying** is one rule for every approval, kept here: with a reason, the asker gets it and the run goes on; without
//! one, the run stops. With no run going on, a denial only refuses the action. A question that ends unanswered isn't a
//! denial.

use super::*;
use crate::{
    agent::{
        ReviewAnswer, agreement_question,
        approval::{self, ApprovalOutcome, ApprovalRequest},
        block::{self, Connecting, ScopeFiles},
        command_question,
    },
    session::{
        question::{
            Class, Owner, Question,
            answer::{Answer, Checked, Kind, Unfit},
            extension,
        },
        questions::{Changes, PendingApproval, Refused, Rendered, Responded, Showed, Taken},
    },
};

/// Whether `answer` to a question of `class` stops the run: an approval denied without a reason.
fn stops_the_run(class: Class, answer: &Checked) -> bool {
    match (class, answer.answer) {
        (Class::Approval, Kind::Deny) => answer.reason.is_none(),
        (
            Class::Approval,
            Kind::Once
            | Kind::UntilSettled
            | Kind::Session
            | Kind::Always
            | Kind::Yes
            | Kind::No
            | Kind::Send
            | Kind::Dismiss,
        )
        | (Class::Input | Class::Notice, _) => false,
    }
}

impl SessionTask {
    /// A question waits its turn, and shows at once when it's its own.
    pub(super) fn enqueue(&mut self, ask: Ask) {
        self.enqueue_of(ask, Owner::Run);
    }

    fn enqueue_of(&mut self, ask: Ask, owner: Owner) {
        let ask = match self.aborted(owner) {
            true => ask.too_late(),
            false => Some(ask),
        };
        let Some(ask) = ask else { return };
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

    /// Code in pi's process asks a form.
    pub(super) fn ask_form(&mut self, asked: crate::agent::form::Asked, owner: Owner) {
        self.enqueue_of(Ask::Form(asked), owner);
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
        let mut changes = Changes::None;
        let (ask, question) = match ask {
            Ask::Protected(mut change) => {
                let question = match &mut change {
                    PendingChange::Write(write) => {
                        // The file as it is now, so the diff is against what the write replaces.
                        let before = crate::agent::read_file(&write.root, &write.path).ok().flatten();
                        let review =
                            crate::agent::write_review(&write.path, write.controls, before.as_deref(), &write.content);
                        let question = crate::agent::write_question(&review, write.controls);
                        changes = match &write.private {
                            None => Changes::Review(review),
                            // Only the daemon writes a private file: pi.nvim's diff view would write it itself.
                            Some(_) => Changes::Together {
                                diffs: crate::agent::save::diff(&write.path, before.as_deref(), &write.content),
                                changes: vec![review.proposed()],
                            },
                        };
                        write.shown = before;
                        question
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
            Ask::Agreement(asked) => {
                let question = asked.question();
                (Ask::Agreement(asked), question)
            }
            Ask::SourceUpdate(asked) => {
                let question = asked.question();
                (Ask::SourceUpdate(asked), question)
            }
            Ask::ProjectApp(asked) => {
                let question = asked.question();
                (Ask::ProjectApp(asked), question)
            }
            Ask::Lift(lift) => {
                let question = crate::agent::lift::question(&lift.targets, &lift.reason);
                (Ask::Lift(lift), question)
            }
            // The user allowed the same for the session while it waited: answered without asking.
            Ask::Approval(approval) if self.approved_for_session(&approval.request) => {
                let _ = approval.reply.send(ApprovalOutcome::Approved);
                return None;
            }
            Ask::Approval(approval) => {
                changes = approval.request.review().map_or(Changes::None, Changes::Review);
                let question = approval.request.question(self.scope_files().as_ref());
                (Ask::Approval(approval), question)
            }
            Ask::Save(pending) => {
                let question = pending.save.question();
                changes = Changes::Together {
                    changes: pending.save.changes(),
                    diffs: pending.save.diffs(),
                };
                (Ask::Save(pending), question)
            }
            Ask::Form(asked) => {
                let question = asked.question();
                (Ask::Form(asked), question)
            }
            Ask::Pick(asked) => {
                let question = asked.question();
                (Ask::Pick(asked), question)
            }
            Ask::Extension(pi) => {
                let question: Question = pi.dialog.question();
                changes = pi.dialog.review().cloned().map_or(Changes::None, Changes::Review);
                (Ask::Extension(pi), question)
            }
        };
        Some((ask, Rendered { question, changes }))
    }

    /// Where this session's "always" answers save.
    fn scope_files(&self) -> Option<ScopeFiles> {
        ScopeFiles::of(&self.config.paths, &self.source)
            .inspect_err(|e| crate::log!("session {}: an answer can't be saved: {e}", lock(&self.shared).key))
            .ok()
    }

    /// A `view` client's answer to question `id` (`session.answer`).
    pub(super) fn answer_question(&mut self, id: &str, answer: Answer) -> Result<(), Refused> {
        let (taken, checked) = self.questions.answer(id, answer)?;
        let done = self.answer(taken, &checked).map_err(Refused::from);
        self.after_answer();
        done
    }

    /// A plain yes to question `id` (`session.approve`): its first answer, as it was asked.
    pub(super) fn approve_question(&mut self, id: &str) -> Result<(), Refused> {
        let yes = self.questions.plain_yes(id)?;
        self.answer_question(id, yes)
    }

    /// Stops the run going on, as the user's abort does: its calls end, and what they asked with them.
    fn stop_run(&mut self) {
        if self.replay.run_active() && !self.replay.aborting() {
            crate::log!(
                "session {}: denied without a reason: stopping the run",
                lock(&self.shared).key
            );
            self.send_to_pi(&json!({"type": "abort"}));
        }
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
                let answer = crate::agent::read_review_answer(response);
                let stops = answer.says_only_no();
                let says_yes = match &answer {
                    ReviewAnswer::Accepted | ReviewAnswer::Applied { .. } => true,
                    ReviewAnswer::Rejected { .. } => false,
                };
                let Some(taken) = self.still_there(taken, says_yes) else {
                    self.after_answer();
                    return false;
                };
                match taken.into_ask() {
                    Ask::Protected(PendingChange::Write(write)) => self.finish_protected_write(write, answer.into()),
                    Ask::Approval(approval) => {
                        let _ = approval.reply.send(answer.into());
                    }
                    // Only a write and an approval of a change have a review; pi's are pi's dialogs, and a save's diffs
                    // are text.
                    Ask::Protected(PendingChange::Delete(_) | PendingChange::Rename(_))
                    | Ask::Command(_)
                    | Ask::Process(_)
                    | Ask::Network(_)
                    | Ask::Worker(_)
                    | Ask::SessionStart(_)
                    | Ask::SourceUpdate(_)
                    | Ask::Agreement(_)
                    | Ask::ProjectApp(_)
                    | Ask::Lift(_)
                    | Ask::Save(_)
                    | Ask::Form(_)
                    | Ask::Pick(_)
                    | Ask::Extension(_) => {}
                }
                if stops {
                    self.stop_run();
                }
                false
            }
            Responded::Pi => true,
        };
        self.after_answer();
        for_pi
    }

    /// `taken`, unless a yes to it came for a checkout that isn't there any more: the user may have thought about it for long.
    /// Then its asker hears that, and so does the user.
    fn still_there(&mut self, taken: Taken, says_yes: bool) -> Option<Taken> {
        let refusal = match says_yes && taken.ask().is_about_the_checkout() {
            true => self.basis.folders_stay().err(),
            false => None,
        };
        let Some(refusal) = refusal else {
            return Some(taken);
        };
        crate::log!("session {}: an answer wasn't taken: {refusal}", lock(&self.shared).key);
        if let Some(refused) = taken.into_ask().replaced() {
            self.tell_calls(&refused);
        }
        self.show_notice(format!("Your answer wasn't taken: {refusal}"));
        None
    }

    /// A question was answered, or asks its next step: the next may show, and every client sees it.
    fn after_answer(&mut self) {
        self.ask_next();
        // The status first, then the state with it: the question closes in every client.
        self.sync_shared();
        self.publish_view_state();
    }

    /// The user's answer, in the terms of the question's kind, and what a denial does to the run. One the kind doesn't
    /// take leaves the question open.
    fn answer(&mut self, taken: Taken, answer: &Checked) -> Result<(), Unfit> {
        let says_yes = match taken.ask() {
            Ask::Agreement(_) => agreement_question::says_yes(answer),
            Ask::Protected(_)
            | Ask::Command(_)
            | Ask::Process(_)
            | Ask::Network(_)
            | Ask::Worker(_)
            | Ask::SessionStart(_)
            | Ask::SourceUpdate(_)
            | Ask::ProjectApp(_)
            | Ask::Lift(_)
            | Ask::Approval(_)
            | Ask::Save(_)
            | Ask::Form(_)
            | Ask::Pick(_)
            | Ask::Extension(_) => match answer.answer {
                Kind::Once | Kind::UntilSettled | Kind::Session | Kind::Always | Kind::Yes | Kind::Send => true,
                Kind::Deny | Kind::No | Kind::Dismiss => false,
            },
        };
        let Some(taken) = self.still_there(taken, says_yes) else {
            return Ok(());
        };
        // Read before the question is taken apart: a refusal puts it back whole.
        let (ask, place) = taken.split();
        let stops = stops_the_run(ask.class(), answer);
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
            Ask::Agreement(asked) => match crate::agent::agreement_question::read_answer(answer) {
                Ok(answer) => {
                    asked.answer(answer);
                    Ok(())
                }
                Err(unfit) => Err((Ask::Agreement(asked), unfit)),
            },
            Ask::SourceUpdate(asked) => match crate::agent::source_updates::read_answer(answer) {
                Ok(answer) => {
                    asked.answer(answer);
                    Ok(())
                }
                Err(unfit) => Err((Ask::SourceUpdate(asked), unfit)),
            },
            Ask::ProjectApp(asked) => match crate::agent::project_apps::read_answer(answer) {
                Ok(answer) => {
                    asked.answer(answer);
                    Ok(())
                }
                Err(unfit) => Err((Ask::ProjectApp(asked), unfit)),
            },
            Ask::Lift(lift) => match crate::agent::lift::read_answer(answer) {
                Ok(answer) => {
                    self.answer_lift(lift, answer);
                    Ok(())
                }
                Err(unfit) => Err((Ask::Lift(lift), unfit)),
            },
            Ask::Approval(approval) => match approval::read_answer(&approval.request, answer) {
                Ok(answer) => {
                    self.answer_approval(approval, answer);
                    Ok(())
                }
                Err(unfit) => Err((Ask::Approval(approval), unfit)),
            },
            Ask::Save(pending) => match crate::agent::read_change_answer(answer) {
                Ok(answer) => {
                    self.finish_save(pending, answer);
                    Ok(())
                }
                Err(unfit) => Err((Ask::Save(pending), unfit)),
            },
            Ask::Form(asked) => match crate::agent::form::read_answer(answer) {
                Ok(answer) => {
                    asked.answer(answer);
                    Ok(())
                }
                Err(unfit) => Err((Ask::Form(asked), unfit)),
            },
            Ask::Pick(asked) => match crate::agent::preview_picks::read_answer(answer) {
                Ok(answer) => {
                    asked.answer(answer);
                    Ok(())
                }
                Err(unfit) => Err((Ask::Pick(asked), unfit)),
            },
            Ask::Extension(pi) => match pi.dialog.response(answer) {
                Ok(response) => {
                    self.write_to_pi(&response);
                    Ok(())
                }
                Err(unfit) => Err((Ask::Extension(pi), unfit)),
            },
        };
        match refused {
            Ok(()) => {
                if stops {
                    self.stop_run();
                }
                Ok(())
            }
            Err((ask, unfit)) => {
                self.questions.put_back(place.with(ask));
                Err(unfit)
            }
        }
    }

    /// Drops questions whose asker stopped waiting, and ends the showing one when it can't be answered any more; then
    /// the next shows.
    pub(super) fn settle(&mut self) {
        let ended = self.questions.settle();
        self.after_ended(ended);
    }

    /// A question ended unanswered (its kind told its asker), and the next shows.
    pub(super) fn after_ended(&mut self, ended: Option<Ended>) {
        if let Some(refused) = ended.as_ref().and_then(|ended| ended.refused.as_ref()) {
            self.tell_calls(refused);
        }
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
            Unanswered::Replaced => "was about a checkout that isn't there any more",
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

    /// Something code in pi's process asks to approve: approved at once when the user allowed the same for this session,
    /// otherwise asked in its turn.
    pub(super) fn approval(&mut self, request: ApprovalRequest, reply: oneshot::Sender<ApprovalOutcome>) {
        if self.approved_for_session(&request) {
            let _ = reply.send(ApprovalOutcome::Approved);
            return;
        }
        self.enqueue(Ask::Approval(PendingApproval { request, reply }));
    }

    fn approved_for_session(&self, request: &ApprovalRequest) -> bool {
        let scope = request.session.as_ref();
        scope.is_some_and(|scope| self.approved.contains(&scope.key))
    }

    /// The user's answer to an approval. "Always" approves the same for this session too, so what waits already isn't
    /// asked again; a rule that can't be saved leaves that much.
    fn answer_approval(&mut self, pending: PendingApproval, answer: approval::Answer) {
        use crate::agent::answer::Once;
        let key = lock(&self.shared).key;
        let PendingApproval { request, reply } = pending;
        let title = &request.title;
        let covered = request.session.map(|scope| scope.key);
        let outcome = match answer {
            approval::Answer::Narrowest(Once(())) => {
                crate::log!("session {key}: approved once: {title}");
                ApprovalOutcome::Approved
            }
            approval::Answer::Session(approval::ForSession) => {
                crate::log!("session {key}: approved for the session: {title}");
                self.approved.extend(covered);
                ApprovalOutcome::Approved
            }
            approval::Answer::Always(approval::SavedRules { scope, rules }) => {
                self.approved.extend(covered);
                match scope
                    .file(&self.config.paths, &self.source)
                    .allow_rules(&self.config.paths, &rules)
                {
                    Ok(added) => {
                        crate::log!(
                            "session {key}: approved, and saved {} allow rule(s): {title}",
                            rules.len()
                        );
                        self.tell_rule_added(added);
                    }
                    Err(e) => {
                        crate::log!("session {key}: couldn't save an allow rule: {e}");
                        self.show_notice(format!("Couldn't save the permission rule: {e}"));
                    }
                }
                ApprovalOutcome::Approved
            }
            approval::Answer::Deny(reason) => {
                crate::log!("session {key}: denied: {title}");
                ApprovalOutcome::Denied {
                    reason,
                    notes: Vec::new(),
                }
            }
        };
        let _ = reply.send(outcome);
    }
}
