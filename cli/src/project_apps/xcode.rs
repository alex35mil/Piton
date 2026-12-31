//! The daemon's side of a run whose app Piton builds and keeps up to date: the reloader (`crate::xcode_app`), a process of
//! the run. The driver asks it and hears from it here.

use std::sync::Arc;

use serde::Serialize;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout},
    sync::mpsc,
};

use super::logs::Logs;
use crate::{
    session::now_ms,
    xcode_app::{Ask, Event, Update},
};

/// The last thing that became of changed code, as the user is shown it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShownUpdate {
    #[serde(flatten)]
    pub update: Update,
    /// Unix ms.
    pub at: u64,
}

impl ShownUpdate {
    pub fn now(update: Update) -> Self {
        Self { update, at: now_ms() }
    }
}

/// A running reloader. Its app ends with it.
pub struct Reloader {
    pub child: Child,
    asks: Option<ChildStdin>,
    events: mpsc::UnboundedReceiver<Event>,
}

/// How its app came to its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Over {
    Quit,
    Failed(String),
}

/// What it says while its app runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    Ready,
    Building,
    Updated { update: Update, asked: bool },
    Over(Over),
}

impl Reloader {
    /// `child` with its output, whose lines that aren't events go to `logs`.
    pub fn new(mut child: Child, output: ChildStdout, logs: Arc<Logs>) -> Self {
        let (heard, events) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut lines = BufReader::new(output).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                match serde_json::from_str(&line) {
                    Ok(event) => {
                        let _ = heard.send(event);
                    }
                    Err(_) => logs.push(format!("{line}\n").as_bytes()),
                }
            }
        });
        Self {
            asks: child.stdin.take(),
            child,
            events,
        }
    }

    pub async fn ask(&mut self, ask: Ask) {
        let Ok(mut line) = serde_json::to_vec(&ask) else { return };
        line.push(b'\n');
        if let Some(asks) = &mut self.asks {
            // One that's gone says so by its output's end.
            let _ = asks.write_all(&line).await;
        }
    }

    pub async fn next(&mut self) -> Said {
        match self.events.recv().await {
            Some(Event::Ready) => Said::Ready,
            Some(Event::Building) => Said::Building,
            Some(Event::Updated { update, asked }) => Said::Updated { update, asked },
            Some(Event::Quit) => Said::Over(Over::Quit),
            Some(Event::Failed { reason }) => Said::Over(Over::Failed(reason)),
            None => Said::Over(Over::Failed("Piton's reloader ended by itself".into())),
        }
    }

    /// Ends it: it quits its app first.
    pub async fn end(mut self) {
        drop(self.asks.take());
        let _ = self.child.wait().await;
    }
}
