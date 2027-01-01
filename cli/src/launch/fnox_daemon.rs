//! Reading secrets through fnox's daemon, which can get stuck, or around it.
//!
//! fnox's daemon resolves one request at a time, holding one lock while the secret store's program runs (`op`, for
//! 1Password), and neither it nor `fnox proxy run` limits how long that takes (fnox 1.52 to 1.58): one read that hangs
//! holds up every launch. So whatever Piton starts that makes fnox read secrets waits for it with a limit
//! ([`FnoxDaemon::read`]). Past it, the start is stopped and made once more with `--no-daemon`, where fnox reads the
//! secrets itself, outside the daemon's queue. Meanwhile the daemon counts as stuck, and what starts next goes around it
//! at once, until it answers again.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use super::fnox::{FnoxError, Runner};
use crate::session::lock;

/// How long a read through fnox's daemon may take. A long queue that moves can take longer too; its last ones then read
/// directly, which is no loss.
const DAEMON_WAIT: Duration = Duration::from_secs(20);
/// How long a direct read may take.
const DIRECT_WAIT: Duration = Duration::from_secs(25);
/// How long stopping a start that waits for fnox takes at most: SIGTERM, SIGKILL, and what's left of its processes.
const STOP_WAIT: Duration = Duration::from_secs(5);
/// The longest a start waits for fnox: through its daemon, then directly, each stopped. For the time limits around it.
pub const LONGEST_WAIT: Duration =
    Duration::from_secs(DAEMON_WAIT.as_secs() + DIRECT_WAIT.as_secs() + 2 * STOP_WAIT.as_secs());

/// The way fnox reads secrets for one start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// As the user's fnox configuration says: through fnox's daemon when it's on.
    AsConfigured,
    /// By the fnox started here, never through the daemon.
    Direct,
}

impl Reading {
    /// The arguments that make fnox read so, before its command.
    pub fn args(self) -> &'static [&'static str] {
        match self {
            Reading::AsConfigured => &[],
            Reading::Direct => &["--no-daemon"],
        }
    }

    /// How long fnox may take to read so.
    pub fn wait(self) -> Duration {
        match self {
            Reading::AsConfigured => DAEMON_WAIT,
            Reading::Direct => DIRECT_WAIT,
        }
    }
}

/// Whether a read may take what fnox's daemon kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cache {
    Use,
    /// What it has was refused: the secret store is asked.
    Skip,
}

/// How one try to start something behind fnox went.
pub enum Attempt<T> {
    Done(T),
    /// fnox didn't read the secrets in [`Reading::wait`], and what was started is stopped.
    Stalled(Stall),
}

/// A read that took too long: whose fnox, and which secrets.
pub struct Stall {
    pub runner: Runner,
    pub secrets: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum State {
    #[default]
    Answers,
    Stuck,
}

/// Whether fnox's daemon answers, as the last reads through it went. One for the whole daemon, whose launches all run the
/// same fnox with the same environment; clones share it.
#[derive(Debug, Clone, Default)]
pub struct FnoxDaemon(Arc<Mutex<State>>);

impl PartialEq for FnoxDaemon {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for FnoxDaemon {}

impl FnoxDaemon {
    /// How a start that begins now reads its secrets.
    fn reading(&self) -> Reading {
        match *lock(&self.0) {
            State::Answers => Reading::AsConfigured,
            State::Stuck => Reading::Direct,
        }
    }

    /// Runs `attempt`, which starts something behind fnox and waits at most [`Reading::wait`] for its secrets; when that
    /// stalls through fnox's daemon, once more directly. A direct read that stalls too is an error.
    pub async fn read<T, E, F>(&self, attempt: impl FnMut(Reading) -> F) -> Result<T, E>
    where
        E: From<FnoxError>,
        F: Future<Output = Result<Attempt<T>, E>>,
    {
        self.read_past(Cache::Use, attempt).await
    }

    /// [`FnoxDaemon::read`], directly from the start when what the daemon kept isn't wanted.
    pub async fn read_past<T, E, F>(&self, cache: Cache, mut attempt: impl FnMut(Reading) -> F) -> Result<T, E>
    where
        E: From<FnoxError>,
        F: Future<Output = Result<Attempt<T>, E>>,
    {
        let mut reading = match cache {
            Cache::Use => self.reading(),
            Cache::Skip => Reading::Direct,
        };
        loop {
            let stall = match attempt(reading).await? {
                Attempt::Done(done) => return Ok(done),
                Attempt::Stalled(stall) => stall,
            };
            match reading {
                Reading::AsConfigured => {
                    crate::log!(
                        "fnox: no secrets within {}s; reading them without its daemon",
                        reading.wait().as_secs()
                    );
                    self.stalled(stall.runner);
                    reading = Reading::Direct;
                }
                Reading::Direct => {
                    crate::log!(
                        "fnox: no secrets within {}s without its daemon either",
                        reading.wait().as_secs()
                    );
                    return Err(FnoxError::Stalled { secrets: stall.secrets }.into());
                }
            }
        }
    }

    /// A read through the daemon stalled: it's stuck until it answers `runner`'s question, asked once.
    fn stalled(&self, runner: Runner) {
        match std::mem::replace(&mut *lock(&self.0), State::Stuck) {
            State::Stuck => return,
            State::Answers => {}
        }
        let daemon = self.clone();
        tokio::spawn(async move {
            runner.wait_for_daemon().await;
            crate::log!("fnox: its daemon answers again, or isn't running; reading secrets through it");
            *lock(&daemon.0) = State::Answers;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{integrations::Program, launch::Env};

    /// A fnox whose every command is `script`.
    fn runner(script: &str) -> Runner {
        Runner {
            program: Program {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), script.into()],
            },
            env: Env::new(),
        }
    }

    fn stall(script: &str) -> Stall {
        Stall {
            runner: runner(script),
            secrets: vec!["TOKEN".into()],
        }
    }

    /// The ways `attempt`'s stalls were tried, and how the read ended.
    async fn tried(daemon: &FnoxDaemon, stalls: usize, script: &str) -> (Vec<Reading>, Result<(), FnoxError>) {
        let mut tried = Vec::new();
        let ended = daemon
            .read(|reading| {
                tried.push(reading);
                std::future::ready(Ok(match tried.len() > stalls {
                    true => Attempt::Done(()),
                    false => Attempt::Stalled(stall(script)),
                }))
            })
            .await;
        (tried, ended)
    }

    #[tokio::test]
    async fn a_stalled_read_goes_direct_and_so_do_the_next_ones() {
        let daemon = FnoxDaemon::default();
        let hangs = "sleep 30";
        let (ways, ended) = tried(&daemon, 0, hangs).await;
        assert!(ended.is_ok());
        assert_eq!(ways, [Reading::AsConfigured]);
        let (ways, ended) = tried(&daemon, 1, hangs).await;
        assert!(ended.is_ok());
        assert_eq!(ways, [Reading::AsConfigured, Reading::Direct]);
        let (ways, _) = tried(&daemon.clone(), 0, hangs).await;
        assert_eq!(ways, [Reading::Direct], "still stuck");
    }

    #[tokio::test]
    async fn a_direct_read_that_stalls_fails_with_its_secrets() {
        let (ways, ended) = tried(&FnoxDaemon::default(), 2, "sleep 30").await;
        assert_eq!(ways, [Reading::AsConfigured, Reading::Direct]);
        assert!(matches!(ended, Err(FnoxError::Stalled { secrets }) if secrets == ["TOKEN"]));
    }

    /// Once the daemon answers, reads go through it again.
    #[tokio::test]
    async fn the_daemon_is_used_again_once_it_answers() {
        let daemon = FnoxDaemon::default();
        let _ = tried(&daemon, 1, "exit 0").await;
        for _ in 0..250 {
            if daemon.reading() == Reading::AsConfigured {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("still stuck");
    }
}
