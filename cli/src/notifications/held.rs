//! What happened in a session while the user seemed to be at it. It's told only when they turn out not to have been, or
//! to have left a question unanswered.
//!
//! - **A question** waits for an answer, so leaving the session doesn't deal with it: only an answer does.
//! - **Anything else** is news: they saw it when they used the device after it happened, with the session on screen long
//!   enough to notice. Not why the session left the screen decides, since another app can take the front with nobody
//!   there. An agent's work that only marks the session unread is news too, kept apart: it never takes the place of
//!   what a push would tell.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use super::{Asked, Telling, Trigger};
use crate::session::SessionKey;

/// How long one is held: the 2 minutes a Mac without input counts as in use (`Presence.idleLimit` in the apps), and a few
/// seconds for it to notice and say so. An app still in use when it comes due then had input since.
pub const HOLD: Duration = Duration::from_secs(125);

/// How long news has to be on screen before leaving it counts as having seen it: what comes just as the user leaves,
/// they didn't.
const NOTICED: Duration = Duration::from_secs(3);

/// Names one wait of what's held, for the timer that comes back for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldId(u64);

#[derive(Debug)]
struct News {
    id: HeldId,
    happened: Instant,
    trigger: Trigger,
}

#[derive(Debug)]
struct Question {
    asked: Asked,
    wait: Wait,
}

#[derive(Debug, PartialEq, Eq)]
enum Wait {
    /// Until the timer of this id comes back.
    Running(HeldId),
    /// It came due with the user still there: it waits for them to leave.
    ForLeaving,
}

/// What's held for one session: its newest news to push, its newest that only marks it unread, and each question, since
/// several can be open at once.
#[derive(Debug, Default)]
struct OfSession {
    news: Option<News>,
    unread: Option<News>,
    questions: Vec<Question>,
}

#[derive(Debug, Default)]
pub struct Held {
    sessions: BTreeMap<SessionKey, OfSession>,
    last: u64,
}

impl Held {
    /// Holds what `happened` in `session`; news takes the place of older news of its kind. The caller's timer comes back
    /// with the id.
    pub fn hold(&mut self, session: SessionKey, trigger: Trigger, happened: Instant) -> HeldId {
        self.last += 1;
        let id = HeldId(self.last);
        let held = self.sessions.entry(session).or_default();
        match trigger {
            Trigger::Asked(asked) => held.questions.push(Question {
                asked,
                wait: Wait::Running(id),
            }),
            trigger @ (Trigger::Settled(_)
            | Trigger::StartFailed { .. }
            | Trigger::Exited
            | Trigger::DeleteFailed { .. }
            | Trigger::ClearFailed { .. }
            | Trigger::ProcessLeft { .. }) => {
                let slot = match trigger.telling() {
                    Telling::Push(_) => &mut held.news,
                    Telling::Unread | Telling::Nothing => &mut held.unread,
                };
                *slot = Some(News { id, happened, trigger });
            }
        }
        id
    }

    /// The user acted on `session`, or something newer is told: its news isn't. A question stays until it closes.
    pub fn forget_news(&mut self, session: SessionKey) {
        if let Some(held) = self.sessions.get_mut(&session) {
            held.news = None;
            held.unread = None;
        }
        self.tidy(session);
    }

    /// `session` is marked unread for something newer: what's held only to mark it isn't needed. A push still is.
    pub fn forget_unread(&mut self, session: SessionKey) {
        if let Some(held) = self.sessions.get_mut(&session) {
            held.unread = None;
        }
        self.tidy(session);
    }

    /// The user keeps `session` for later: nothing held for it is told.
    pub fn forget_all(&mut self, session: SessionKey) {
        self.sessions.remove(&session);
    }

    /// An app stopped showing `session` at `now`, its user's last input at `input` when that's known. Returns the new
    /// waits, of the questions that had come due before: the caller's timers start again.
    pub fn left(&mut self, session: SessionKey, input: Option<Instant>, now: Instant) -> Vec<HeldId> {
        let Some(held) = self.sessions.get_mut(&session) else {
            return Vec::new();
        };
        for slot in [&mut held.news, &mut held.unread] {
            slot.take_if(|news| {
                input.is_some_and(|input| input > news.happened)
                    && now.saturating_duration_since(news.happened) >= NOTICED
            });
        }
        let mut waits = Vec::new();
        for question in &mut held.questions {
            if question.wait == Wait::ForLeaving {
                self.last += 1;
                question.wait = Wait::Running(HeldId(self.last));
                waits.push(HeldId(self.last));
            }
        }
        self.tidy(session);
        waits
    }

    /// The wait `id` is over: what to tell, unless it was forgotten or replaced. `there`: the user is at the session.
    /// `open`: the ids of the questions seen there; one among them has no answer yet.
    pub fn due(&mut self, session: SessionKey, id: HeldId, there: bool, open: &[String]) -> Option<Trigger> {
        let held = self.sessions.get_mut(&session)?;
        let of_id = |slot: &mut Option<News>| slot.take_if(|news| news.id == id);
        let tell = if let Some(news) = of_id(&mut held.news).or_else(|| of_id(&mut held.unread)) {
            (!there).then_some(news.trigger)
        } else {
            let at = held.questions.iter().position(|q| q.wait == Wait::Running(id))?;
            match (open.contains(&held.questions[at].asked.id), there) {
                (true, true) => {
                    held.questions[at].wait = Wait::ForLeaving;
                    None
                }
                (true, false) => Some(Trigger::Asked(held.questions.remove(at).asked)),
                (false, _) => {
                    held.questions.remove(at);
                    None
                }
            }
        };
        self.tidy(session);
        tell
    }

    fn tidy(&mut self, session: SessionKey) {
        if self
            .sessions
            .get(&session)
            .is_some_and(|held| held.news.is_none() && held.unread.is_none() && held.questions.is_empty())
        {
            self.sessions.remove(&session);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        notifications::{Answered, RunEnd},
        session::runs::Outcome,
    };

    const SESSION: SessionKey = 7;

    fn after(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    fn question(id: &str) -> Trigger {
        Trigger::Asked(Asked {
            id: id.into(),
            answered: Answered::InApp,
            text: "Run it?".into(),
        })
    }

    fn open(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    /// An agent's work that went on without the user.
    fn quiet() -> Trigger {
        Trigger::Settled(RunEnd {
            outcome: Outcome::Done,
            reply: "Started #12.".into(),
            error: None,
            by_user: false,
            request: None,
            news: None,
        })
    }

    #[test]
    fn what_only_marks_unread_never_drops_what_a_push_tells() {
        let start = Instant::now();
        let mut held = Held::default();
        let push = held.hold(SESSION, Trigger::Exited, start);
        let first = held.hold(SESSION, quiet(), after(start, 10));
        let second = held.hold(SESSION, quiet(), after(start, 20));
        assert_eq!(held.due(SESSION, first, false, &[]), None, "replaced by its own kind");
        assert_eq!(held.due(SESSION, second, false, &[]), Some(quiet()));
        held.hold(SESSION, quiet(), after(start, 30));
        held.forget_unread(SESSION);
        assert_eq!(held.due(SESSION, push, false, &[]), Some(Trigger::Exited));
        assert!(held.sessions.is_empty(), "nothing is left behind");
    }

    #[test]
    fn what_only_marks_unread_is_dropped_once_seen_or_dealt_with() {
        let start = Instant::now();
        let mut held = Held::default();
        let id = held.hold(SESSION, quiet(), start);
        held.left(SESSION, Some(after(start, 5)), after(start, 5));
        assert_eq!(held.due(SESSION, id, false, &[]), None);
        let id = held.hold(SESSION, quiet(), start);
        held.forget_news(SESSION);
        assert_eq!(held.due(SESSION, id, false, &[]), None);
    }

    #[test]
    fn news_on_screen_for_a_while_was_seen_by_who_then_leaves() {
        let start = Instant::now();
        let mut held = Held::default();
        let id = held.hold(SESSION, Trigger::Exited, after(start, 10));
        held.left(SESSION, Some(after(start, 13)), after(start, 13));
        assert_eq!(held.due(SESSION, id, false, &[]), None);
    }

    #[test]
    fn news_that_came_just_as_they_left_wasn_t() {
        let start = Instant::now();
        let mut held = Held::default();
        let id = held.hold(SESSION, Trigger::Exited, start);
        let left = start + Duration::from_millis(19);
        held.left(SESSION, Some(left), left);
        assert_eq!(held.due(SESSION, id, false, &[]), Some(Trigger::Exited));
    }

    #[test]
    fn without_input_since_its_told_when_due_however_the_session_left_the_screen() {
        let start = Instant::now();
        for input in [Some(after(start, 5)), None] {
            let mut held = Held::default();
            let id = held.hold(SESSION, Trigger::Exited, after(start, 10));
            held.left(SESSION, input, after(start, 60));
            held.left(SESSION + 1, Some(after(start, 60)), after(start, 60));
            assert_eq!(held.due(SESSION, id, false, &[]), Some(Trigger::Exited), "{input:?}");
            assert_eq!(held.due(SESSION, id, false, &[]), None, "once");
        }
    }

    #[test]
    fn a_question_left_unanswered_is_told_however_long_it_was_on_screen() {
        let start = Instant::now();
        for left in [start + Duration::from_millis(19), after(start, 60)] {
            let mut held = Held::default();
            let id = held.hold(SESSION, question("a"), start);
            assert_eq!(held.left(SESSION, Some(left), left), [], "its timer runs");
            assert_eq!(held.due(SESSION, id, false, &open(&["a"])), Some(question("a")));
        }
    }

    #[test]
    fn a_question_due_while_they_re_there_waits_for_them_to_leave() {
        let start = Instant::now();
        let shows = open(&["a"]);
        let mut held = Held::default();
        let first = held.hold(SESSION, question("a"), start);
        assert_eq!(held.due(SESSION, first, true, &shows), None);
        let second = held.left(SESSION, Some(after(start, 200)), after(start, 200))[0];
        assert_eq!(held.due(SESSION, first, false, &shows), None, "the first wait is over");
        assert_eq!(held.due(SESSION, second, true, &shows), None, "they came back");
        let third = held.left(SESSION, None, after(start, 400))[0];
        assert_eq!(held.due(SESSION, third, false, &shows), Some(question("a")));
    }

    #[test]
    fn answering_one_question_leaves_the_other_held() {
        let start = Instant::now();
        let mut held = Held::default();
        let a = held.hold(SESSION, question("a"), start);
        let b = held.hold(SESSION, question("b"), start);
        held.forget_news(SESSION);
        let shows = open(&["b"]);
        assert_eq!(held.due(SESSION, a, false, &shows), None, "answered");
        assert_eq!(held.due(SESSION, b, true, &shows), None, "they're still there");
        let again = held.left(SESSION, Some(after(start, 200)), after(start, 200));
        assert_eq!(again.len(), 1);
        assert_eq!(held.due(SESSION, again[0], false, &shows), Some(question("b")));
        assert!(held.sessions.is_empty(), "nothing is left behind");
    }

    #[test]
    fn a_question_of_a_session_kept_for_later_isn_t_told() {
        let now = Instant::now();
        let mut held = Held::default();
        let id = held.hold(SESSION, question("a"), now);
        held.forget_all(SESSION);
        assert_eq!(held.due(SESSION, id, false, &open(&["a"])), None);
        assert_eq!(held.left(SESSION, Some(now), now), []);
    }

    #[test]
    fn news_isn_t_told_while_they_re_there_or_once_dealt_with() {
        let now = Instant::now();
        let mut held = Held::default();
        let id = held.hold(SESSION, Trigger::Exited, now);
        assert_eq!(held.due(SESSION, id, true, &[]), None);
        assert_eq!(held.due(SESSION, id, false, &[]), None, "it was settled then");
        let id = held.hold(SESSION, Trigger::Exited, now);
        held.forget_news(SESSION);
        assert_eq!(held.due(SESSION, id, false, &[]), None);
    }

    #[test]
    fn newer_news_replaces_the_one_before_with_its_own_time() {
        let start = Instant::now();
        let mut held = Held::default();
        let first = held.hold(SESSION, Trigger::Exited, start);
        let second = held.hold(SESSION, Trigger::Exited, after(start, 60));
        assert_eq!(held.due(SESSION, first, false, &[]), None);
        held.left(SESSION, Some(after(start, 30)), after(start, 90));
        assert_eq!(held.due(SESSION, second, false, &[]), Some(Trigger::Exited));
    }
}
