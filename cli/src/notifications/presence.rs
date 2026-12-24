//! Which sessions the user is looking at now. An app says which one it shows while it's in use (`presence`), and its
//! word holds until it says otherwise or its connection ends. A `piton attach` client says nothing about itself, so
//! it counts for a while after each thing it sends.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use crate::session::{ClientId, SessionKey};

/// How long an attached client counts after it sent something.
const ATTACH_WINDOW: Duration = Duration::from_secs(120);

#[derive(Debug, Default)]
pub struct Presence {
    /// The session each app shows.
    apps: BTreeMap<ClientId, SessionKey>,
    /// When an attached client last sent something to each session.
    attached: BTreeMap<SessionKey, Instant>,
}

impl Presence {
    /// App connection `client` shows `session`, or none any more. Returns the one it showed until now, when that's
    /// another.
    pub fn shows(&mut self, client: ClientId, session: Option<SessionKey>) -> Option<SessionKey> {
        let before = match session {
            Some(session) => self.apps.insert(client, session),
            None => self.apps.remove(&client),
        };
        before.filter(|before| Some(*before) != session)
    }

    /// An attached client sent something to `session` at `now`.
    pub fn sent(&mut self, session: SessionKey, now: Instant) {
        self.attached
            .retain(|_, at| now.saturating_duration_since(*at) < ATTACH_WINDOW);
        self.attached.insert(session, now);
    }

    /// Whether the user is at `session` at `now`.
    pub fn at(&self, session: SessionKey, now: Instant) -> bool {
        self.apps.values().any(|shown| *shown == session)
            || self
                .attached
                .get(&session)
                .is_some_and(|at| now.saturating_duration_since(*at) < ATTACH_WINDOW)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_counts_for_the_session_it_shows_until_it_says_otherwise() {
        let now = Instant::now();
        let mut presence = Presence::default();
        presence.shows(1, Some(10));
        presence.shows(2, Some(10));
        assert!(
            presence.at(10, now) && !presence.at(11, now),
            "another session doesn't count"
        );
        assert_eq!(presence.shows(1, Some(10)), None, "still there");
        assert_eq!(presence.shows(1, Some(11)), Some(10));
        assert!(
            presence.at(10, now) && presence.at(11, now),
            "the other app still shows it"
        );
        assert_eq!(presence.shows(2, None), Some(10));
        assert!(!presence.at(10, now));
    }

    #[test]
    fn an_attached_client_counts_for_a_while_after_it_sent() {
        let start = Instant::now();
        let mut presence = Presence::default();
        presence.sent(10, start);
        assert!(presence.at(10, start + ATTACH_WINDOW - Duration::from_secs(1)));
        assert!(!presence.at(10, start + ATTACH_WINDOW));
        presence.sent(11, start + ATTACH_WINDOW);
        assert_eq!(presence.attached.len(), 1, "old ones go");
    }
}
