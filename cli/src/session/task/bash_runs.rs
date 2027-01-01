//! The session task's bash calls run by the daemon (`commands.rs`): running an approved call, the question when one is
//! refused, and the user's decision.

use super::*;
use crate::session::question::Asker;

impl SessionTask {
    /// A run the agent or pi's process asks the daemon for: a bash call is refused unless it's a sandboxed session's
    /// running call; anything a per-command grant matches runs with it; a rerun, or a widened or host run from pi's
    /// process, is asked of the user. A bash call pi hasn't reported is refused only at the `last` look.
    pub(super) fn run_command(
        &mut self,
        request: crate::agent::RunRequest,
        last: bool,
        received: oneshot::Sender<crate::agent::Received>,
    ) {
        use crate::agent::{Received, RunDecision};
        let key = lock(&self.shared).key;
        let (reply, decided) = oneshot::channel();
        let Some(commands) = &self.commands else {
            let _ = reply.send(RunDecision::NotRun {
                reason: "only a sandboxed session runs commands through the daemon".into(),
            });
            let _ = received.send(Received::Taken(decided));
            return;
        };
        match commands.decide(&mut self.calls, &request) {
            commands::First::NotReported => {
                let answer = match last {
                    false => Received::NotReported,
                    true => {
                        let reason = "no such bash call is running".to_string();
                        crate::log!("session {key}: command request refused: {reason}");
                        let _ = reply.send(RunDecision::NotRun { reason });
                        Received::Taken(decided)
                    }
                };
                let _ = received.send(answer);
            }
            commands::First::Decided(decision) => {
                let _ = received.send(Received::Taken(decided));
                match &decision {
                    // Every call runs here; only a widened or host one is worth a line in the daemon log.
                    RunDecision::Run(approved) => match &approved.runtime {
                        crate::agent::Runtime::Session(_) => {}
                        crate::agent::Runtime::Widened { .. } => {
                            crate::log!("session {key}: running a command with its per-command grant");
                        }
                        crate::agent::Runtime::Host { .. } => {
                            crate::log!("session {key}: running a command on the host by its per-command entry");
                        }
                    },
                    RunDecision::NotRun { reason } => crate::log!("session {key}: command request refused: {reason}"),
                }
                let decision = self.with_gate_user(decision);
                let _ = reply.send(decision);
            }
            commands::First::Ask {
                refusals,
                tag,
                note,
                widen,
            } => {
                let _ = received.send(Received::Taken(decided));
                let reason = request.reason.clone();
                let asker = match &request.origin {
                    crate::agent::run::Origin::Pi { .. } => Asker::Extension { reason },
                    crate::agent::run::Origin::BashCall { .. } | crate::agent::run::Origin::Typed { .. } => {
                        Asker::Agent { reason }
                    }
                };
                let question = match commands.question(&request, asker, refusals, note, &widen) {
                    Ok(question) => question,
                    Err(reason) => {
                        let _ = reply.send(RunDecision::NotRun { reason });
                        return;
                    }
                };
                crate::log!("session {key}: asking to run a command outside the sandbox");
                self.enqueue(Ask::Command(Box::new(commands::PendingCommand {
                    question,
                    request,
                    tag,
                    widen,
                    reply,
                })));
            }
        }
    }

    /// A call that failed in the session's own sandbox: asked about when a block recorded for it is one an approved
    /// rerun lifts, otherwise reported to the agent with its blocks.
    pub(super) fn run_failed(
        &mut self,
        request: crate::agent::RunRequest,
        last: bool,
        reply: oneshot::Sender<crate::agent::Failed>,
    ) {
        use crate::agent::Failed;
        let key = lock(&self.shared).key;
        let Some(commands) = &self.commands else {
            let _ = reply.send(Failed::Report {
                blocks: Vec::new(),
                note: None,
            });
            return;
        };
        match commands.after_failure(&mut self.calls, &request, last) {
            commands::AfterFailure::Wait => {
                let _ = reply.send(Failed::Wait);
            }
            commands::AfterFailure::Report { blocks, note } => {
                if !blocks.is_empty() {
                    crate::log!(
                        "session {key}: a command failed on blocks not asked about: {}",
                        blocks.join("; ")
                    );
                }
                let _ = reply.send(Failed::Report { blocks, note });
            }
            commands::AfterFailure::Ask {
                blocks,
                refusals,
                tag,
                note,
            } => {
                let widen = commands::Widen::All;
                let question = match commands.question(&request, Asker::Piton, refusals, note, &widen) {
                    Ok(question) => question,
                    Err(why) => {
                        let _ = reply.send(Failed::Report {
                            blocks,
                            note: Some(why),
                        });
                        return;
                    }
                };
                crate::log!(
                    "session {key}: a command failed on a block; asking to run it again: {}",
                    blocks.join("; ")
                );
                let (decided, decision) = oneshot::channel();
                self.enqueue(Ask::Command(Box::new(commands::PendingCommand {
                    question,
                    request,
                    tag,
                    widen,
                    reply: decided,
                })));
                let _ = reply.send(Failed::Asked { blocks, decision });
            }
        }
    }

    /// The user's decision about a command: save the entry when asked, then run or refuse.
    pub(super) fn decide_command(
        &mut self,
        pending: commands::PendingCommand,
        answer: crate::agent::command_question::Answer,
    ) {
        use crate::agent::{
            RunDecision,
            command_question::{Answer, Target},
        };
        let key = lock(&self.shared).key;
        let where_ = |target: Target| match target {
            Target::Sandbox => "in the sandbox",
            Target::Host => "on the host",
        };
        if let crate::agent::run::Origin::BashCall { call_id, .. } = &pending.request.origin {
            match &answer {
                Answer::Deny(_) => {}
                Answer::Narrowest(_) => self.calls.approve(call_id, false),
                Answer::Session(_) | Answer::Always(_) => self.calls.approve(call_id, true),
            }
        }
        let decision = match answer {
            Answer::Deny(why) => {
                crate::log!("session {key}: the user denied running a command outside the sandbox");
                // The agent mustn't ask again in this run for what the user just declined.
                match &pending.request.origin {
                    crate::agent::run::Origin::BashCall { call_id, .. } => self.calls.decline(call_id),
                    crate::agent::run::Origin::Typed { .. } | crate::agent::run::Origin::Pi { .. } => {}
                }
                RunDecision::NotRun {
                    reason: crate::agent::answer::denied(
                        "the user declined to run it outside the sandbox; don't ask again for this command",
                        why.as_deref(),
                    ),
                }
            }
            Answer::Narrowest(crate::agent::answer::Once(target)) => match &self.commands {
                Some(commands) => {
                    crate::log!("session {key}: the user approved running a command {}", where_(target));
                    RunDecision::Run(Box::new(commands.approved_rerun(
                        &pending.request,
                        &pending.tag,
                        target,
                        &pending.widen,
                    )))
                }
                None => return,
            },
            Answer::Session(target) => match &mut self.commands {
                Some(commands) => {
                    crate::log!(
                        "session {key}: the user approved running a command {} for this session",
                        where_(target)
                    );
                    commands.allow_for_session(&pending.question.command, &pending.widen, target);
                    RunDecision::Run(Box::new(commands.approved_rerun(
                        &pending.request,
                        &pending.tag,
                        target,
                        &pending.widen,
                    )))
                }
                None => return,
            },
            Answer::Always(always) => match &mut self.commands {
                Some(commands) => {
                    let target = always.target;
                    let shown = always.pattern.pattern().to_string();
                    let (note, told) = match commands.persist(always, &pending.widen) {
                        Ok((path, added)) => (
                            format!(" (saved `bash({shown})` in {}; new sessions use it)", path.display()),
                            added.map(|added| added.to_string()),
                        ),
                        Err(e) => (
                            format!(" (couldn't save the entry for `{shown}`: {e})"),
                            Some(format!(
                                "Couldn't save the entry for `{shown}`: {e}; allowed for this session"
                            )),
                        ),
                    };
                    // The session read its saved entries at launch: the exact command stays approved until it ends.
                    commands.allow_for_session(&pending.question.command, &pending.widen, target);
                    crate::log!(
                        "session {key}: the user approved running a command {}{note}",
                        where_(target)
                    );
                    let run = commands.approved_rerun(&pending.request, &pending.tag, target, &pending.widen);
                    if let Some(told) = told {
                        self.show_notice(told);
                    }
                    RunDecision::Run(Box::new(run))
                }
                None => return,
            },
        };
        let decision = self.with_gate_user(decision);
        let _ = pending.reply.send(decision);
    }

    /// A command run in a sandbox with a filtered network gets the gate as its own proxy user, named by its tag, so the
    /// gate decides its connections under its policy and the question names its command, and its time limit stops while
    /// one of them waits for the user. Forgotten when its call ends.
    pub(super) fn with_gate_user(&mut self, decision: crate::agent::RunDecision) -> crate::agent::RunDecision {
        use crate::agent::{RunDecision, Runtime};
        let Some(network) = &mut self.network else {
            return decision;
        };
        match decision {
            RunDecision::Run(mut approved) => {
                match &mut approved.runtime {
                    Runtime::Session(policy) | Runtime::Widened { policy, .. } => {
                        let user = policy.tag.clone();
                        let holds = network.issue(&user, policy);
                        if let Some(limit) = &mut approved.timeout {
                            limit.holds = holds;
                        }
                    }
                    Runtime::Host { .. } => {}
                }
                RunDecision::Run(approved)
            }
            not_run @ RunDecision::NotRun { .. } => not_run,
        }
    }
}
