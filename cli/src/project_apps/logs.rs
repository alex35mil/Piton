//! What a run's commands printed: the newest part, in memory only. Another session's sandbox can read the daemon's log
//! folder, so an app's output never goes there; only the session that owns the run gets it.

use std::{collections::VecDeque, sync::Mutex};

use tokio::sync::Notify;

use crate::session::lock;

/// How much is kept, in bytes.
const KEPT: usize = 256 * 1024;

#[derive(Default)]
pub struct Logs {
    buffer: Mutex<Buffer>,
    printed: Notify,
}

#[derive(Default)]
struct Buffer {
    bytes: VecDeque<u8>,
    /// How many bytes were ever printed: a place in the output that stays the same as old ones go.
    total: u64,
}

/// A place in the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark(u64);

impl Logs {
    pub fn push(&self, bytes: &[u8]) {
        {
            let mut buffer = lock(&self.buffer);
            buffer.total += bytes.len() as u64;
            buffer.bytes.extend(bytes);
            let over = buffer.bytes.len().saturating_sub(KEPT);
            buffer.bytes.drain(..over);
        }
        self.printed.notify_waiters();
    }

    /// A line of Piton's own, such as the command that starts.
    pub fn note(&self, line: &str) {
        self.push(format!("[piton] {line}\n").as_bytes());
    }

    /// Where the output is now.
    pub fn mark(&self) -> Mark {
        Mark(lock(&self.buffer).total)
    }

    /// Whether `text` was printed since `mark`.
    pub fn has(&self, mark: Mark, text: &str) -> bool {
        let mut buffer = lock(&self.buffer);
        let start = buffer.total - buffer.bytes.len() as u64;
        let skipped = mark.0.saturating_sub(start) as usize;
        let bytes = buffer.bytes.make_contiguous();
        String::from_utf8_lossy(bytes.get(skipped..).unwrap_or_default()).contains(text)
    }

    /// Resolves once `text` was printed since `mark`.
    pub async fn until(&self, mark: Mark, text: &str) {
        loop {
            // Listening before looking: what's printed in between isn't missed.
            let printed = self.printed.notified();
            tokio::pin!(printed);
            printed.as_mut().enable();
            if self.has(mark, text) {
                return;
            }
            printed.await;
        }
    }

    /// The last `lines` lines, without the terminal's color codes.
    pub fn tail(&self, lines: usize) -> String {
        let text = {
            let mut buffer = lock(&self.buffer);
            String::from_utf8_lossy(buffer.bytes.make_contiguous()).into_owned()
        };
        let text = plain(&text);
        let all: Vec<&str> = text.lines().collect();
        all[all.len().saturating_sub(lines)..].join("\n")
    }
}

/// `text` without ANSI control sequences (`ESC [ … letter`), and with only what a carriage return left on each line.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' if chars.peek() == Some(&'[') => {
                chars.next();
                for c in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        break;
                    }
                }
            }
            '\r' if chars.peek() != Some(&'\n') => {
                let line = out.rfind('\n').map_or(0, |at| at + 1);
                out.truncate(line);
            }
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_output_is_kept() {
        let logs = Logs::default();
        logs.push(b"first\n");
        let mark = logs.mark();
        logs.push(&vec![b'x'; KEPT]);
        logs.push(b"\nlast\n");
        assert!(!logs.tail(usize::MAX).contains("first"));
        assert_eq!(logs.tail(1), "last");
        assert!(logs.has(mark, "last"), "a mark older than what's kept");
    }

    #[tokio::test]
    async fn waits_for_text_printed_after_a_mark() {
        let logs = std::sync::Arc::new(Logs::default());
        logs.push(b"Listening\n");
        let mark = logs.mark();
        assert!(!logs.has(mark, "Listening"), "an earlier start's");
        let waiting = tokio::spawn({
            let logs = logs.clone();
            async move { logs.until(mark, "Listening on").await }
        });
        logs.push(b"Liste");
        tokio::task::yield_now().await;
        logs.push(b"ning on 3000");
        waiting.await.unwrap();
    }

    #[test]
    fn the_tail_is_plain_text() {
        let logs = Logs::default();
        logs.push(b"\x1b[32mok\x1b[0m\r\n10%\r100%\n");
        assert_eq!(logs.tail(5), "ok\n100%");
    }
}
