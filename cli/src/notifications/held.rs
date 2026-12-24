//! What happened in a session while the user seemed to be at it. It's told only when they turn out not to have been: the
//! question is whether they used the device after it happened, not why the session left its screen, since another app can
//! take the front with nobody there.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use super::Trigger;
use crate::session::SessionKey;

/// How long one is held: the 2 minutes a Mac without input counts as in use (`Presence.idleLimit` in the apps), and a few
/// seconds for it to notice and say so. An app still in use when it comes due then had input since.
pub const HOLD: Duration = Duration::from_secs(125);

/// Names one held trigger, for the timer that comes back for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldId(u64);

#[derive(Debug)]
struct One {
    id: HeldId,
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
    /// Holds what `happened` in `session`, in place of what was held for it.
    pub fn hold(&mut self, session: SessionKey, trigger: Trigger, happened: Instant) -> HeldId {
        self.last += 1;
        let id = HeldId(self.last);
        self.sessions.insert(session, One { id, happened, trigger });
        id
    }

    /// The user dealt with `session`, or something newer is told: nothing held for it is.
    pub fn forget(&mut self, session: SessionKey) {
        self.sessions.remove(&session);
    }

    /// An app stopped showing `session`, its user's last input at `input`: after it happened, they saw it.
    pub fn left(&mut self, session: SessionKey, input: Instant) {
        if self.sessions.get(&session).is_some_and(|one| input > one.happened) {
            self.sessions.remove(&session);
        }
    }

    /// `id` comes due: what to tell, unless it was forgotten or replaced, or the user is still `there`.
    pub fn due(&mut self, session: SessionKey, id: HeldId, there: bool) -> Option<Trigger> {
        if self.sessions.get(&session)?.id != id {
            return None;
        }
        let one = self.sessions.remove(&session)?;
        (!there).then_some(one.trigger)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: SessionKey = 7;

    fn after(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    #[test]
    fn input_after_it_happened_means_they_saw_it() {
        let start = Instant::now();
        let mut held = Held::default();
        let id = held.hold(SESSION, Trigger::Exited, after(start, 10));
        held.left(SESSION, after(start, 20));
        assert_eq!(held.due(SESSION, id, false), None);
    }

    #[test]
    fn without_input_since_its_told_when_due_however_the_session_left_the_screen() {
        let start = Instant::now();
        let mut held = Held::default();
        let id = held.hold(SESSION, Trigger::Exited, after(start, 10));
        held.left(SESSION, after(start, 5));
        held.left(SESSION + 1, after(start, 20));
        assert_eq!(held.due(SESSION, id, false), Some(Trigger::Exited));
        assert_eq!(held.due(SESSION, id, false), None, "once");
    }

    #[test]
    fn its_not_told_while_theyre_there_or_once_dealt_with() {
        let now = Instant::now();
        let mut held = Held::default();
        let id = held.hold(SESSION, Trigger::Exited, now);
        assert_eq!(held.due(SESSION, id, true), None);
        assert_eq!(held.due(SESSION, id, false), None, "it was settled then");
        let id = held.hold(SESSION, Trigger::Exited, now);
        held.forget(SESSION);
        assert_eq!(held.due(SESSION, id, false), None);
    }

    #[test]
    fn the_newest_replaces_the_one_before_with_its_own_time() {
        let start = Instant::now();
        let mut held = Held::default();
        let first = held.hold(SESSION, Trigger::Exited, start);
        let second = held.hold(SESSION, Trigger::Exited, after(start, 60));
        assert_eq!(held.due(SESSION, first, false), None);
        held.left(SESSION, after(start, 30));
        assert_eq!(held.due(SESSION, second, false), Some(Trigger::Exited));
    }
}
