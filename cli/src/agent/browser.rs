//! The session's browser for web pages (`browser_open`), which pi's process drives: it's downloaded when it isn't there,
//! started where the session's commands run, and from then on the connection carries DevTools' messages both ways, one a
//! line. The browser lives as long as the connection. The request says nothing but that one is wanted: which program
//! runs, with what, and in which sandbox is the daemon's to decide.

use std::sync::{Arc, Mutex};

use serde::Serialize;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{ChildStderr, ChildStdin, ChildStdout},
    sync::oneshot,
};

use super::{
    run::{Owner, RunPlace, RunSpec, Runtime, Spawn, Started, start_with_input},
    socket::{Lines, Writer, closed, send},
};
use crate::{
    browser::{
        Installed,
        install::Progress,
        process::{self, Folder, Place},
    },
    daemon::{Daemon, Getting},
    session::{SessionCmd, SessionKey, lock},
};

/// How often the download's progress is told.
const TELL_EVERY: std::time::Duration = std::time::Duration::from_millis(200);
/// How much of what the browser said last is kept, for when it ends by itself.
const SAID: usize = 4096;

/// A line before the browser runs, and the one after it. DevTools' own have no `type`.
#[derive(Debug, Serialize)]
#[serde(tag = "type")]
enum BrowserLine {
    #[serde(rename = "browser_looking")]
    Looking,
    #[serde(rename = "browser_downloading")]
    Downloading { received: u64, total: u64 },
    #[serde(rename = "browser_unpacking")]
    Unpacking,
    /// It runs: DevTools' messages follow.
    #[serde(rename = "browser_ready")]
    Ready {
        version: String,
        /// The network gate, for a session whose network is filtered.
        #[serde(skip_serializing_if = "Option::is_none")]
        proxy: Option<Proxy>,
    },
    /// There's no browser, and why.
    #[serde(rename = "browser_failed")]
    Failed { message: String },
    /// It ended by itself, or was stopped, and why.
    #[serde(rename = "browser_ended")]
    Ended { message: String },
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct Proxy {
    server: String,
    username: String,
    password: String,
}

impl Proxy {
    /// The gate a browser that runs in `runtime` goes through.
    fn of(runtime: &Runtime) -> Option<Self> {
        let policy = match runtime {
            Runtime::Session(policy) | Runtime::Widened { policy, .. } => policy,
            Runtime::Host { .. } => return None,
        };
        let (url, _) = policy.network.proxy()?;
        let url = reqwest::Url::parse(&url).ok()?;
        Some(Self {
            server: format!("http://{}:{}", url.host_str()?, url.port()?),
            username: url.username().into(),
            password: url.password()?.into(),
        })
    }
}

/// Serves one `browser_open` to its end.
pub async fn serve(daemon: &Arc<Daemon>, session: SessionKey, write: &mut Writer, lines: &mut Lines) {
    let installed = tokio::select! {
        installed = get(daemon, write) => installed,
        () = closed(lines) => return,
    };
    let Some(installed) = installed else { return };
    match open(daemon, session, &installed).await {
        Ok(open) => {
            let ready = BrowserLine::Ready {
                version: installed.version.to_string(),
                proxy: Proxy::of(&open.place.runtime),
            };
            let ended = match send(write, &ready).await {
                true => relay(open.started, write, lines).await,
                false => None,
            };
            if let Some(handle) = daemon.session(session) {
                let _ = handle.tx.send(SessionCmd::BrowserEnded { tag: open.place.tag });
            }
            // Its processes are gone by now.
            drop(open.folder);
            if let Some(message) = ended {
                crate::log!("session {session}: the browser ended: {message}");
                send(write, &BrowserLine::Ended { message }).await;
            }
        }
        Err(message) => {
            crate::log!("session {session}: the browser can't start: {message}");
            send(write, &BrowserLine::Failed { message }).await;
        }
    }
}

/// The browser, telling its download's progress; none when there is none, which was told too.
async fn get(daemon: &Daemon, write: &mut Writer) -> Option<Installed> {
    let mut getting = daemon.browser().get();
    loop {
        let now = getting.borrow_and_update().clone();
        let line = match now {
            Getting::Ready(installed) => return Some(installed),
            Getting::Looking => BrowserLine::Looking,
            Getting::Under(Progress::Downloading { received, total }) => BrowserLine::Downloading { received, total },
            Getting::Under(Progress::Unpacking) => BrowserLine::Unpacking,
            Getting::Failed(message) => {
                send(write, &BrowserLine::Failed { message }).await;
                return None;
            }
        };
        if !send(write, &line).await {
            return None;
        }
        tokio::time::sleep(TELL_EVERY).await;
        if getting.changed().await.is_err() && !matches!(*getting.borrow(), Getting::Ready(_) | Getting::Failed(_)) {
            let message = "the download stopped".into();
            send(write, &BrowserLine::Failed { message }).await;
            return None;
        }
    }
}

struct Open {
    started: Started,
    place: Place,
    folder: Folder,
}

/// Starts the browser where the session says.
async fn open(daemon: &Arc<Daemon>, session: SessionKey, installed: &Installed) -> Result<Open, String> {
    let ended = || "the session ended".to_string();
    let folder = daemon.browser().versions.run_folder().map_err(|e| e.to_string())?;
    let handle = daemon.session(session).ok_or_else(ended)?;
    let (reply, place) = oneshot::channel();
    let asked = SessionCmd::BrowserPlace {
        browser: installed.clone(),
        folder: folder.path().to_path_buf(),
        reply,
    };
    handle.tx.send(asked).map_err(|_| ended())?;
    let place = place.await.map_err(|_| ended())?;
    let helper = crate::launch::helper().map_err(|e| e.to_string())?;
    let spawn = Spawn::Exec {
        argv: process::command(installed, folder.path(), &place.runtime)
            .try_into()
            .map_err(str::to_string)?,
    };
    let started = start_with_input(&RunSpec {
        helper: &helper,
        runtime: &place.runtime,
        spawn: &spawn,
        cwd: folder.path(),
        place: RunPlace::Own,
        env: &process::environment(daemon.browser_env(), folder.path()),
        timeout: None,
        call: None,
        owner: Owner {
            processes: daemon.processes(),
            session,
            command: "the browser for web pages",
        },
    })?;
    Ok(Open { started, place, folder })
}

/// Passes messages until either side ends, and stops the browser. Why it ended, unless pi's process closed the connection.
async fn relay(started: Started, write: &mut Writer, lines: &mut Lines) -> Option<String> {
    let Started {
        mut child,
        mut running,
        mut stdout,
        stderr,
    } = started;
    let mut stdin = child.stdin.take()?;
    let said = Arc::new(Mutex::new(Vec::new()));
    let listening = tokio::spawn(listen(stderr, said.clone()));
    let ended = tokio::select! {
        () = to_browser(lines, &mut stdin) => None,
        reached = from_browser(&mut stdout, write) => match reached {
            true => Some(None),
            false => None,
        },
        over = running.over() => Some(Some(format!("Piton stopped it: {over}"))),
    };
    running.stop().await;
    let _ = child.wait().await;
    let ended = ended?;
    let _ = listening.await;
    let said = String::from_utf8_lossy(&lock(&said)).into_owned();
    let last = said.lines().map(str::trim).rfind(|line| !line.is_empty());
    Some(ended.unwrap_or_else(|| last.unwrap_or("it said nothing").to_string()))
}

/// Until pi's process closes the connection, or the browser reads no more, which its output then says.
async fn to_browser(lines: &mut Lines, stdin: &mut ChildStdin) {
    while let Ok(Some(line)) = lines.next_line().await {
        let mut message = line.into_bytes();
        message.push(0);
        if stdin.write_all(&message).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Until the browser's output ends (true), or pi's process stops reading (false). DevTools ends a message with a zero
/// byte and has no line break in one.
async fn from_browser(stdout: &mut ChildStdout, write: &mut Writer) -> bool {
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = match stdout.read(&mut buffer).await {
            Ok(0) | Err(_) => return true,
            Ok(read) => read,
        };
        for byte in &mut buffer[..read] {
            if *byte == 0 {
                *byte = b'\n';
            }
        }
        if write.write_all(&buffer[..read]).await.is_err() {
            return false;
        }
    }
}

/// Keeps the last of what the browser says.
async fn listen(mut stderr: ChildStderr, said: Arc<Mutex<Vec<u8>>>) {
    let mut buffer = [0; 1024];
    while let Ok(read @ 1..) = stderr.read(&mut buffer).await {
        let mut said = lock(&said);
        said.extend_from_slice(&buffer[..read]);
        let over = said.len().saturating_sub(SAID);
        said.drain(..over);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_lines_the_pi_package_reads() {
        let line = |line: BrowserLine| serde_json::to_value(line).unwrap();
        assert_eq!(
            line(BrowserLine::Downloading { received: 1, total: 2 }),
            json!({"type": "browser_downloading", "received": 1, "total": 2})
        );
        let version = "159.0.0.1".to_string();
        assert_eq!(
            line(BrowserLine::Ready { version, proxy: None }),
            json!({"type": "browser_ready", "version": "159.0.0.1"})
        );
    }

    /// Runs a script in the browser's place on the host, and hands both ends of its connection to `with`.
    async fn relayed(script: &str) -> (tokio::net::UnixStream, tokio::task::JoinHandle<Option<String>>) {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
        let spawn = Spawn::Exec {
            argv: ["/bin/sh", "-c", script]
                .map(str::to_string)
                .to_vec()
                .try_into()
                .unwrap(),
        };
        let runtime = Runtime::Host {
            by: super::super::Why::Session,
        };
        let started = start_with_input(&RunSpec {
            helper: std::path::Path::new("/nowhere"),
            runtime: &runtime,
            spawn: &spawn,
            cwd: std::path::Path::new("/"),
            place: RunPlace::Own,
            env: &[("PATH".to_string(), "/usr/bin:/bin".to_string())].into(),
            timeout: None,
            call: None,
            owner: Owner {
                processes: &Arc::default(),
                session: 1,
                command: "test",
            },
        })
        .unwrap();
        let relaying = tokio::spawn(async move {
            let (read, mut write) = theirs.into_split();
            let mut lines = BufReader::new(read).lines();
            relay(started, &mut write, &mut lines).await
        });
        (ours, relaying)
    }

    #[tokio::test]
    async fn messages_pass_both_ways_until_the_connection_closes() {
        use tokio::io::{AsyncBufReadExt, BufReader};
        // Answers each message with itself: `cat` keeps the zero bytes that end them.
        let (mut ours, relaying) = relayed("exec cat").await;
        ours.write_all(b"{\"id\":1}\n{\"id\":2}\n").await.unwrap();
        let (read, write) = ours.into_split();
        let mut lines = BufReader::new(read).lines();
        assert_eq!(lines.next_line().await.unwrap().unwrap(), "{\"id\":1}");
        assert_eq!(lines.next_line().await.unwrap().unwrap(), "{\"id\":2}");
        drop((write, lines));
        assert_eq!(relaying.await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_browser_that_ends_says_why() {
        let (_ours, relaying) = relayed("echo 'FATAL: Permission denied' >&2; exit 1").await;
        assert_eq!(relaying.await.unwrap().unwrap(), "FATAL: Permission denied");
    }
}
