//! A list in parts that the apps are sent once, and then by its changes: for anything they show that changes a little at a
//! time. It's worked out once for all of them. Each part has a key, and a change is the parts that are new or different and
//! the keys of those that are gone.
//!
//! Lines: `{type: <name>, <about>, revision, parts}` has everything. `{type: <name>_change, <about>, revision, set, gone}`
//! turns the revision right before it into this one. An app that has another one missed something, and asks for everything
//! again. They go straight into each connection's own queue, in order, as a session's do.

use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
};

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender};

pub(super) trait Part: PartialEq + Serialize {
    /// Names it in its list, whatever it says.
    fn key(&self) -> String;
}

/// What a connection keeps for as long as it follows a feed: dropping it ends that.
pub type Following = Arc<()>;

/// Keeps nothing of its connection alive: a closed one ends when it lets go of its queue, also while the list doesn't change.
struct Follower {
    following: Weak<()>,
    out: WeakUnboundedSender<Arc<str>>,
}

impl Follower {
    /// Its connection's queue, while it follows.
    fn out(&self) -> Option<UnboundedSender<Arc<str>>> {
        let _following = self.following.upgrade()?;
        self.out.upgrade().filter(|out| !out.is_closed())
    }
}

pub(super) struct Feed<P> {
    name: &'static str,
    /// What it's about, in each of its lines.
    about: (&'static str, u64),
    parts: BTreeMap<String, P>,
    revision: u64,
    followers: Vec<Follower>,
}

/// A part as it's sent, with its key.
#[derive(Serialize)]
struct Keyed<'a, P> {
    key: &'a str,
    #[serde(flatten)]
    part: &'a P,
}

fn keyed<P: Part>(parts: Vec<P>) -> BTreeMap<String, P> {
    parts.into_iter().map(|part| (part.key(), part)).collect()
}

impl<P: Part> Feed<P> {
    pub fn new(name: &'static str, about: (&'static str, u64), parts: Vec<P>) -> Self {
        Self {
            name,
            about,
            parts: keyed(parts),
            revision: 1,
            followers: Vec::new(),
        }
    }

    /// Whether anyone still follows it.
    pub fn followed(&self) -> bool {
        self.followers.iter().any(|follower| follower.out().is_some())
    }

    /// Sends everything to `out`, and each change from now on, for as long as `following` is kept.
    pub fn follow(&mut self, following: &Weak<()>, out: &UnboundedSender<Arc<str>>) {
        let follower = Follower {
            following: following.clone(),
            out: out.downgrade(),
        };
        if follower.out().is_none() {
            return;
        }
        let parts: Vec<_> = self.parts.iter().map(|(key, part)| Keyed { key, part }).collect();
        let _ = out.send(self.line("", json!({"parts": parts})));
        self.followers.push(follower);
    }

    /// The list is `parts` now: what's different is sent.
    pub fn replace(&mut self, parts: Vec<P>) {
        let parts = keyed(parts);
        let set: Vec<_> = parts
            .iter()
            .filter(|(key, part)| self.parts.get(*key) != Some(part))
            .map(|(key, part)| Keyed { key, part })
            .collect();
        let gone: Vec<&String> = self.parts.keys().filter(|key| !parts.contains_key(*key)).collect();
        if set.is_empty() && gone.is_empty() {
            return;
        }
        let change = json!({"set": set, "gone": gone});
        self.revision += 1;
        let line = self.line("_change", change);
        self.parts = parts;
        self.followers
            .retain(|follower| follower.out().is_some_and(|out| out.send(line.clone()).is_ok()));
    }

    fn line(&self, kind: &str, mut content: Value) -> Arc<str> {
        let (about, id) = self.about;
        content["type"] = json!(format!("{}{kind}", self.name));
        content[about] = json!(id);
        content["revision"] = json!(self.revision);
        content.to_string().into()
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use super::*;

    #[derive(Debug, Clone, PartialEq, Serialize)]
    struct Row {
        id: u64,
        says: u64,
    }

    impl Part for Row {
        fn key(&self) -> String {
            format!("row/{}", self.id)
        }
    }

    /// An app that only applies what it's sent, as the real ones do.
    struct App {
        following: Option<Following>,
        out: UnboundedSender<Arc<str>>,
        lines: UnboundedReceiver<Arc<str>>,
        rows: BTreeMap<String, Value>,
        revision: u64,
        missed: bool,
    }

    impl App {
        fn new() -> Self {
            let (out, lines) = unbounded_channel();
            Self {
                following: None,
                out,
                lines,
                rows: BTreeMap::new(),
                revision: 0,
                missed: false,
            }
        }

        fn follow(&mut self, feed: &mut Feed<Row>) {
            let following = Following::default();
            feed.follow(&Arc::downgrade(&following), &self.out);
            self.following = Some(following);
        }

        /// How many lines there were.
        fn read(&mut self) -> usize {
            let mut count = 0;
            while let Ok(line) = self.lines.try_recv() {
                count += 1;
                let line: Value = serde_json::from_str(&line).unwrap();
                let revision = line["revision"].as_u64().unwrap();
                assert_eq!(line["about"], json!(7));
                // As the real app: until everything comes again, it takes nothing.
                let follows = line["type"] == "rows" || (!self.missed && revision == self.revision + 1);
                if !follows {
                    self.missed = true;
                    continue;
                }
                self.missed = false;
                let set = match line["type"].as_str().unwrap() {
                    "rows" => {
                        self.rows.clear();
                        &line["parts"]
                    }
                    "rows_change" => {
                        for gone in line["gone"].as_array().unwrap() {
                            assert!(self.rows.remove(gone.as_str().unwrap()).is_some());
                        }
                        &line["set"]
                    }
                    other => panic!("{other}"),
                };
                for part in set.as_array().unwrap() {
                    self.rows.insert(part["key"].as_str().unwrap().into(), part.clone());
                }
                self.revision = revision;
            }
            count
        }
    }

    fn row(id: u64, says: u64) -> Row {
        Row { id, says }
    }

    #[test]
    fn only_what_changed_is_sent() {
        let mut feed = Feed::new("rows", ("about", 7), vec![row(1, 1), row(2, 1)]);
        assert!(!feed.followed());
        let mut app = App::new();
        app.follow(&mut feed);
        assert!(feed.followed());
        assert_eq!(app.read(), 1);
        feed.replace(vec![row(2, 1), row(1, 1)]);
        assert_eq!(app.read(), 0, "nothing changed");
        feed.replace(vec![row(2, 2), row(3, 1)]);
        let line: Value = serde_json::from_str(&app.lines.try_recv().unwrap()).unwrap();
        assert_eq!(
            line,
            json!({"type": "rows_change", "about": 7, "revision": 2, "gone": ["row/1"],
                "set": [{"key": "row/2", "id": 2, "says": 2}, {"key": "row/3", "id": 3, "says": 1}]})
        );
        app.following = None;
        assert!(!feed.followed());
        feed.replace(vec![]);
        assert_eq!(app.read(), 0, "it stopped");
    }

    /// What a closed connection's writer waits for: nobody has its queue any more, though nothing changed since.
    #[test]
    fn a_closed_connection_is_let_go_at_once() {
        let mut feed = Feed::new("rows", ("about", 7), vec![row(1, 1)]);
        let (mut closing, mut other) = (App::new(), App::new());
        closing.follow(&mut feed);
        other.follow(&mut feed);
        let App {
            following,
            out,
            mut lines,
            ..
        } = closing;
        drop((following, out));
        assert!(lines.try_recv().is_ok(), "what it was sent before");
        assert_eq!(
            lines.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)
        );
        assert!(feed.followed());
    }

    /// One that stopped before its request was dealt with gets nothing.
    #[test]
    fn one_that_left_already_isnt_followed() {
        let mut feed = Feed::new("rows", ("about", 7), vec![row(1, 1)]);
        let mut app = App::new();
        feed.follow(&Weak::new(), &app.out);
        assert!(!feed.followed());
        assert_eq!(app.read(), 0);
    }

    /// After any changes, however often an app came and went, and whatever line of its got lost, it has what a new one gets: one
    /// that missed a line notices with the next, and asks for everything again.
    #[test]
    fn an_app_has_what_a_new_one_gets() {
        let mut random = crate::sync::Random(7);
        let mut feed = Feed::new("rows", ("about", 7), Vec::new());
        let mut apps = [App::new(), App::new()];
        let mut rows: BTreeMap<u64, u64> = BTreeMap::new();
        let mut lost = 0;
        for _ in 0..3_000 {
            match random.below(7) {
                // A line gets lost on the way to an app.
                3 => {
                    rows.insert(random.below(20) as u64, 10 + random.below(1_000) as u64);
                    feed.replace(rows.iter().map(|(id, says)| row(*id, *says)).collect());
                    lost += usize::from(apps[random.below(2)].lines.try_recv().is_ok());
                    rows.insert(random.below(20) as u64, 2_000 + random.below(1_000) as u64);
                }
                0 => drop(rows.remove(&(random.below(20) as u64))),
                1 => {
                    let app = &mut apps[random.below(2)];
                    app.follow(&mut feed);
                }
                2 => apps[random.below(2)].following = None,
                _ => drop(rows.insert(random.below(20) as u64, random.below(3) as u64)),
            }
            feed.replace(rows.iter().map(|(id, says)| row(*id, *says)).collect());
            let mut new = App::new();
            new.follow(&mut feed);
            new.read();
            for app in &mut apps {
                app.read();
                if app.missed && app.following.is_some() {
                    app.follow(&mut feed);
                    app.read();
                }
                if app.following.is_some() {
                    assert_eq!((&app.rows, app.revision), (&new.rows, new.revision));
                }
            }
        }
        assert!(lost > 100, "{lost}");
    }
}
