//! What happened in a session while the user seemed to be at it. It's told only when they turn out not to have been, or
//! to have left a question unanswered.
//!
//! - **A question** waits for an answer, so leaving the session doesn't deal with it: only an answer does.
//! - **Anything else** is news: they saw it when they used the device after it happened, with the session on screen long
//!   enough to notice. Not why the session left the screen decides, since another app can take the front with nobody
//!   there.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use super::Trigger;
use crate::session::SessionKey;

/// How long one is held: the 2 minutes a Mac without input counts as in use (`Presence.idleLimit` in the apps), and a few
/// seconds for it to notice and say so. An app still in use when it comes due then had input since.
pub const HOLD: Duration = Duration::from_secs(125);

/// How long news has to be on screen before leaving it counts as having seen it: what comes just as the user leaves,
/// they didn't.
const NOTICED: Duration = Duration::from_secs(3);

/// Names one wait of a held trigger, for the timer that comes back for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldId(u64);

#[derive(Debug)]
enum State {
    /// Until the timer of this id comes back.
    Waiting(HeldId),
    /// A question that came due with the user still there: it waits for them to leave.
    Shown,
}

#[derive(Debug)]
struct One {
    state: State,
    happened: Instant,
    trigger: Trigger,
}

/// Each session's held trigger, the newest.
#[derive(Debug, Default)]
pub struct Held {
    sessions: BTreeMap<SessionKey, One>,
    last: u64,
}

impl Held {
    fn next_id(&mut self) -> HeldId {
        self.last += 1;
        HeldId(self.last)
    }

    /// Holds what `happened` in `session`, in place of what was held for it. The caller's timer comes back with the id.
    pub fn hold(&mut self, session: SessionKey, trigger: Trigger, happened: Instant) -> HeldId {
        let id = self.next_id();
        let state = State::Waiting(id);
        self.sessions.insert(
            session,
            One {
                state,
                happened,
                trigger,
            },
        );
        id
    }

    /// The user dealt with `session`, or something newer is told: nothing held for it is.
    pub fn forget(&mut self, session: SessionKey) {
        self.sessions.remove(&session);
    }

    /// An app stopped showing `session` at `now`, its user's last input at `input` when that's known. Returns the id of a
    /// new wait, for a question they left unanswered after it had come due: the caller's timer starts again.
    pub fn left(&mut self, session: SessionKey, input: Option<Instant>, now: Instant) -> Option<HeldId> {
        let id = self.next_id();
        let one = self.sessions.get_mut(&session)?;
        match (&one.trigger, &one.state) {
            (Trigger::Asked(_), State::Shown) => {
                one.state = State::Waiting(id);
                return Some(id);
            }
            // Its timer still runs.
            (Trigger::Asked(_), State::Waiting(_)) => {}
            (Trigger::Settled(_) | Trigger::Exited, State::Waiting(_) | State::Shown) => {
                let used = input.is_some_and(|input| input > one.happened);
                if used && now.saturating_duration_since(one.happened) >= NOTICED {
                    self.sessions.remove(&session);
                }
            }
        }
        None
    }

    /// The wait `id` is over: what to tell, unless it was forgotten or replaced. `there`: the user is at the session.
    /// `asking`: a question still shows there, since one can close by itself.
    pub fn due(&mut self, session: SessionKey, id: HeldId, there: bool, asking: bool) -> Option<Trigger> {
        let one = self.sessions.get_mut(&session)?;
        match one.state {
            State::Waiting(waiting) if waiting == id => {}
            State::Waiting(_) | State::Shown => return None,
        }
        let tell = match &one.trigger {
            Trigger::Asked(_) if asking && there => {
                one.state = State::Shown;
                return None;
            }
            Trigger::Asked(_) => asking,
            Trigger::Settled(_) | Trigger::Exited => !there,
        };
        let one = self.sessions.remove(&session)?;
        tell.then_some(one.trigger)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::{Dialog, DialogKind};

    const SESSION: SessionKey = 7;

    fn after(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    fn question() -> Trigger {
        Trigger::Asked(Dialog {
            id: "d1".into(),
            kind: DialogKind::InApp,
            text: "Run it?".into(),
        })
    }

    #[test]
    fn news_on_screen_for_a_while_was_seen_by_who_then_leaves() {
        let start = Instant::now();
        let mut held = Held::default();
        let id = held.hold(SESSION, Trigger::Exited, after(start, 10));
        held.left(SESSION, Some(after(start, 13)), after(start, 13));
        assert_eq!(held.due(SESSION, id, false, false), None);
    }

    #[test]
    fn news_that_came_just_as_they_left_wasn_t() {
        let start = Instant::now();
        let mut held = Held::default();
        let id = held.hold(SESSION, Trigger::Exited, start);
        let left = start + Duration::from_millis(19);
        held.left(SESSION, Some(left), left);
        assert_eq!(held.due(SESSION, id, false, false), Some(Trigger::Exited));
    }

    #[test]
    fn without_input_since_its_told_when_due_however_the_session_left_the_screen() {
        let start = Instant::now();
        for input in [Some(after(start, 5)), None] {
            let mut held = Held::default();
            let id = held.hold(SESSION, Trigger::Exited, after(start, 10));
            held.left(SESSION, input, after(start, 60));
            held.left(SESSION + 1, Some(after(start, 60)), after(start, 60));
            assert_eq!(held.due(SESSION, id, false, false), Some(Trigger::Exited), "{input:?}");
            assert_eq!(held.due(SESSION, id, false, false), None, "once");
        }
    }

    #[test]
    fn a_question_left_unanswered_is_told_however_long_it_was_on_screen() {
        let start = Instant::now();
        for left in [start + Duration::from_millis(19), after(start, 60)] {
            let mut held = Held::default();
            let id = held.hold(SESSION, question(), start);
            assert_eq!(held.left(SESSION, Some(left), left), None, "its timer runs");
            assert_eq!(held.due(SESSION, id, false, true), Some(question()));
        }
    }

    #[test]
    fn a_question_due_while_they_re_there_waits_for_them_to_leave() {
        let start = Instant::now();
        let mut held = Held::default();
        let first = held.hold(SESSION, question(), start);
        assert_eq!(held.due(SESSION, first, true, true), None);
        let second = held.left(SESSION, Some(after(start, 200)), after(start, 200)).unwrap();
        assert_eq!(held.due(SESSION, first, false, true), None, "the first wait is over");
        assert_eq!(held.due(SESSION, second, true, true), None, "they came back");
        let third = held.left(SESSION, None, after(start, 400)).unwrap();
        assert_eq!(held.due(SESSION, third, false, true), Some(question()));
    }

    #[test]
    fn a_question_that_closed_or_was_answered_isn_t_told() {
        let now = Instant::now();
        let mut held = Held::default();
        let id = held.hold(SESSION, question(), now);
        assert_eq!(held.due(SESSION, id, false, false), None, "it closed by itself");
        let id = held.hold(SESSION, question(), now);
        held.forget(SESSION);
        assert_eq!(held.due(SESSION, id, false, true), None);
        assert_eq!(held.left(SESSION, Some(now), now), None);
    }

    #[test]
    fn news_isn_t_told_while_they_re_there_or_once_dealt_with() {
        let now = Instant::now();
        let mut held = Held::default();
        let id = held.hold(SESSION, Trigger::Exited, now);
        assert_eq!(held.due(SESSION, id, true, false), None);
        assert_eq!(held.due(SESSION, id, false, false), None, "it was settled then");
        let id = held.hold(SESSION, Trigger::Exited, now);
        held.forget(SESSION);
        assert_eq!(held.due(SESSION, id, false, false), None);
    }

    #[test]
    fn the_newest_replaces_the_one_before_with_its_own_time() {
        let start = Instant::now();
        let mut held = Held::default();
        let first = held.hold(SESSION, Trigger::Exited, start);
        let second = held.hold(SESSION, Trigger::Exited, after(start, 60));
        assert_eq!(held.due(SESSION, first, false, false), None);
        held.left(SESSION, Some(after(start, 30)), after(start, 90));
        assert_eq!(held.due(SESSION, second, false, false), Some(Trigger::Exited));
    }
}
