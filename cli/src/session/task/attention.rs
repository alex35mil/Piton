//! What the session task tells the daemon for notifications: a question shows, a run settled, an attached client is in
//! use.

use super::*;
use crate::{
    daemon::Attention,
    notifications::{Asked, RunEnd, Trigger},
    session::{question::Shown, user_news::UserNews, user_request::UserRequest},
};

/// How long a settled run waits before it's told. A message handed over as the run settles starts the next one a moment
/// later, and then the session isn't done.
const SETTLE_GRACE: Duration = Duration::from_secs(1);

/// The runs since the user last heard how one ended.
#[derive(Default)]
pub(super) struct Runs {
    /// Whether the user sent something they answer, not only another agent.
    by_user: bool,
    /// Why the run going on ends needing the user, when it said so.
    pub(super) request: Option<UserRequest>,
    /// What the user should hear when it ends, though nothing is needed from them.
    pub(super) news: Option<UserNews>,
    /// The one that settled, and when it's told unless another starts first.
    settled: Option<(Instant, view::EndedRun)>,
}

impl Runs {
    /// When the settled run is told.
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.settled.as_ref().map(|(at, _)| *at)
    }
}

impl SessionTask {
    /// The user sent something: the run that answers it is theirs and told as such, and what they were needed for is
    /// answered.
    pub(super) fn run_by_user(&mut self) {
        self.runs.by_user = true;
        self.runs.request = None;
        self.runs.news = None;
    }

    /// Follows pi's record `kind`: a run that starts continues the one that just settled, so that one isn't told, and
    /// what it needed goes. Its news stays: it's still true, and told when this one ends. (A retry starts the agent again
    /// with nothing settled: its request stays.)
    pub(super) fn follow_runs(&mut self, kind: &str) {
        if kind == "agent_start" && self.runs.settled.take().is_some() {
            self.runs.request = None;
        }
        if let Some(ended) = self.view.take_ended() {
            self.runs.settled = Some((Instant::now() + SETTLE_GRACE, ended));
        }
    }

    /// No other run started: the user may hear how the settled one ended.
    pub(super) fn tell_settled(&mut self) {
        let Some((_, ended)) = self.runs.settled.take() else {
            return;
        };
        let end = RunEnd {
            outcome: ended.outcome,
            reply: ended.closing.reply,
            error: ended.closing.error,
            by_user: std::mem::take(&mut self.runs.by_user),
            request: self.runs.request.take(),
            news: self.runs.news.take(),
        };
        self.tell(Attention::Happened(Trigger::Settled(end)));
    }

    /// `question` shows for the first time.
    pub(super) fn tell_asked(&self, question: &Shown) {
        self.tell(Attention::Happened(Trigger::Asked(Asked::of(question))));
    }

    /// `questions` aren't open any more, answered or not: what the user was told of them goes.
    pub(super) fn tell_closed(&self, questions: Vec<String>) {
        if !questions.is_empty() {
            self.tell(Attention::QuestionsClosed(questions));
        }
    }

    pub(super) fn tell(&self, attention: Attention) {
        // The key first: the hook runs with no lock of the session's held.
        let key = lock(&self.shared).key;
        (self.hooks.attention)(key, attention);
    }
}
