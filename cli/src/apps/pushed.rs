//! What one connection is sent without asking: the session list and the daemon's state, as they change, and the
//! notifications that go after them.
//!
//! A connection gets the newest list, never a queue of old ones. Building one takes a while (it reads the state database
//! and the projects' configuration), so it's done off the connection's loop, one at a time. Whatever changes meanwhile
//! makes one more once it's sent, however many changes there were.

use std::sync::Arc;

use tokio::task::JoinHandle;

/// The two lines, built together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Built {
    pub list: String,
    pub state: String,
}

pub(super) struct Pushed {
    build: Arc<dyn Fn() -> Built + Send + Sync>,
    building: Building,
    /// What the app has.
    sent: Option<Built>,
    /// Notifications no build has begun since: each goes after a list built after it happened, which marks its session
    /// unread (the app drops the notifications of sessions that aren't).
    notifications: Vec<Arc<str>>,
}

enum Building {
    /// The app didn't subscribe: it's sent nothing.
    Unsubscribed,
    /// Nothing changed since the last build.
    Idle,
    Running {
        task: JoinHandle<Built>,
        /// The ones waiting when it began: they go after it.
        notifications: Vec<Arc<str>>,
        /// Something changed since it began.
        stale: bool,
    },
}

impl Pushed {
    pub fn new(build: impl Fn() -> Built + Send + Sync + 'static) -> Self {
        Self {
            build: Arc::new(build),
            building: Building::Unsubscribed,
            sent: None,
            notifications: Vec::new(),
        }
    }

    /// The app subscribes: it's sent both lines, again when it had them.
    pub fn subscribe(&mut self) {
        self.sent = None;
        match self.building {
            Building::Unsubscribed => self.start(),
            Building::Idle | Building::Running { .. } => self.changed(),
        }
    }

    /// Something in the list or the state may have changed.
    pub fn changed(&mut self) {
        match &mut self.building {
            Building::Unsubscribed => {}
            Building::Idle => self.start(),
            Building::Running { stale, .. } => *stale = true,
        }
    }

    /// A notification for the app to show.
    pub fn notify(&mut self, line: Arc<str>) {
        match self.building {
            Building::Unsubscribed => {}
            Building::Idle | Building::Running { .. } => {
                self.notifications.push(line);
                self.changed();
            }
        }
    }

    /// The lines to send once the build going on is done; waits for ever while none is. Dropping it loses nothing.
    pub async fn next(&mut self) -> Vec<Arc<str>> {
        let Building::Running { task, .. } = &mut self.building else {
            return std::future::pending().await;
        };
        let built = task.await;
        let Building::Running {
            notifications, stale, ..
        } = std::mem::replace(&mut self.building, Building::Idle)
        else {
            return Vec::new();
        };
        let mut lines = Vec::new();
        match built {
            Ok(built) => {
                let sent = self.sent.as_ref();
                if sent.map(|sent| &sent.list) != Some(&built.list) {
                    lines.push(built.list.as_str().into());
                }
                if sent.map(|sent| &sent.state) != Some(&built.state) {
                    lines.push(built.state.as_str().into());
                }
                self.sent = Some(built);
            }
            // It panicked: the next change builds another.
            Err(e) => crate::log!("the session list wasn't built: {e}"),
        }
        lines.extend(notifications);
        if stale {
            self.start();
        }
        lines
    }

    fn start(&mut self) {
        let build = self.build.clone();
        self.building = Building::Running {
            task: tokio::task::spawn_blocking(move || build()),
            notifications: std::mem::take(&mut self.notifications),
            stale: false,
        };
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        time::Duration,
    };

    use super::*;

    /// Lines built from a counter that goes up with each build; each build waits for a word on `go`.
    fn counted() -> (Pushed, mpsc::Sender<()>, Arc<AtomicUsize>) {
        let (go, wait) = mpsc::channel();
        let (wait, builds) = (Mutex::new(wait), Arc::new(AtomicUsize::new(0)));
        let count = builds.clone();
        let pushed = Pushed::new(move || {
            let n = count.fetch_add(1, Ordering::SeqCst) + 1;
            let _ = wait.lock().unwrap().recv();
            Built {
                list: format!("list {n}"),
                state: "state".into(),
            }
        });
        (pushed, go, builds)
    }

    async fn nothing_comes(pushed: &mut Pushed) -> bool {
        tokio::time::timeout(Duration::from_millis(50), pushed.next())
            .await
            .is_err()
    }

    fn lines(lines: &[&str]) -> Vec<Arc<str>> {
        lines.iter().map(|line| Arc::from(*line)).collect()
    }

    #[tokio::test]
    async fn a_burst_makes_one_more_list() {
        let (mut pushed, go, builds) = counted();
        pushed.changed();
        assert!(nothing_comes(&mut pushed).await, "not subscribed");
        pushed.subscribe();
        for _ in 0..40 {
            pushed.changed();
        }
        // Waiting for it and giving up loses nothing.
        assert!(nothing_comes(&mut pushed).await);
        go.send(()).unwrap();
        // The first goes out before the next is built.
        assert_eq!(pushed.next().await, lines(&["list 1", "state"]));
        go.send(()).unwrap();
        // The state didn't change: only the list is sent.
        assert_eq!(pushed.next().await, lines(&["list 2"]));
        assert!(nothing_comes(&mut pushed).await);
        assert_eq!(builds.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_notification_goes_after_a_list_built_since() {
        let (mut pushed, go, _builds) = counted();
        pushed.notify("dropped".into());
        pushed.subscribe();
        pushed.notify("asked".into());
        go.send(()).unwrap();
        assert_eq!(pushed.next().await, lines(&["list 1", "state"]));
        go.send(()).unwrap();
        assert_eq!(pushed.next().await, lines(&["list 2", "asked"]));
    }

    #[tokio::test]
    async fn subscribing_again_sends_both_again() {
        let mut pushed = Pushed::new(|| Built {
            list: "list".into(),
            state: "state".into(),
        });
        pushed.subscribe();
        assert_eq!(pushed.next().await, lines(&["list", "state"]));
        pushed.changed();
        assert_eq!(pushed.next().await, lines(&[]));
        pushed.subscribe();
        assert_eq!(pushed.next().await, lines(&["list", "state"]));
    }
}
