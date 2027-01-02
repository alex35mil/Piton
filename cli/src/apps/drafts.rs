//! The drafts one connection is sent without asking (`daemon/drafts.rs`): all of them when the app subscribes, then each
//! change as that one draft. They come in the order they were made and none is left out, so what an app has is exact at the
//! revision of the last line. A connection that fell too far behind gets all of them again.

use std::sync::Arc;

use serde_json::json;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};

use crate::{
    daemon::{Changes, DraftAnswer, ShownDrafts},
    session::Draft,
};

/// Reads all of them, with every change after.
type Follow = dyn Fn() -> (ShownDrafts, Changes) + Send + Sync;
/// A change as the app gets it; none when it can't be shown.
type Shown = dyn Fn(&DraftAnswer<Draft>) -> Option<DraftAnswer> + Send + Sync;

pub(super) struct Drafts {
    follow: Box<Follow>,
    shown: Box<Shown>,
    /// None until the app subscribes: it's sent nothing.
    changes: Option<Changes>,
}

impl Drafts {
    pub fn new(
        follow: impl Fn() -> (ShownDrafts, Changes) + Send + Sync + 'static,
        shown: impl Fn(&DraftAnswer<Draft>) -> Option<DraftAnswer> + Send + Sync + 'static,
    ) -> Self {
        Self {
            follow: Box::new(follow),
            shown: Box::new(shown),
            changes: None,
        }
    }

    /// The line with all of them; their changes come after it.
    pub fn subscribe(&mut self) -> Arc<str> {
        let (drafts, changes) = (self.follow)();
        self.changes = Some(changes);
        let mut line = json!(drafts);
        line["type"] = json!("drafts");
        line.to_string().into()
    }

    /// The line for the next change; waits for ever before the app subscribed. Dropping it loses nothing. None for a change
    /// that can't be shown.
    pub async fn next(&mut self) -> Option<Arc<str>> {
        let Some(changes) = &mut self.changes else {
            return std::future::pending().await;
        };
        match changes.recv().await {
            Ok(change) => self.line(&change),
            Err(RecvError::Lagged(_)) => Some(self.subscribe()),
            // The daemon ends.
            Err(RecvError::Closed) => std::future::pending().await,
        }
    }

    /// The lines for the changes made by now: they go before a session list, which may already have a session whose first
    /// prompt is among them.
    pub fn made(&mut self) -> Vec<Arc<str>> {
        let mut lines = Vec::new();
        while let Some(changes) = &mut self.changes {
            match changes.try_recv() {
                Ok(change) => lines.extend(self.line(&change)),
                Err(TryRecvError::Lagged(_)) => lines.push(self.subscribe()),
                Err(TryRecvError::Empty | TryRecvError::Closed) => break,
            }
        }
        lines
    }

    fn line(&self, change: &DraftAnswer<Draft>) -> Option<Arc<str>> {
        let change = (self.shown)(change)?;
        Some(change.in_reply(json!({"type": "draft"})).to_string().into())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::sync::broadcast;

    use super::*;
    use crate::{
        daemon::{DraftNow, ShownDraft},
        session::{DraftKey, DraftTarget},
    };

    fn draft(text: &str) -> Draft {
        Draft {
            key: DraftKey::parse("box").unwrap(),
            text: crate::session::message_text::MessageText::read(text),
            images: Vec::new(),
            target: DraftTarget::Session { session: 7 },
            updated_at: 1,
        }
    }

    /// Two changes may wait; the test makes them, and says what a reader gets as all of them.
    fn drafts() -> (Drafts, broadcast::Sender<Arc<DraftAnswer<Draft>>>) {
        let changed = broadcast::channel(2).0;
        let from = changed.clone();
        let follow = move || {
            let all = ShownDrafts {
                drafts: vec![ShownDraft::Session(draft("all"))],
                revision: 4,
            };
            (all, from.subscribe())
        };
        let shown = |change: &DraftAnswer<Draft>| {
            let DraftNow::Draft(draft) = &change.now else {
                return None;
            };
            Some(DraftAnswer {
                now: DraftNow::Draft(Box::new(ShownDraft::Session(*draft.clone()))),
                revision: change.revision,
            })
        };
        (Drafts::new(follow, shown), changed)
    }

    fn change(text: &str, revision: u64) -> Arc<DraftAnswer<Draft>> {
        Arc::new(DraftAnswer {
            now: DraftNow::Draft(Box::new(draft(text))),
            revision,
        })
    }

    fn read(line: &str) -> (String, String, u64) {
        let line: serde_json::Value = serde_json::from_str(line).unwrap();
        let draft = match line["type"].as_str().unwrap() {
            "drafts" => &line["drafts"][0],
            _ => &line["draft"],
        };
        let text = draft["text"][0]["text"].as_str().unwrap().to_string();
        (
            line["type"].as_str().unwrap().into(),
            text,
            line["revision"].as_u64().unwrap(),
        )
    }

    #[tokio::test]
    async fn all_of_them_then_each_change() {
        let (mut drafts, changed) = drafts();
        let waits = tokio::time::timeout(Duration::from_millis(20), drafts.next()).await;
        assert!(waits.is_err(), "not subscribed");
        assert!(drafts.made().is_empty());
        assert_eq!(read(&drafts.subscribe()), ("drafts".into(), "all".into(), 4));
        changed.send(change("a", 5)).unwrap();
        assert_eq!(read(&drafts.next().await.unwrap()), ("draft".into(), "a".into(), 5));
        changed.send(change("ab", 6)).unwrap();
        changed.send(change("abc", 7)).unwrap();
        let made: Vec<_> = drafts.made().iter().map(|line| read(line).1).collect();
        assert_eq!(made, ["ab", "abc"]);
        assert!(drafts.made().is_empty());
    }

    #[tokio::test]
    async fn one_that_fell_behind_gets_all_of_them_again() {
        let (mut drafts, changed) = drafts();
        for waiting in [false, true] {
            drafts.subscribe();
            for n in 5..8 {
                changed.send(change("missed", n)).unwrap();
            }
            let line = match waiting {
                false => drafts.next().await.unwrap(),
                true => drafts.made().remove(0),
            };
            assert_eq!(read(&line), ("drafts".into(), "all".into(), 4));
            assert!(drafts.made().is_empty());
        }
    }
}
