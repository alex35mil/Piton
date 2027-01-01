//! The session's questions (#416): one queue for everything the user is asked, whatever its kind, pi's own dialogs
//! included.
//!
//! One question shows at a time. The next is the oldest of the first class that has any: approvals, then input questions,
//! then notices ([`Class`]). A question takes the place of a showing one of a later class, so an approval never waits
//! behind something that doesn't time out; that one comes back in its turn, with its id, its deadline, and as far as its
//! steps got. When what it asks changed meanwhile, it's a new question to the user: it keeps only its deadline.
//!
//! ```text
//!   enqueue ──▶ waiting ──next (nothing showing, or a later class)──▶ showing ──answered──▶ (gone)
//!                  ▲  └──asker left──▶ (dropped)                        │  └──another step──▶ showing
//!                  ├──────── an earlier class took its place ◀──────────┤
//!                  └──────── its run ended (process, network) ◀─────────┤
//!                            asker left, timed out, run ended (the rest) ──▶ (gone, told)
//! ```
//!
//! Each kind supplies what it asks (a [`Question`], made by the session, which holds what it names), what it does when it
//! ends unanswered ([`Ask::unanswered`]), and whether its asker stopped waiting ([`Ask::abandoned`]).

use std::{path::PathBuf, sync::Arc};

use serde_json::{Map, Value};
use tokio::{sync::oneshot, time::Instant};

use super::{
    commands,
    file_change::Proposed,
    file_review::ReviewTitle,
    network,
    question::{
        self, Class, Question,
        answer::{Answer, Checked, Unfit},
        extension,
        rpc::{Next, Steps},
    },
};
use crate::{agent, launch::sandbox::grant::LiveLift, project::private_files::PrivateFile};

/// Something the user is asked, of one of the kinds a session asks.
pub enum Ask {
    /// A change to a protected file the agent asked for (`agent.sock` `write`, `delete`, `rename`).
    Protected(PendingChange),
    /// Where a command runs: the agent's rerun request, Piton's own after the call failed on a block, or a run from
    /// pi's process.
    Command(Box<commands::PendingCommand>),
    /// A blocked process that isn't a bash call (an MCP server, an extension, pi).
    Process(commands::ProcessQuestion),
    /// A connection the gate holds, with every connection waiting on the same destination.
    Network(network::NetworkQuestion),
    /// A worker operation's question.
    Worker(agent::workers::Asked),
    /// A chat's agent asks to start a session, or for its permission to.
    SessionStart(agent::session_starts::Asked),
    /// Updating the source's branch after shipping changes protected files.
    SourceUpdate(agent::source_updates::Asked),
    /// What the project's files propose, such as another server for its token.
    Agreement(agent::agreement_question::Asked),
    /// Starting a project app on the host, or in another one's place.
    ProjectApp(Box<agent::project_apps::Asked>),
    /// An explicit lift from code in pi's process.
    Lift(PendingLift),
    /// Anything else code in pi's process asks to approve (`agent.sock` `approve`): a permission prompt, a file review.
    Approval(PendingApproval),
    /// Several files code in pi's process asks to save with one approval (`agent.sock` `save`).
    Save(PendingSave),
    /// A form code in pi's process sent: the agent's `ask` tool, an extension.
    Form(agent::form::Asked),
    /// The agent needs a preview's variant picked.
    Pick(agent::preview_picks::Asked),
    /// pi's own dialog, from an extension: pi takes its answer.
    Extension(PiDialog),
}

/// A dialog pi asked, until it's answered.
#[derive(Debug, Clone)]
pub struct PiDialog {
    pub dialog: extension::Dialog,
    /// pi's record, as pi wrote it: what `rpc` clients get.
    pub line: Arc<str>,
    /// When pi stops waiting (its `timeout` option), counted from when it asked.
    pub expires: Option<Instant>,
}

/// A change to a protected file waiting for the user, one per kind, each with where its outcome goes.
pub enum PendingChange {
    Write(PendingWrite),
    Delete(PendingDelete),
    Rename(PendingRename),
}

/// A protected delete waiting for the user.
pub struct PendingDelete {
    /// The folder the delete walks from without following symlinks.
    pub root: PathBuf,
    /// The entry itself (a symlink, not its target).
    pub path: PathBuf,
    pub controls: agent::Controls,
    pub reply: oneshot::Sender<agent::ChangeOutcome>,
}

/// A protected rename waiting for the user: both ends are protected, each with its own root.
pub struct PendingRename {
    pub from_root: PathBuf,
    pub from: PathBuf,
    pub from_controls: agent::Controls,
    pub to_root: PathBuf,
    pub to: PathBuf,
    pub to_controls: agent::Controls,
    /// Set when Git must never pick up what's renamed to it.
    pub to_private: Option<PrivateFile>,
    pub reply: oneshot::Sender<agent::ChangeOutcome>,
}

impl PendingChange {
    fn kind(&self) -> &'static str {
        match self {
            PendingChange::Write(_) => "write",
            PendingChange::Delete(_) => "delete",
            PendingChange::Rename(_) => "rename",
        }
    }

    fn abandoned(&self) -> bool {
        match self {
            PendingChange::Write(write) => write.reply.is_closed(),
            PendingChange::Delete(delete) => delete.reply.is_closed(),
            PendingChange::Rename(rename) => rename.reply.is_closed(),
        }
    }

    /// Tells the asker it ended unanswered, with `reason` given what didn't happen.
    fn unanswered(self, reason: impl Fn(&str) -> String) {
        match self {
            PendingChange::Write(write) => {
                let _ = write.reply.send(agent::WriteOutcome::Refused {
                    reason: reason("it wasn't written"),
                });
            }
            PendingChange::Delete(delete) => {
                let _ = delete.reply.send(agent::ChangeOutcome::Refused {
                    reason: reason("it wasn't deleted"),
                });
            }
            PendingChange::Rename(rename) => {
                let _ = rename.reply.send(agent::ChangeOutcome::Refused {
                    reason: reason("it wasn't renamed"),
                });
            }
        }
    }
}

/// A protected write waiting for the user, and where the outcome goes.
pub struct PendingWrite {
    /// The folder the write starts from (the checkout, a configuration level, pi's agent directory, a linked file's
    /// folder): it walks from here without following symlinks.
    pub root: PathBuf,
    pub path: PathBuf,
    pub controls: agent::Controls,
    /// Set for a file Git must never pick up: only the daemon writes it, never a client's diff view.
    pub private: Option<PrivateFile>,
    /// What the file held when the question showed its diff; none for a new one.
    pub shown: Option<String>,
    pub content: String,
    pub reply: oneshot::Sender<agent::WriteOutcome>,
}

/// An explicit lift waiting for the user.
pub struct PendingLift {
    pub targets: Vec<LiveLift>,
    pub reason: String,
    pub reply: oneshot::Sender<agent::lift::LiftDecision>,
}

/// An approval waiting for the user.
pub struct PendingApproval {
    pub request: agent::approval::ApprovalRequest,
    pub reply: oneshot::Sender<agent::approval::ApprovalOutcome>,
}

/// Files to save, waiting for the user.
pub struct PendingSave {
    pub save: agent::save::Save,
    pub reply: oneshot::Sender<agent::save::SaveOutcome>,
}

/// Why a question ended without an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unanswered {
    /// The run that asked it settled.
    RunEnded,
    /// No answer within its deadline.
    TimedOut,
    /// Whoever asked stopped waiting (its connection closed).
    AskerLeft,
    /// The user answered, but another folder is where the session's checkout was: the yes wasn't for that one.
    Replaced,
}

impl Ask {
    /// The kind's name, in ids (`piton:<kind>:<random>`) and the daemon log.
    pub fn kind(&self) -> &'static str {
        match self {
            Ask::Protected(change) => change.kind(),
            Ask::Command(_) => "command",
            Ask::Process(_) => "process",
            Ask::Network(_) => "network",
            Ask::Worker(_) => "worker",
            Ask::SessionStart(_) => "start",
            Ask::SourceUpdate(_) => "source_update",
            Ask::Agreement(_) => "agreement",
            Ask::ProjectApp(_) => "project_app",
            Ask::Lift(_) => "lift",
            Ask::Approval(_) => "approval",
            Ask::Save(_) => "save",
            Ask::Form(_) => "form",
            Ask::Pick(_) => "pick",
            Ask::Extension(_) => "extension",
        }
    }

    pub fn class(&self) -> Class {
        match self {
            Ask::Protected(_)
            | Ask::Command(_)
            | Ask::Network(_)
            | Ask::Worker(_)
            | Ask::SessionStart(_)
            | Ask::SourceUpdate(_)
            | Ask::ProjectApp(_)
            | Ask::Lift(_)
            | Ask::Approval(_)
            | Ask::Save(_) => Class::Approval,
            Ask::Form(_) | Ask::Pick(_) | Ask::Extension(_) => Class::Input,
            Ask::Process(_) | Ask::Agreement(_) => Class::Notice,
        }
    }

    /// When it times out, when it first shows at `now`.
    fn deadline(&self, now: Instant, approval: crate::config::Timeout) -> Option<Instant> {
        match (self.class(), self) {
            (Class::Approval, _) => approval.deadline(now),
            (Class::Input | Class::Notice, Ask::Extension(pi)) => pi.expires,
            (
                Class::Input | Class::Notice,
                Ask::Protected(_)
                | Ask::Command(_)
                | Ask::Process(_)
                | Ask::Network(_)
                | Ask::Worker(_)
                | Ask::SessionStart(_)
                | Ask::SourceUpdate(_)
                | Ask::Agreement(_)
                | Ask::ProjectApp(_)
                | Ask::Lift(_)
                | Ask::Approval(_)
                | Ask::Save(_)
                | Ask::Form(_)
                | Ask::Pick(_),
            ) => None,
        }
    }

    /// Whether whoever asked stopped waiting. A network question drops the connections that stopped waiting, and is
    /// abandoned when none is left. pi doesn't say when it drops a dialog early.
    fn abandoned(&mut self) -> bool {
        match self {
            Ask::Protected(change) => change.abandoned(),
            Ask::Command(command) => command.reply.is_closed(),
            Ask::Process(_) | Ask::Extension(_) => false,
            Ask::Network(network) => network.prune(),
            Ask::Worker(asked) => asked.abandoned(),
            Ask::SessionStart(asked) => asked.abandoned(),
            Ask::SourceUpdate(asked) => asked.abandoned(),
            Ask::Agreement(asked) => asked.abandoned(),
            Ask::ProjectApp(asked) => asked.abandoned(),
            Ask::Lift(lift) => lift.reply.is_closed(),
            Ask::Approval(approval) => approval.reply.is_closed(),
            Ask::Save(save) => save.reply.is_closed(),
            Ask::Form(asked) => asked.abandoned(),
            Ask::Pick(asked) => asked.abandoned(),
        }
    }

    /// Whether it ends with the run that asked it: code of the run's waits on it. A connection and a block outlive it.
    fn ends_with_run(&self) -> bool {
        match self {
            Ask::Protected(_)
            | Ask::Command(_)
            | Ask::Worker(_)
            | Ask::SessionStart(_)
            | Ask::SourceUpdate(_)
            | Ask::ProjectApp(_)
            | Ask::Lift(_)
            | Ask::Approval(_)
            | Ask::Save(_)
            | Ask::Form(_)
            | Ask::Pick(_)
            | Ask::Extension(_) => true,
            Ask::Process(_) | Ask::Network(_) | Ask::Agreement(_) => false,
        }
    }

    /// One the run asks after the user aborted it: it ends at once, with its asker told. Given back when it doesn't end
    /// with the run.
    pub fn too_late(self) -> Option<Ask> {
        match self.ends_with_run() {
            true => {
                self.unanswered(Unanswered::RunEnded);
                None
            }
            false => Some(self),
        }
    }

    /// Whether a yes does something in the session's checkout or project, so it's for the one that was there.
    pub fn is_about_the_checkout(&self) -> bool {
        match self.class() {
            Class::Approval | Class::Notice => true,
            Class::Input => false,
        }
    }

    /// A yes for a checkout that isn't there any more. What made connections it refused is to be told.
    pub fn replaced(self) -> Option<network::RefusedConnections> {
        match self.unanswered(Unanswered::Replaced) {
            Left::Nothing | Left::Again(_) => None,
            Left::Refused(refused) => Some(refused),
        }
    }

    /// Ends the question unanswered: its asker hears why, unless it's asked again later.
    fn unanswered(self, why: Unanswered) -> Left {
        let ran_out = |what: &str| match why {
            Unanswered::RunEnded => format!("the run ended before the user answered; {what}"),
            Unanswered::TimedOut => format!("the user didn't answer in time; {what}"),
            Unanswered::AskerLeft => what.to_string(),
            Unanswered::Replaced => format!("another folder is where this session's checkout was; {what}"),
        };
        match (self, why) {
            // Nothing waits on its answer, and the block stays: it's asked again.
            (ask @ Ask::Process(_), Unanswered::RunEnded) => Left::Again(Box::new(ask)),
            (Ask::Process(_), Unanswered::TimedOut | Unanswered::AskerLeft | Unanswered::Replaced) => Left::Nothing,
            // No run asked it: it's still open.
            (ask @ Ask::Agreement(_), Unanswered::RunEnded) => Left::Again(Box::new(ask)),
            (Ask::Agreement(_), Unanswered::TimedOut | Unanswered::AskerLeft | Unanswered::Replaced) => Left::Nothing,
            // The connections keep waiting.
            (ask @ Ask::Network(_), Unanswered::RunEnded) => Left::Again(Box::new(ask)),
            (Ask::Network(network), why @ (Unanswered::TimedOut | Unanswered::AskerLeft | Unanswered::Replaced)) => {
                let why = match why {
                    Unanswered::Replaced => "another folder is where this session's checkout was",
                    Unanswered::RunEnded | Unanswered::TimedOut | Unanswered::AskerLeft => {
                        "the user didn't answer in time"
                    }
                };
                let reason = network::unanswered(&network.to, why);
                Left::Refused(network.refuse(reason))
            }
            (Ask::Protected(change), why) => {
                change.unanswered(|undone| match why {
                    Unanswered::TimedOut | Unanswered::Replaced => ran_out(undone),
                    Unanswered::RunEnded | Unanswered::AskerLeft => ran_out("ask again if it's still needed"),
                });
                Left::Nothing
            }
            (Ask::Command(command), why) => {
                let _ = command.reply.send(agent::RunDecision::NotRun {
                    reason: match why {
                        Unanswered::TimedOut | Unanswered::Replaced => ran_out("it didn't run"),
                        Unanswered::RunEnded | Unanswered::AskerLeft => "the run ended before the user answered".into(),
                    },
                });
                Left::Nothing
            }
            // Dropping it closes its reply: the operation doesn't happen.
            (Ask::Worker(_) | Ask::SessionStart(_) | Ask::SourceUpdate(_) | Ask::ProjectApp(_), _) => Left::Nothing,
            (Ask::Lift(lift), _) => {
                let _ = lift.reply.send(agent::lift::LiftDecision::Refused {
                    reason: ran_out("ask again if it's still needed"),
                });
                Left::Nothing
            }
            (Ask::Approval(approval), _) => {
                let _ = approval.reply.send(agent::approval::ApprovalOutcome::NotAnswered {
                    reason: ran_out("it wasn't approved"),
                });
                Left::Nothing
            }
            (Ask::Save(save), _) => {
                let _ = save.reply.send(agent::save::SaveOutcome::NotAnswered {
                    reason: ran_out("nothing was saved"),
                });
                Left::Nothing
            }
            // Dropping it closes its reply: its asker hears it closed.
            (Ask::Form(_) | Ask::Pick(_), _) => Left::Nothing,
            // pi stopped waiting by itself.
            (Ask::Extension(_), _) => Left::Nothing,
        }
    }
}

/// What a question that ended unanswered leaves.
enum Left {
    Nothing,
    /// It's asked again.
    Again(Box<Ask>),
    /// Connections refused, for what made them to be told.
    Refused(network::RefusedConnections),
}

/// What a question asks, made as it shows, and the file changes it's about.
pub struct Rendered {
    pub question: Question,
    pub changes: Changes,
}

/// The file changes a question is about, as its subject lists them, and how `rpc` clients get them.
pub enum Changes {
    None,
    /// One, in pi's file review format.
    Review(ReviewTitle),
    /// One answer makes them all: their diffs are text in the question's dialogs.
    Together {
        changes: Vec<Proposed>,
        diffs: String,
    },
}

impl Changes {
    /// Each file's change, in the subject's order.
    fn all(self) -> Vec<Proposed> {
        match self {
            Changes::None => Vec::new(),
            Changes::Review(review) => vec![review.proposed()],
            Changes::Together { changes, .. } => changes,
        }
    }
}

/// How a question looks to `rpc` clients.
enum Rpc {
    /// pi's dialogs, one step at a time: the step, and its dialog's id, new with each step.
    Steps { steps: Steps, dialog: String },
    /// pi's file review format, under the question's id.
    Review(ReviewTitle),
    /// pi's own record, under pi's id.
    Pi,
}

/// What a question has once it was shown.
struct Shown {
    /// What clients answer: the same however often it shows, until it asks something else.
    id: String,
    question: Question,
    /// The file changes it's about, for their diffs.
    changes: Vec<Proposed>,
    rpc: Rpc,
    deadline: Option<Deadline>,
}

#[derive(Debug, Clone, Copy)]
struct Deadline {
    at: Instant,
    /// The same moment in Unix milliseconds, for clients.
    unix_ms: u64,
}

impl Shown {
    fn answers_to(&self, dialog: &str) -> bool {
        match &self.rpc {
            Rpc::Steps { dialog: step, .. } => step == dialog,
            Rpc::Review(_) | Rpc::Pi => self.id == dialog,
        }
    }

    /// The dialog `rpc` clients get now. One with a deadline carries what's left of it as pi's `timeout`, so a client
    /// closes it in time: pi.nvim writes a reviewed file as the user accepts it, which mustn't happen once the agent was
    /// told nobody answered.
    fn dialog(&self, ask: &Ask) -> Arc<str> {
        let timed = |mut dialog: Value| -> Arc<str> {
            if let Some(deadline) = self.deadline {
                let left = deadline.at.saturating_duration_since(Instant::now());
                dialog["timeout"] = (left.as_millis() as u64).into();
            }
            dialog.to_string().into()
        };
        match (&self.rpc, ask) {
            (Rpc::Steps { steps, dialog }, _) => timed(steps.dialog(&self.question, dialog)),
            (Rpc::Review(review), _) => timed(review.dialog(&self.id)),
            (Rpc::Pi, Ask::Extension(pi)) => pi.line.clone(),
            (
                Rpc::Pi,
                Ask::Protected(_)
                | Ask::Command(_)
                | Ask::Process(_)
                | Ask::Network(_)
                | Ask::Worker(_)
                | Ask::SessionStart(_)
                | Ask::SourceUpdate(_)
                | Ask::Agreement(_)
                | Ask::ProjectApp(_)
                | Ask::Lift(_)
                | Ask::Approval(_)
                | Ask::Save(_)
                | Ask::Form(_)
                | Ask::Pick(_),
            ) => unreachable!("only pi's dialogs go out as pi's record"),
        }
    }
}

/// A new id for a question of `kind`, or for one of its dialogs. Never one used before, by an earlier pi of the session
/// either: a notification keeps an id for longer than its question lasts, and a yes to it mustn't reach another one.
fn new_id(kind: &str) -> String {
    format!("piton:{kind}:{}", crate::agent::random_hex(8))
}

struct Entry {
    ask: Ask,
    /// Its place among its class: when it was asked.
    order: u64,
    /// Whether the run asked it, so it can't outlive the run.
    in_run: bool,
    shown: Option<Shown>,
}

impl Entry {
    fn place(&self) -> (Class, u64) {
        (self.ask.class(), self.order)
    }
}

/// A question taken out to be answered.
pub struct Taken {
    entry: Entry,
    showing: bool,
}

/// Where a taken question was, to put it back there.
pub struct Place {
    order: u64,
    in_run: bool,
    shown: Option<Shown>,
    showing: bool,
}

impl Taken {
    pub fn ask(&self) -> &Ask {
        &self.entry.ask
    }

    pub fn into_ask(self) -> Ask {
        self.entry.ask
    }

    pub fn split(self) -> (Ask, Place) {
        let Entry {
            ask,
            order,
            in_run,
            shown,
        } = self.entry;
        let place = Place {
            order,
            in_run,
            shown,
            showing: self.showing,
        };
        (ask, place)
    }
}

impl Place {
    /// `ask`, taken from here, as it was.
    pub fn with(self, ask: Ask) -> Taken {
        Taken {
            entry: Entry {
                ask,
                order: self.order,
                in_run: self.in_run,
                shown: self.shown,
            },
            showing: self.showing,
        }
    }
}

/// What an `rpc` client's answer to a dialog comes to.
pub enum Responded {
    /// No question has that dialog: it was answered, or it ended.
    Unknown,
    /// Its next step: the dialog to show, unless another question shows now.
    Step(Option<Arc<str>>),
    Answered(Taken, Checked),
    /// A file review's answer, in pi.nvim's own format.
    Reviewed(Taken),
    /// pi's own dialog: pi takes the answer as it is.
    Pi,
}

/// A question that ended unanswered, for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub id: String,
    pub kind: &'static str,
    pub why: Unanswered,
    /// The connections refused with it: what made each is told.
    pub refused: Option<network::RefusedConnections>,
}

/// Why a `view` client's answer isn't taken.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("that question was already answered or expired")]
    Gone,
    #[error("that question needs more than a yes")]
    NoPlainYes,
    #[error(transparent)]
    Unfit(#[from] Unfit),
}

/// A question that shows now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Showed {
    /// Its dialog, for `rpc` clients.
    pub dialog: Arc<str>,
    /// Whether it's the first time it asks this: the user hears about it once.
    pub first: bool,
}

/// The session's questions: the one showing, and the ones waiting, those that were pushed aside included.
#[derive(Default)]
pub struct Questions {
    showing: Option<Entry>,
    waiting: Vec<Entry>,
    /// Counts what's asked, for each one's place.
    asked: u64,
}

impl Questions {
    /// A question waits its turn. `in_run`: the run asked it. A connection to a destination that already has a question
    /// joins it.
    pub fn enqueue(&mut self, ask: Ask, in_run: bool) {
        let ask = match ask {
            Ask::Network(mut asked) => match self.network(&asked.to) {
                Some(same) => {
                    same.waiting.append(&mut asked.waiting);
                    return;
                }
                None => Ask::Network(asked),
            },
            ask @ (Ask::Protected(_)
            | Ask::Command(_)
            | Ask::Process(_)
            | Ask::Worker(_)
            | Ask::SessionStart(_)
            | Ask::SourceUpdate(_)
            | Ask::Agreement(_)
            | Ask::ProjectApp(_)
            | Ask::Lift(_)
            | Ask::Approval(_)
            | Ask::Save(_)
            | Ask::Form(_)
            | Ask::Pick(_)
            | Ask::Extension(_)) => ask,
        };
        self.asked += 1;
        self.waiting.push(Entry {
            ask,
            order: self.asked,
            in_run,
            shown: None,
        });
    }

    fn network(&mut self, to: &crate::launch::sandbox::Destination) -> Option<&mut network::NetworkQuestion> {
        self.showing
            .iter_mut()
            .chain(&mut self.waiting)
            .find_map(|entry| match &mut entry.ask {
                Ask::Network(network) if network.to == *to => Some(network),
                Ask::Network(_)
                | Ask::Protected(_)
                | Ask::Command(_)
                | Ask::Process(_)
                | Ask::Worker(_)
                | Ask::SessionStart(_)
                | Ask::SourceUpdate(_)
                | Ask::Agreement(_)
                | Ask::ProjectApp(_)
                | Ask::Lift(_)
                | Ask::Approval(_)
                | Ask::Save(_)
                | Ask::Form(_)
                | Ask::Pick(_)
                | Ask::Extension(_) => None,
            })
    }

    fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.showing.iter().chain(&self.waiting)
    }

    /// Shows the next question when it's another one's turn: nothing shows, or one of a later class. `render` says what
    /// it asks now, or answers it without asking (`None`). Questions whose asker stopped waiting are dropped on the way.
    pub fn next(
        &mut self,
        now: Instant,
        approval: crate::config::Timeout,
        mut render: impl FnMut(Ask) -> Option<(Ask, Rendered)>,
    ) -> Option<Showed> {
        self.waiting.retain_mut(|entry| !entry.ask.abandoned());
        loop {
            let (at, class) = self
                .waiting
                .iter()
                .enumerate()
                .min_by_key(|(_, entry)| entry.place())
                .map(|(at, entry)| (at, entry.ask.class()))?;
            if self
                .showing
                .as_ref()
                .is_some_and(|showing| showing.ask.class() <= class)
            {
                return None;
            }
            let entry = self.waiting.remove(at);
            let (order, in_run) = (entry.order, entry.in_run);
            let Some((ask, rendered)) = render(entry.ask) else {
                continue;
            };
            let (shown, first) = match entry.shown {
                Some(shown) if shown.question == rendered.question => (shown, false),
                // New to the user, one that asks something else than before too: a yes to that isn't one to this.
                before => {
                    let id = match &ask {
                        Ask::Extension(pi) => pi.dialog.id.clone(),
                        ask @ (Ask::Protected(_)
                        | Ask::Command(_)
                        | Ask::Process(_)
                        | Ask::Network(_)
                        | Ask::Worker(_)
                        | Ask::SessionStart(_)
                        | Ask::SourceUpdate(_)
                        | Ask::Agreement(_)
                        | Ask::ProjectApp(_)
                        | Ask::Lift(_)
                        | Ask::Approval(_)
                        | Ask::Save(_)
                        | Ask::Form(_)
                        | Ask::Pick(_)) => new_id(ask.kind()),
                    };
                    let rpc = Self::rpc(&ask, &id, &rendered);
                    let deadline = match before {
                        Some(before) => before.deadline,
                        None => ask.deadline(now, approval).map(|at| Deadline {
                            at,
                            unix_ms: super::now_ms() + at.saturating_duration_since(now).as_millis() as u64,
                        }),
                    };
                    let shown = Shown {
                        id,
                        question: rendered.question,
                        changes: rendered.changes.all(),
                        rpc,
                        deadline,
                    };
                    (shown, true)
                }
            };
            let dialog = shown.dialog(&ask);
            let next = Entry {
                ask,
                order,
                in_run,
                shown: Some(shown),
            };
            self.waiting.extend(self.showing.replace(next));
            return Some(Showed { dialog, first });
        }
    }

    /// How `rpc` clients get question `id` at first. Its first dialog has the question's id, a later one its own.
    fn rpc(ask: &Ask, id: &str, rendered: &Rendered) -> Rpc {
        let steps = Steps::new(&rendered.question);
        let steps = match (ask, &rendered.changes) {
            (Ask::Extension(_), _) => return Rpc::Pi,
            (_, Changes::Review(review)) => return Rpc::Review(review.clone()),
            (_, Changes::None) => steps,
            (_, Changes::Together { diffs, .. }) => steps.with_diffs(diffs),
        };
        Rpc::Steps {
            steps,
            dialog: id.to_string(),
        }
    }

    /// The question that shows, as `view` clients get it.
    pub fn view(&self) -> Option<question::Shown> {
        let shown = self.showing.as_ref()?.shown.as_ref()?;
        Some(question::Shown {
            id: shown.id.clone(),
            question: shown.question.clone(),
            deadline: shown.deadline.map(|deadline| deadline.unix_ms),
            waiting: self.waiting.len(),
        })
    }

    /// The dialog that shows, for an `rpc` client that attaches.
    pub fn dialog(&self) -> Option<Arc<str>> {
        let entry = self.showing.as_ref()?;
        Some(entry.shown.as_ref()?.dialog(&entry.ask))
    }

    /// Whether the user is asked something.
    pub fn showing(&self) -> bool {
        self.showing.is_some()
    }

    /// The ids of the questions the user saw and hasn't answered.
    pub fn open(&self) -> Vec<String> {
        self.entries()
            .filter_map(|entry| Some(entry.shown.as_ref()?.id.clone()))
            .collect()
    }

    /// Whether pi's dialog `id` is open.
    pub fn has_pi(&self, id: &str) -> bool {
        self.entries().any(|entry| match &entry.ask {
            Ask::Extension(pi) => pi.dialog.id == id,
            Ask::Protected(_)
            | Ask::Command(_)
            | Ask::Process(_)
            | Ask::Network(_)
            | Ask::Worker(_)
            | Ask::SessionStart(_)
            | Ask::SourceUpdate(_)
            | Ask::Agreement(_)
            | Ask::ProjectApp(_)
            | Ask::Lift(_)
            | Ask::Approval(_)
            | Ask::Save(_)
            | Ask::Form(_)
            | Ask::Pick(_) => false,
        })
    }

    /// The file changes question `id` is about, for their diffs; none when it's about something else.
    pub fn changes(&self, id: &str) -> Option<&[Proposed]> {
        self.entries()
            .filter_map(|entry| entry.shown.as_ref())
            .find(|shown| shown.id == id)
            .map(|shown| shown.changes.as_slice())
            .filter(|changes| !changes.is_empty())
    }

    fn take(&mut self, is: impl Fn(&Shown) -> bool) -> Option<Taken> {
        let is = |entry: &Entry| entry.shown.as_ref().is_some_and(&is);
        if let Some(entry) = self.showing.take_if(|entry| is(entry)) {
            return Some(Taken { entry, showing: true });
        }
        let at = self.waiting.iter().position(is)?;
        Some(Taken {
            entry: self.waiting.remove(at),
            showing: false,
        })
    }

    /// What a plain yes to question `id` gives.
    pub fn plain_yes(&self, id: &str) -> Result<Answer, Refused> {
        let shown = self
            .entries()
            .filter_map(|entry| entry.shown.as_ref())
            .find(|shown| shown.id == id)
            .ok_or(Refused::Gone)?;
        shown.question.plain_yes().ok_or(Refused::NoPlainYes)
    }

    /// Takes question `id` with a `view` client's `answer`, when it fits. One that was pushed aside is answered too: the
    /// user saw it, and the answer names it.
    pub fn answer(&mut self, id: &str, answer: Answer) -> Result<(Taken, Checked), Refused> {
        let taken = self.take(|shown| shown.id == id).ok_or(Refused::Gone)?;
        let checked = match &taken.entry.shown {
            Some(shown) => shown.question.check(answer),
            None => return Err(Refused::Gone),
        };
        match checked {
            Ok(checked) => Ok((taken, checked)),
            Err(unfit) => {
                self.put_back(taken);
                Err(unfit.into())
            }
        }
    }

    /// A question whose kind didn't take the answer stays as it was.
    pub fn put_back(&mut self, taken: Taken) {
        match taken.showing && self.showing.is_none() {
            true => self.showing = Some(taken.entry),
            false => self.waiting.push(taken.entry),
        }
    }

    /// An `rpc` client's answer to `dialog`.
    pub fn respond(&mut self, dialog: &str, response: &Map<String, Value>) -> Responded {
        let Some(mut taken) = self.take(|shown| shown.answers_to(dialog)) else {
            return Responded::Unknown;
        };
        let kind = taken.entry.ask.kind();
        let Some(shown) = &mut taken.entry.shown else {
            return Responded::Unknown;
        };
        let steps = match &shown.rpc {
            Rpc::Pi => return Responded::Pi,
            Rpc::Review(_) => return Responded::Reviewed(taken),
            Rpc::Steps { steps, .. } => steps,
        };
        let steps = match steps.clone().respond(&shown.question, response) {
            Next::Answered(answer) => match shown.question.check(answer) {
                Ok(checked) => return Responded::Answered(taken, checked),
                // The steps come only to what the question takes, so this is a bug of theirs: asked again, never guessed.
                Err(unfit) => {
                    crate::log!("a {kind} question's steps came to an answer it doesn't take: {unfit}");
                    steps.restarted(&shown.question)
                }
            },
            Next::Ask(steps) => steps,
        };
        shown.rpc = Rpc::Steps {
            steps,
            dialog: new_id(kind),
        };
        let showing = taken.showing;
        self.put_back(taken);
        Responded::Step(self.dialog().filter(|_| showing))
    }

    /// Drops the waiting questions whose asker left, and ends the showing one when its asker did.
    pub fn settle(&mut self) -> Option<Ended> {
        self.waiting.retain_mut(|entry| !entry.ask.abandoned());
        let left = self.showing.as_mut()?.ask.abandoned();
        left.then(|| self.end(Unanswered::AskerLeft)).flatten()
    }

    /// The run settled: what it asked of the user ends with it. A process or a network question it asked is asked again,
    /// since the block and the connections stay.
    pub fn run_settled(&mut self) -> Option<Ended> {
        for entry in self.waiting.extract_if(.., |entry| entry.held_by_run()) {
            entry.ask.unanswered(Unanswered::RunEnded);
        }
        let showing = self.showing.as_ref()?;
        match showing.in_run {
            true => self.end(Unanswered::RunEnded),
            false => None,
        }
    }

    /// The user aborted the run: ends everything it holds, wherever it is, since the code that asked may not hear the
    /// abort, and pi waits for it. Askers hear the run ended; the ids of pi's dialogs are returned, for pi to be told
    /// they're cancelled.
    pub fn abort_run(&mut self) -> Vec<String> {
        let showing = self.showing.take_if(|entry| entry.held_by_run());
        let waiting = self.waiting.extract_if(.., |entry| entry.held_by_run());
        let mut dialogs = Vec::new();
        for entry in showing.into_iter().chain(waiting) {
            if let Ask::Extension(pi) = &entry.ask {
                dialogs.push(pi.dialog.id.clone());
            }
            entry.ask.unanswered(Unanswered::RunEnded);
        }
        dialogs
    }

    /// Ends the showing question when it's past its deadline, and drops pi's dialogs pi stopped waiting for.
    pub fn expire(&mut self, now: Instant) -> Option<Ended> {
        self.waiting
            .retain(|entry| entry.pi_expires().is_none_or(|expires| expires > now));
        let deadline = self.showing.as_ref()?.shown.as_ref()?.deadline?;
        (deadline.at <= now).then(|| self.end(Unanswered::TimedOut)).flatten()
    }

    /// When [`Self::expire`] has something to do.
    pub fn deadline(&self) -> Option<Instant> {
        let showing = self.showing.as_ref().and_then(|entry| entry.shown.as_ref()?.deadline);
        showing
            .map(|deadline| deadline.at)
            .into_iter()
            .chain(self.waiting.iter().filter_map(Entry::pi_expires))
            .min()
    }

    fn end(&mut self, why: Unanswered) -> Option<Ended> {
        let entry = self.showing.take()?;
        let kind = entry.ask.kind();
        let mut shown = entry.shown?;
        let id = shown.id.clone();
        let refused = match entry.ask.unanswered(why) {
            Left::Nothing => None,
            Left::Refused(refused) => Some(refused),
            Left::Again(ask) => {
                // The run it showed in is over: a new dialog, the question itself unchanged. No run asks it any more.
                shown.rpc = Rpc::Steps {
                    steps: Steps::new(&shown.question),
                    dialog: new_id(kind),
                };
                self.waiting.push(Entry {
                    ask: *ask,
                    order: entry.order,
                    in_run: false,
                    shown: Some(shown),
                });
                None
            }
        };
        Some(Ended { id, kind, why, refused })
    }
}

impl Entry {
    /// Whether the run asked it and it ends with the run.
    fn held_by_run(&self) -> bool {
        self.in_run && self.ask.ends_with_run()
    }

    fn pi_expires(&self) -> Option<Instant> {
        match &self.ask {
            Ask::Extension(pi) => pi.expires,
            Ask::Protected(_)
            | Ask::Command(_)
            | Ask::Process(_)
            | Ask::Network(_)
            | Ask::Worker(_)
            | Ask::SessionStart(_)
            | Ask::SourceUpdate(_)
            | Ask::Agreement(_)
            | Ask::ProjectApp(_)
            | Ask::Lift(_)
            | Ask::Approval(_)
            | Ask::Save(_)
            | Ask::Form(_)
            | Ask::Pick(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::{
        agent::{WriteOutcome, lift::LiftDecision},
        config::{ConfigDuration, Timeout},
        launch::sandbox::{
            Destination,
            network::{User, Verdict},
        },
    };

    const NEVER: Timeout = Timeout::Never;

    fn process(target: &str) -> Ask {
        use crate::agent::block::{Live, NoLive};
        Ask::Process(commands::ProcessQuestion {
            process: "node".into(),
            operation: "file-write-create".into(),
            target: target.into(),
            pid: 1,
            refusal: format!("file-write-create {target}"),
            live: Live::No(NoLive::NoStream),
            offer: None,
        })
    }

    fn write() -> (Ask, oneshot::Receiver<WriteOutcome>) {
        let (reply, outcome) = oneshot::channel();
        let ask = Ask::Protected(PendingChange::Write(PendingWrite {
            root: "/w".into(),
            path: "/w/.piton/config.toml".into(),
            controls: agent::Controls::Sandbox,
            private: None,
            shown: None,
            content: String::new(),
            reply,
        }));
        (ask, outcome)
    }

    fn lift() -> (Ask, oneshot::Receiver<LiftDecision>) {
        let (reply, decision) = oneshot::channel();
        let ask = Ask::Lift(PendingLift {
            targets: vec![LiveLift::Write { path: "/w/.git".into() }],
            reason: "prune".into(),
            reply,
        });
        (ask, decision)
    }

    fn connection(to: &str) -> (Ask, oneshot::Receiver<Verdict>) {
        let (reply, verdict) = oneshot::channel();
        let to = Destination::parse(to).unwrap();
        let ask = Ask::Network(network::NetworkQuestion {
            to: to.clone(),
            waiting: vec![network::Waiting {
                user: User("pi".into()),
                to,
                reply,
                _hold: network::Holds::default().hold(),
            }],
        });
        (ask, verdict)
    }

    fn pi(id: &str, expires: Option<Instant>) -> Ask {
        let record = json!({"type": "extension_ui_request", "id": id, "method": "select", "title": format!("Pick {id}"),
            "options": ["alpha", "beta"]});
        Ask::Extension(PiDialog {
            dialog: extension::Dialog::of_record(record.as_object().unwrap()).unwrap(),
            line: record.to_string().into(),
            expires,
        })
    }

    fn form(title: &str) -> (Ask, oneshot::Receiver<agent::form::FormAnswer>) {
        let form = serde_json::from_value(json!({"title": title, "asker": "agent"})).unwrap();
        let (asked, answer) = agent::form::Asked::new(form).unwrap();
        (Ask::Form(asked), answer)
    }

    /// What the session asks, made short: a title that names the kind, once or not.
    fn render(ask: Ask) -> Option<(Ask, Rendered)> {
        let question = match &ask {
            Ask::Extension(pi) => pi.dialog.question(),
            Ask::Form(asked) => asked.question(),
            Ask::Pick(asked) => asked.question(),
            Ask::Protected(_)
            | Ask::Command(_)
            | Ask::Process(_)
            | Ask::Network(_)
            | Ask::Worker(_)
            | Ask::SessionStart(_)
            | Ask::SourceUpdate(_)
            | Ask::Agreement(_)
            | Ask::ProjectApp(_)
            | Ask::Lift(_)
            | Ask::Approval(_)
            | Ask::Save(_) => serde_json::from_value(json!({
                "class": ask.class(), "title": ask.kind(), "asker": {"kind": "piton"},
                "answers": [{"answer": "once", "label": "Allow"}, {"answer": "deny", "label": "Deny"}]
            }))
            .unwrap(),
        };
        Some((
            ask,
            Rendered {
                question,
                changes: Changes::None,
            },
        ))
    }

    fn show_at(questions: &mut Questions, now: Instant, approval: Timeout) -> Option<Showed> {
        questions.next(now, approval, render)
    }

    /// Shows the next question: its id.
    fn show(questions: &mut Questions) -> Option<String> {
        show_at(questions, Instant::now(), NEVER)?;
        Some(questions.view()?.id)
    }

    fn answer(kind: &str) -> Answer {
        serde_json::from_value(json!({"answer": kind})).unwrap()
    }

    fn respond(questions: &mut Questions, dialog: &str, value: &str) -> Responded {
        questions.respond(dialog, json!({"value": value}).as_object().unwrap())
    }

    /// Approvals first, then what waits for input, then notices; each class in the order it was asked.
    #[test]
    fn shows_by_class_then_in_arrival_order() {
        let mut questions = Questions::default();
        let ((w, _w), (l, _l)) = (write(), lift());
        for ask in [process("/a"), pi("d1", None), w, process("/b"), l] {
            questions.enqueue(ask, true);
        }
        let mut kinds = Vec::new();
        while let Some(id) = show(&mut questions) {
            assert_eq!(show(&mut questions), None, "one at a time");
            let kind = id.split(':').nth(1).unwrap_or(&id).to_string();
            questions.take(|shown| shown.id == id);
            kinds.push(kind);
        }
        assert_eq!(kinds, ["write", "lift", "d1", "process", "process"]);
    }

    /// The hang: a notice never times out, so an approval behind it never showed and never timed out either.
    #[tokio::test]
    async fn an_approval_takes_a_notices_place_and_times_out() {
        let approval = Timeout::After(ConfigDuration::from_millis(1000));
        let now = Instant::now();
        let mut questions = Questions::default();
        questions.enqueue(process("/a"), true);
        show_at(&mut questions, now, approval).unwrap();
        let notice = questions.view().unwrap();
        assert_eq!((notice.deadline, notice.waiting), (None, 0));

        let (w, outcome) = write();
        questions.enqueue(w, true);
        assert!(show_at(&mut questions, now, approval).unwrap().first);
        let showing = questions.view().unwrap();
        assert_eq!((showing.question.title.as_str(), showing.waiting), ("write", 1));
        assert!(showing.deadline.is_some());
        assert_eq!(questions.deadline(), Some(now + Duration::from_secs(1)));
        assert_eq!(questions.expire(now), None, "not yet");
        assert_eq!(questions.open().len(), 2, "both were seen");

        let ended = questions.expire(now + Duration::from_secs(1)).unwrap();
        assert_eq!((ended.kind, ended.why), ("write", Unanswered::TimedOut));
        assert!(matches!(outcome.await, Ok(WriteOutcome::Refused { reason }) if reason.contains("in time")));
        let back = show_at(&mut questions, now, approval).unwrap();
        assert!(!back.first, "the user heard about it already");
        assert_eq!(questions.view().unwrap().id, notice.id, "the same question");
    }

    /// pi's dialog shows over a notice, an approval over pi's dialog, and each comes back.
    #[test]
    fn a_question_pushed_aside_comes_back_as_it_was() {
        let mut questions = Questions::default();
        questions.enqueue(process("/a"), true);
        let notice = show(&mut questions).unwrap();
        questions.enqueue(pi("d1", None), true);
        assert_eq!(show(&mut questions).as_deref(), Some("d1"));
        let (w, _outcome) = write();
        questions.enqueue(w, true);
        let approval = show(&mut questions).unwrap();
        let (l, _decision) = lift();
        questions.enqueue(l, true);
        assert_eq!(show(&mut questions), None, "never one of its own class");
        questions.answer(&approval, answer("deny")).ok().unwrap();
        let lift = show(&mut questions).unwrap();
        questions.answer(&lift, answer("once")).ok().unwrap();
        let back = show_at(&mut questions, Instant::now(), NEVER).unwrap();
        assert!(
            back.dialog.contains("\"id\":\"d1\""),
            "pi's record under its id: {}",
            back.dialog
        );
        assert!(questions.has_pi("d1"));
        assert!(matches!(respond(&mut questions, "d1", "alpha"), Responded::Pi));
        assert_eq!(show(&mut questions), Some(notice));
    }

    /// The user answers what they saw, even when another question took its place meanwhile.
    #[test]
    fn one_pushed_aside_can_still_be_answered() {
        let mut questions = Questions::default();
        questions.enqueue(process("/a"), true);
        let notice = show(&mut questions).unwrap();
        let (w, _outcome) = write();
        questions.enqueue(w, true);
        let approval = show(&mut questions).unwrap();
        // Asked again: its dialog waits with it, so nothing shows over the approval.
        assert!(matches!(
            respond(&mut questions, &notice, crate::session::question::rpc::CHOOSE_BELOW),
            Responded::Step(None)
        ));
        let (taken, checked) = questions.answer(&notice, answer("deny")).ok().unwrap();
        assert!(matches!(taken.into_ask(), Ask::Process(_)));
        assert_eq!(checked.answer, question::answer::Kind::Deny);
        assert_eq!(questions.view().unwrap().id, approval);
        assert!(matches!(questions.answer(&notice, answer("deny")), Err(Refused::Gone)));
    }

    #[test]
    fn an_answer_that_does_not_fit_leaves_the_question() {
        let mut questions = Questions::default();
        let (w, _outcome) = write();
        questions.enqueue(w, true);
        let id = show(&mut questions).unwrap();
        assert!(matches!(
            questions.answer(&id, answer("always")),
            Err(Refused::Unfit(_))
        ));
        assert_eq!(questions.view().unwrap().id, id);
        assert!(matches!(questions.answer("other", answer("once")), Err(Refused::Gone)));
    }

    /// A session that starts again asks in a new queue: a notification of the last one's question names nothing there.
    #[test]
    fn no_other_queue_gives_the_same_id() {
        let ask = || {
            let mut questions = Questions::default();
            let (w, _outcome) = write();
            questions.enqueue(w, true);
            show(&mut questions).unwrap()
        };
        assert_ne!(ask(), ask());
    }

    /// A yes to what a question asked before it changed isn't one to what it asks now.
    #[test]
    fn one_that_asks_something_else_is_a_new_question() {
        let approval = Timeout::After(ConfigDuration::from_millis(60_000));
        let mut questions = Questions::default();
        questions.enqueue(process("/a"), true);
        let notice = show(&mut questions).unwrap();
        assert_eq!(questions.plain_yes(&notice), Err(Refused::NoPlainYes));
        let (w, _outcome) = write();
        questions.enqueue(w, true);
        let over = show(&mut questions).unwrap();
        questions.answer(&over, answer("once")).ok().unwrap();
        let changed = |ask| {
            let (ask, mut rendered) = render(ask)?;
            rendered.question.title = "something else".into();
            Some((ask, rendered))
        };
        let back = questions.next(Instant::now(), approval, changed).unwrap();
        assert!(back.first, "the user hears about it");
        let shown = questions.view().unwrap();
        assert_ne!(shown.id, notice);
        assert_eq!(shown.deadline, None, "the time it had");
        assert_eq!(questions.plain_yes(&notice), Err(Refused::Gone));
        assert!(matches!(questions.answer(&notice, answer("once")), Err(Refused::Gone)));
        assert_eq!(questions.open(), [shown.id]);
    }

    /// A save's diffs are in every dialog of it, and its changes are there for the apps' diffs.
    #[tokio::test]
    async fn a_saves_dialogs_all_have_its_diffs() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let protected = agent::Protected {
            source: root.clone(),
            checkout: root.clone(),
            areas: Vec::new(),
            global: root.join("global"),
            excluded: Vec::new(),
        };
        let request = json!({"title": "Save these?", "asker": {"kind": "extension"}, "files": [
            {"path": root.join("a"), "content": "first\n"}, {"path": root.join("b"), "content": "second\n"}]});
        let save = agent::save::Save::plan(serde_json::from_value(request).unwrap(), &protected, |_| true).unwrap();
        let (reply, outcome) = oneshot::channel();
        let mut questions = Questions::default();
        questions.enqueue(Ask::Save(PendingSave { save, reply }), true);
        let render = |ask| {
            let Ask::Save(pending) = ask else {
                panic!("only a save was asked")
            };
            let rendered = Rendered {
                question: pending.save.question(),
                changes: Changes::Together {
                    changes: pending.save.changes(),
                    diffs: pending.save.diffs(),
                },
            };
            Some((Ask::Save(pending), rendered))
        };
        let approval = Timeout::After(ConfigDuration::from_millis(1000));
        let now = Instant::now();
        let shown = questions.next(now, approval, render).unwrap();
        let id = questions.view().unwrap().id;
        assert_eq!(questions.changes(&id).unwrap().len(), 2);
        let Responded::Step(Some(why)) = respond(&mut questions, &id, "Deny") else {
            panic!("it asks why")
        };
        for dialog in [shown.dialog, why] {
            assert!(dialog.contains("+first") && dialog.contains("+second"), "{dialog}");
        }
        questions.expire(now + Duration::from_secs(1)).unwrap();
        assert!(matches!(
            outcome.await,
            Ok(agent::save::SaveOutcome::NotAnswered { reason }) if reason.contains("in time")
        ));
    }

    /// Each step is a new dialog of the same question; an old one's answer is nobody's.
    #[test]
    fn a_step_is_a_new_dialog_of_the_same_question() {
        let mut questions = Questions::default();
        let (w, _outcome) = write();
        questions.enqueue(w, true);
        let id = show(&mut questions).unwrap();
        let Responded::Step(Some(dialog)) = respond(&mut questions, &id, crate::session::question::rpc::CHOOSE_BELOW)
        else {
            panic!("asked again")
        };
        let again = serde_json::from_str::<Value>(&dialog).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_ne!(again, id);
        assert_eq!(questions.dialog(), Some(dialog));
        assert_eq!(questions.view().unwrap().id, id);
        assert!(matches!(respond(&mut questions, &id, "Allow"), Responded::Unknown));
        assert!(matches!(
            respond(&mut questions, &again, "Allow"),
            Responded::Answered(..)
        ));
        assert!(!questions.showing());
    }

    /// An asker that stops waiting: dropped from the queue without showing; the showing one ends.
    #[test]
    fn a_question_whose_asker_left_is_dropped() {
        let mut questions = Questions::default();
        let ((w, first), (l, gone)) = (write(), lift());
        questions.enqueue(w, true);
        questions.enqueue(l, true);
        questions.enqueue(process("/a"), true);
        show(&mut questions);
        drop(gone);
        assert_eq!(questions.settle(), None, "the showing one's asker still waits");
        assert_eq!(questions.view().unwrap().waiting, 1, "the lift was dropped");
        drop(first);
        let ended = questions.settle().unwrap();
        assert_eq!((ended.kind, ended.why), ("write", Unanswered::AskerLeft));
        assert!(show(&mut questions).unwrap().starts_with("piton:process:"));
    }

    /// An abort ends the run's approvals wherever they are, and one asked after it: their askers are told at once, since
    /// pi waits for them. A connection stays: it ends when the gate lets go.
    #[tokio::test]
    async fn an_abort_ends_the_runs_approvals() {
        let mut questions = Questions::default();
        let ((w, written), (l, lifted), (other, _other)) = (write(), lift(), lift());
        let (c, _verdict) = connection("a.com:443");
        questions.enqueue(w, true);
        show(&mut questions);
        for (ask, in_run) in [(l, true), (c, true), (other, false)] {
            questions.enqueue(ask, in_run);
        }
        assert!(questions.abort_run().is_empty(), "pi has nothing to cancel");
        assert!(matches!(written.await, Ok(WriteOutcome::Refused { reason }) if reason.contains("the run ended")));
        assert!(matches!(lifted.await, Ok(LiftDecision::Refused { .. })));
        assert!(show(&mut questions).unwrap().starts_with("piton:network:"));
        assert_eq!(questions.view().unwrap().waiting, 1, "and what the run didn't ask");
        let (late, refused) = lift();
        assert!(late.too_late().is_none());
        assert!(matches!(refused.await, Ok(LiftDecision::Refused { .. })));
    }

    /// A dialog of a question with a deadline carries what's left of it, each time it's sent; pi closes its own.
    #[test]
    fn dialogs_carry_the_time_left() {
        let left = |dialog: &str| serde_json::from_str::<Value>(dialog).unwrap()["timeout"].as_u64();
        let approval = Timeout::After(ConfigDuration::from_millis(60_000));
        let mut questions = Questions::default();
        let (w, _outcome) = write();
        questions.enqueue(w, true);
        let asked = Instant::now() - Duration::from_secs(20);
        let first = show_at(&mut questions, asked, approval).unwrap();
        assert!(left(&first.dialog).is_some_and(|left| (30_000..=40_000).contains(&left)));
        assert!(questions.dialog().and_then(|dialog| left(&dialog)).is_some());
        let id = questions.view().unwrap().id;
        let Responded::Step(Some(next)) = respond(&mut questions, &id, crate::session::question::rpc::CHOOSE_BELOW)
        else {
            panic!("asked again")
        };
        assert!(left(&next).is_some_and(|left| left <= 40_000));
        let mut unlimited = Questions::default();
        unlimited.enqueue(process("/a"), true);
        assert_eq!(left(&show_at(&mut unlimited, asked, approval).unwrap().dialog), None);
    }

    /// A connection nobody answered about in time says who made it, so they're told.
    #[tokio::test]
    async fn connections_that_ran_out_say_who_waited() {
        let approval = Timeout::After(ConfigDuration::from_millis(1000));
        let now = Instant::now();
        let mut questions = Questions::default();
        let (c, verdict) = connection("a.com:443");
        questions.enqueue(c, true);
        show_at(&mut questions, now, approval).unwrap();
        let refused = questions.expire(now + Duration::from_secs(1)).unwrap().refused.unwrap();
        assert_eq!(refused.users, [User("pi".into())]);
        assert!(refused.reason.contains("in time"));
        assert!(matches!(verdict.await, Ok(Verdict::Deny { reason }) if reason == refused.reason));
    }

    /// The run ends: an approval it asked is refused; a process or network question it asked is asked again; what a
    /// command asked stays.
    #[tokio::test]
    async fn what_a_run_asked_ends_with_it() {
        let mut questions = Questions::default();
        let (w, outcome) = write();
        questions.enqueue(w, true);
        questions.enqueue(pi("run", None), true);
        questions.enqueue(pi("command", None), false);
        show(&mut questions);
        assert_eq!(questions.run_settled().unwrap().why, Unanswered::RunEnded);
        assert!(matches!(outcome.await, Ok(WriteOutcome::Refused { reason }) if reason.contains("the run ended")));
        assert_eq!(
            show(&mut questions).as_deref(),
            Some("command"),
            "the run's dialog left with it"
        );
        assert_eq!(questions.run_settled(), None);
        assert!(questions.has_pi("command"));

        let mut questions = Questions::default();
        let (c, verdict) = connection("a.com:443");
        questions.enqueue(c, true);
        let now = Instant::now();
        let approval = Timeout::After(ConfigDuration::from_millis(1000));
        let first = show_at(&mut questions, now, approval).unwrap();
        let id = questions.view().unwrap().id;
        questions.run_settled().unwrap();
        let later = now + Duration::from_millis(600);
        let again = show_at(&mut questions, later, approval).unwrap();
        assert_ne!(again.dialog, first.dialog, "clients dropped the first with the run");
        assert_eq!(questions.view().unwrap().id, id);
        assert_eq!(
            questions.deadline(),
            Some(now + Duration::from_secs(1)),
            "kept, not restarted"
        );
        assert_eq!(questions.run_settled(), None, "it's no run's now");
        drop(verdict);
    }

    /// Aborting takes every dialog of pi's the run asked: showing, waiting, or pushed aside.
    #[test]
    fn an_abort_takes_the_runs_dialogs_wherever_they_are() {
        let mut questions = Questions::default();
        questions.enqueue(pi("aside", None), true);
        show(&mut questions);
        let (w, _outcome) = write();
        questions.enqueue(w, true);
        show(&mut questions);
        questions.enqueue(pi("waiting", None), true);
        questions.enqueue(pi("command", None), false);
        assert_eq!(questions.abort_run(), ["aside", "waiting"]);
        assert!(questions.has_pi("command"));

        let mut questions = Questions::default();
        questions.enqueue(pi("showing", None), true);
        show(&mut questions);
        assert_eq!(questions.abort_run(), ["showing"]);
        assert!(!questions.showing());
    }

    /// pi's own timeout counts from when pi asked, so a dialog that waits runs out too.
    #[test]
    fn a_dialog_pi_stopped_waiting_for_is_dropped() {
        let now = Instant::now();
        let at = |ms| Some(now + Duration::from_millis(ms));
        let mut questions = Questions::default();
        questions.enqueue(pi("d1", at(100)), true);
        questions.enqueue(pi("d2", at(50)), true);
        show(&mut questions);
        assert_eq!(questions.deadline(), at(50));
        assert_eq!(questions.expire(now + Duration::from_millis(60)), None);
        assert!(!questions.has_pi("d2") && questions.has_pi("d1"));
        assert_eq!(questions.expire(now + Duration::from_millis(100)).unwrap().id, "d1");
    }

    /// A form waits like pi's dialogs: an approval goes ahead, an abort and the run's end close the run's, wherever it is,
    /// and one a command asked stays until its asker leaves.
    #[tokio::test]
    async fn a_form_ends_with_its_run_and_a_commands_stays() {
        let mut questions = Questions::default();
        let (sign_in, waits) = form("Sign in");
        let ((aside, aside_closed), (behind, behind_closed)) = (form("First"), form("Second"));
        questions.enqueue(aside, true);
        show(&mut questions);
        assert_eq!(questions.deadline(), None, "it never times out");
        let (w, _outcome) = write();
        questions.enqueue(w, false);
        let approval = show(&mut questions).unwrap();
        assert!(approval.starts_with("piton:write:"));
        questions.enqueue(sign_in, false);
        questions.enqueue(behind, true);
        assert!(questions.abort_run().is_empty(), "pi has nothing to cancel");
        assert!(aside_closed.await.is_err() && behind_closed.await.is_err());
        questions.answer(&approval, answer("deny")).ok().unwrap();
        show(&mut questions);
        assert_eq!(questions.view().unwrap().question.title, "Sign in");
        let (last, last_closed) = form("Third");
        questions.enqueue(last, true);
        assert_eq!(questions.run_settled(), None);
        assert!(last_closed.await.is_err());
        assert!(questions.showing(), "the command's outlives the run");
        drop(waits);
        assert_eq!(questions.settle().unwrap().why, Unanswered::AskerLeft);
    }

    /// A connection joins the question for its destination, showing or waiting; another destination waits its turn.
    #[tokio::test]
    async fn connections_join_the_question_for_their_destination() {
        let mut questions = Questions::default();
        let (a1, a1_verdict) = connection("a.com:443");
        let (b1, b1_verdict) = connection("b.com:443");
        let (a2, a2_verdict) = connection("a.com:443");
        let (b2, b2_verdict) = connection("b.com:443");
        questions.enqueue(a1, true);
        let a = show(&mut questions).unwrap();
        for ask in [b1, a2, b2] {
            questions.enqueue(ask, true);
        }
        assert_eq!(questions.view().unwrap().waiting, 1, "one for each destination");
        let (taken, _) = questions.answer(&a, answer("once")).ok().unwrap();
        let Ask::Network(a) = taken.into_ask() else {
            panic!("a network question")
        };
        a.settle(&Verdict::Allow { literal: false });
        assert!(matches!(a1_verdict.await, Ok(Verdict::Allow { .. })));
        assert!(matches!(a2_verdict.await, Ok(Verdict::Allow { .. })));
        let b = show(&mut questions).unwrap();
        let (taken, _) = questions.answer(&b, answer("once")).ok().unwrap();
        assert!(matches!(taken.into_ask(), Ask::Network(b) if b.waiting.len() == 2));
        drop((b1_verdict, b2_verdict));
    }
}
