//! Reading a checkout's remote: which commit a branch is at, and that commit fetched. The connection can stall or drop,
//! so a Git command that goes silent is ended, and a read that failed because of the connection is tried again
//! ([`branch_tip`]). Nothing else is: a missing branch, a refused login, or anything Git says that isn't about the
//! connection would only fail the same way.
//!
//! Silence is a stall only when Git prints while it receives. It does with `--progress` once the pack goes through
//! `index-pack` (`fetch.unpackLimit=1`): a small pack otherwise goes through `unpack-objects`, silent until it's done.

use std::{path::Path, time::Duration};

use serde::{Deserialize, Serialize};

use super::{
    depot::{Bringing, Depot, Failed, is_partial},
    git,
    update::{GitRunner, Sha, UpdateError},
};

/// How often a read is tried in all.
pub(super) const ATTEMPTS: u32 = 3;
/// How long to wait before trying again.
#[cfg(not(test))]
pub(super) const PAUSE: Duration = Duration::from_secs(2);
#[cfg(test)]
pub(super) const PAUSE: Duration = Duration::ZERO;
/// How long Git may print nothing before its connection counts as stalled. Received data shows in blocks of about 64 KB,
/// so this also is the slowest connection that works: about 2 KB/s.
pub(super) const SILENCE: Duration = Duration::from_secs(30);

/// A read being tried again after the connection failed, as the apps show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteRetry {
    /// The remote's host, or `the remote` when its URL names none.
    pub host: String,
    /// The attempt that runs or is about to, from 2.
    pub attempt: u32,
    pub attempts: u32,
}

/// Why a Git command that talks to the remote failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandFailure {
    /// It printed nothing for `after`, and was ended.
    Silent { after: Duration },
    /// It couldn't run, or exited with an error.
    Failed { stderr: String },
}

/// What a failed command says about trying again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Failure {
    /// The connection couldn't be made, dropped, or stalled: worth trying again.
    Connection {
        /// The server it was with, for the user: a submodule, large files, and a push may each have another one.
        host: String,
        reason: String,
    },
    /// The remote refused the login, or isn't the host the user knows.
    Authentication {
        host: String,
        stderr: String,
    },
    Other {
        stderr: String,
    },
}

/// What says that Piton's network gate refused the host. ssh then also says its connection closed.
const REFUSED_BY_GATE: &str = "piton's sandbox refused";

const AUTHENTICATION: [&str; 8] = [
    "permission denied (",
    "host key verification failed",
    "too many authentication failures",
    "authentication failed",
    "could not read username",
    "could not read password",
    "returned error: 401",
    "returned error: 403",
];

/// What ssh, curl, and Git say when a connection fails, in lowercase.
const CONNECTION: [&str; 25] = [
    "connection closed",
    "closed by remote host",
    "connection reset",
    "connection refused",
    "connection timed out",
    "connection timeout",
    "connection was aborted",
    "operation timed out",
    "not responding",
    "broken pipe",
    "network is unreachable",
    "network is down",
    "no route to host",
    "could not resolve host",
    "could not resolve proxy",
    "failed to connect to",
    "couldn't connect to",
    "recv failure",
    "send failure",
    "empty reply from server",
    "ssl_error_syscall",
    "the remote end hung up unexpectedly",
    "unexpected disconnect",
    "early eof",
    "connect tunnel failed, response 502",
];

impl From<Failed> for Failure {
    fn from(failed: Failed) -> Self {
        match failed {
            Failed::Remote { host, failure } => Failure::of(failure, host),
            Failed::Other(stderr) => Failure::Other { stderr },
        }
    }
}

impl Failure {
    /// What `failure` of a command that talked to `host` says.
    pub(super) fn of(failure: CommandFailure, host: String) -> Self {
        let stderr = match failure {
            CommandFailure::Silent { after } => {
                return Failure::Connection {
                    host,
                    reason: format!("no data for {}s", after.as_secs()),
                };
            }
            CommandFailure::Failed { stderr } => without_progress(&stderr),
        };
        let said = stderr.to_lowercase();
        let says = |any: &[&str]| any.iter().any(|text| said.contains(text));
        if says(&[REFUSED_BY_GATE]) {
            Failure::Other { stderr }
        } else if says(&AUTHENTICATION) {
            Failure::Authentication { host, stderr }
        } else if says(&CONNECTION) {
            Failure::Connection { host, reason: stderr }
        } else {
            Failure::Other { stderr }
        }
    }
}

/// What Git said without its progress: each line as a terminal would end up showing it, and no progress line.
fn without_progress(stderr: &str) -> String {
    const PROGRESS: [&str; 6] = [
        "Enumerating objects:",
        "Counting objects:",
        "Compressing objects:",
        "Receiving objects:",
        "Resolving deltas:",
        "Total ",
    ];
    stderr
        .lines()
        .filter_map(|line| line.split('\r').map(str::trim_end).rfind(|part| !part.is_empty()))
        .filter(|line| {
            let line = line.strip_prefix("remote: ").unwrap_or(line);
            !PROGRESS.iter().any(|progress| line.starts_with(progress))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Brings the remote's `branch` into `checkout` through the project's `depot`, and returns the commit the remote has for it,
/// never what an agent may have written in `refs/remotes/`. `retrying` is told before each further attempt.
pub fn branch_tip(
    runner: &dyn GitRunner,
    depot: &Depot,
    checkout: &Path,
    branch: &str,
    retrying: &dyn Fn(RemoteRetry),
) -> Result<Sha, UpdateError> {
    let mut repaired = false;
    let read = || match read_branch(runner, depot, checkout, branch) {
        Err(Failure::Other { .. }) if !repaired && depot.repaired() => {
            repaired = true;
            read_branch(runner, depot, checkout, branch)
        }
        read => read,
    };
    attempts(depot, checkout, retrying, read)?.ok_or_else(|| UpdateError::NoBranch {
        checkout: checkout.to_path_buf(),
        branch: branch.to_string(),
    })
}

/// Gives `checkout` what checking out `target` needs besides the commits, which [`branch_tip`] brought: submodule commits, a
/// partial clone's content, and large files. Not for a branch that only moves.
pub fn prepare_checkout(
    runner: &dyn GitRunner,
    depot: &Depot,
    checkout: &Path,
    target: &Sha,
    retrying: &dyn Fn(RemoteRetry),
) -> Result<(), UpdateError> {
    let with = Bringing {
        runner,
        checkout,
        silence: SILENCE,
    };
    attempts(depot, checkout, retrying, || {
        depot.check_submodules(&with, target.as_str())?;
        depot
            .complete(&with, target.as_str())
            .map_err(|stderr| Failure::Other { stderr })?;
        // Last: the clone's Git LFS reads their attributes.
        Ok(depot.bring_large_files(&with, target.as_str())?)
    })
}

/// Runs `once` again while the connection is what failed.
fn attempts<T>(
    depot: &Depot,
    checkout: &Path,
    retrying: &dyn Fn(RemoteRetry),
    mut once: impl FnMut() -> Result<T, Failure>,
) -> Result<T, UpdateError> {
    let mut attempt = 1;
    loop {
        let failure = match once() {
            Ok(done) => return Ok(done),
            Err(failure) => failure,
        };
        match failure {
            Failure::Connection { host, reason } if attempt < ATTEMPTS => {
                attempt += 1;
                let retry = RemoteRetry {
                    host,
                    attempt,
                    attempts: ATTEMPTS,
                };
                crate::log!(
                    "fetching {} from {}: the connection failed ({}); trying again ({attempt} of {ATTEMPTS})",
                    checkout.display(),
                    retry.host,
                    reason.replace('\n', " ")
                );
                retrying(retry);
                std::thread::sleep(PAUSE);
            }
            Failure::Connection { host, reason } => {
                return Err(UpdateError::Connection {
                    checkout: checkout.to_path_buf(),
                    host,
                    attempts: attempt,
                    reason,
                });
            }
            Failure::Authentication { host, stderr } => {
                return Err(UpdateError::Authentication {
                    checkout: checkout.to_path_buf(),
                    advice: depot.advice(&host, &stderr),
                    stderr,
                });
            }
            Failure::Other { stderr } => {
                return Err(UpdateError::Fetch {
                    checkout: checkout.to_path_buf(),
                    stderr,
                });
            }
        }
    }
}

/// One attempt: the remote's commit for `branch`, brought into `checkout`; `None` when it has no such branch.
fn read_branch(runner: &dyn GitRunner, depot: &Depot, checkout: &Path, branch: &str) -> Result<Option<Sha>, Failure> {
    let other = |stderr: String| Failure::Other { stderr };
    let remote = |command| {
        let done = runner.remote(command, SILENCE);
        done.map_err(|failure| Failure::of(failure, depot.server()))
    };
    let sends = runner.clone_end("upload-pack").map_err(other)?;
    let remote_ref = format!("refs/heads/{branch}");
    // The remote's commit first: a branch it doesn't have isn't a failed fetch.
    let listed = remote(depot.list(&sends, branch))?;
    let Some((target, _)) = listed
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .find(|(_, name)| *name == remote_ref)
    else {
        return Ok(None);
    };
    let target = Sha::try_from(target.to_string()).map_err(other)?;
    if let Err(reason) = depot.seed(runner, checkout, &sends) {
        crate::log!(
            "{}: its history can't be reused, so all of it is fetched: {reason}",
            checkout.display()
        );
    }
    depot.forget_tags().map_err(other)?;
    remote(depot.fetch(&sends, branch))?;
    if !depot.has_commit(target.as_str()) {
        // The remote moved between the fetch and the read: fetch once more.
        remote(depot.fetch(&sends, branch))?;
        if !depot.has_commit(target.as_str()) {
            return Err(other(format!("the fetch didn't bring {target}")));
        }
    }
    // Before the clone's record of the branch moves, so another attempt still sees which submodules changed.
    let known = git::read(
        checkout,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/remotes/origin/{branch}"),
        ],
    )
    .ok();
    let with = Bringing {
        runner,
        checkout,
        silence: SILENCE,
    };
    depot.bring_submodules(&with, known.as_deref(), target.as_str())?;
    let give = || depot.give(runner, checkout, branch, target.as_str());
    match give() {
        // What the clone's Git says before any hook runs there.
        Err(said) if said.contains("missing necessary objects") && is_partial(checkout) => {
            depot.complete_new_commits(&with, target.as_str()).map_err(other)?;
            give()
        }
        given => given,
    }
    .map_err(other)?;
    match has_commit(checkout, &target) {
        true => Ok(Some(target)),
        false => Err(other(format!("{target} didn't reach {}", checkout.display()))),
    }
}

fn has_commit(checkout: &Path, sha: &Sha) -> bool {
    git::read(checkout, &["cat-file", "-e", &format!("{sha}^{{commit}}")]).is_ok()
}

/// The parts of the short SSH form, `user@host` and the path, split as Git does: an IPv6 address in brackets has colons of
/// its own, and brackets in a path mean nothing.
pub(super) fn short_ssh(url: &str) -> Option<(&str, &str)> {
    let host = url.find("@[").map_or(0, |at| at + 1);
    let from = match url[host..].starts_with('[') {
        true => host + url[host..].find(']')?,
        false => 0,
    };
    let colon = from + url[from..].find(':')?;
    Some((&url[..colon], &url[colon + 1..]))
}

/// The host in a remote's URL (`https://host/…`, `ssh://user@host:22/…`) or its short SSH form (`user@host:path`).
pub(super) fn host_of(url: &str) -> Option<String> {
    let authority = match url.split_once("://") {
        Some(("file", _)) => return None,
        Some((_, rest)) => rest.split('/').next()?,
        // Git takes a colon before any slash for the short form.
        None => short_ssh(url)
            .map(|(host, _)| host)
            .filter(|host| !host.contains('/'))?,
    };
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let host = match host.strip_prefix('[') {
        Some(ipv6) => ipv6.split(']').next()?,
        None => host.split(':').next()?,
    };
    Some(host.to_string()).filter(|host| !host.is_empty())
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, path::PathBuf, process::Command, sync::Mutex};

    use super::*;
    use crate::project::{
        depot::{CloneEnd, tests::of as depot_of},
        update::Fed,
    };

    const TIP: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(["-c", "protocol.file.allow=always"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn failed(stderr: &str) -> CommandFailure {
        CommandFailure::Failed { stderr: stderr.into() }
    }

    /// The checkout's end, with nothing around it.
    fn end(service: &str) -> CloneEnd {
        CloneEnd {
            command: format!("git {service}"),
            env: std::env::vars().collect(),
        }
    }

    /// Answers each remote command with the next of `answers`.
    struct Scripted(Mutex<Vec<Result<String, CommandFailure>>>);

    impl GitRunner for Scripted {
        fn sandboxed(&self, _: &Path, args: &[&str]) -> Result<String, String> {
            panic!("{args:?} doesn't talk to the remote");
        }

        fn fed(&self, _: &Path, args: &[&str], _: Fed) -> Result<String, String> {
            panic!("{args:?} doesn't talk to the remote");
        }

        fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
            Ok(end(service))
        }

        fn remote(&self, _: Command, _: Duration) -> Result<String, CommandFailure> {
            self.0.lock().unwrap().remove(0)
        }

        fn stands(&self) -> Result<(), String> {
            Ok(())
        }
    }

    /// Reads `main` of a GitHub checkout with `answers`: the result, the retries told, and the answers left.
    fn read(answers: Vec<Result<String, CommandFailure>>) -> (Result<Sha, UpdateError>, Vec<RemoteRetry>, usize) {
        let dir = tempfile::tempdir().unwrap();
        let checkout = std::fs::canonicalize(dir.path()).unwrap().join("app");
        std::fs::create_dir(&checkout).unwrap();
        git(&checkout, &["init", "-q"]);
        git(&checkout, &["remote", "add", "origin", "git@github.com:me/app.git"]);
        let depot = depot_of(&checkout);
        let runner = Scripted(Mutex::new(answers));
        let told = RefCell::new(Vec::new());
        let tip = branch_tip(&runner, &depot, &checkout, "main", &|retry| {
            told.borrow_mut().push(retry)
        });
        let left = runner.0.lock().unwrap().len();
        (tip, told.into_inner(), left)
    }

    fn retry(attempt: u32) -> RemoteRetry {
        RemoteRetry {
            host: "github.com".into(),
            attempt,
            attempts: 3,
        }
    }

    /// Every attempt fails: the error counts them, names the host, and gives no setup advice.
    #[test]
    fn a_connection_that_keeps_failing_is_tried_three_times() {
        let closed = "Connection closed by 140.82.121.4 port 22\nfatal: Could not read from remote repository.";
        let (tip, told, left) = read(vec![
            Err(CommandFailure::Silent { after: SILENCE }),
            // The fetch counts as the same attempt as the listing before it.
            Ok(format!("{TIP}\trefs/heads/main")),
            Err(failed(closed)),
            Err(failed(closed)),
            Ok("never asked".into()),
        ]);
        assert_eq!((told, left), (vec![retry(2), retry(3)], 1));
        let error = tip.unwrap_err();
        assert!(
            matches!(&error, UpdateError::Connection { host, attempts: 3, .. } if host == "github.com"),
            "{error:?}"
        );
        let said = error.to_string();
        assert!(said.contains("github.com") && said.contains("3 times"), "{said}");
        assert!(!said.contains("known_hosts"), "{said}");
    }

    /// What another attempt can't change isn't tried again.
    #[test]
    fn only_the_connection_is_tried_again() {
        let once = |answer| {
            let (tip, told, left) = read(vec![answer, Ok(String::new())]);
            assert_eq!((told, left), (vec![], 1));
            tip.unwrap_err()
        };
        assert!(matches!(once(Ok(String::new())), UpdateError::NoBranch { .. }));
        let refused = once(Err(failed("git@github.com: Permission denied (publickey).")));
        assert!(
            matches!(refused, UpdateError::Authentication { .. }) && refused.to_string().contains("known_hosts"),
            "{refused}"
        );
        let gate = "Forbidden: Piton's sandbox refused github.com:22: no entry in [sandbox.network.connections] \
                    allows it\nConnection closed by UNKNOWN port 65535";
        for other in [gate, "ERROR: Repository not found.", "fatal: bad object"] {
            let error = once(Err(failed(other)));
            assert!(matches!(error, UpdateError::Fetch { .. }), "{error:?}");
            assert!(!error.to_string().contains("known_hosts"), "{error}");
        }
    }

    #[test]
    fn messages_are_told_apart() {
        for connection in [
            // The first two are from the daemon's logs.
            "Connection closed by 140.82.121.4 port 22",
            "Timeout, server github.com not responding.",
            "ssh: connect to host github.com port 22: Operation timed out",
            "ssh: Could not resolve hostname github.com: nodename nor servname provided, or not known",
            "kex_exchange_identification: read: Connection reset by peer",
            "client_loop: send disconnect: Broken pipe",
            "fatal: unable to access 'https://github.com/a/b/': Could not resolve host: github.com",
            "fatal: unable to access 'https://github.com/a/b/': Failed to connect to github.com port 443 after 75003 ms: \
             Couldn't connect to server",
            "fatal: unable to access 'https://github.com/a/b/': CONNECT tunnel failed, response 502",
            "error: RPC failed; curl 56 Recv failure: Operation timed out\nfatal: early EOF",
        ] {
            assert!(
                matches!(Failure::of(failed(connection), "a".into()), Failure::Connection { .. }),
                "{connection}"
            );
        }
        for authentication in [
            "Host key verification failed.\nfatal: Could not read from remote repository.",
            "Received disconnect from 140.82.121.4 port 22:2: Too many authentication failures",
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled",
            "fatal: Authentication failed for 'https://github.com/a/b/'",
            "fatal: unable to access 'https://github.com/a/b/': The requested URL returned error: 403",
        ] {
            assert!(
                matches!(
                    Failure::of(failed(authentication), "a".into()),
                    Failure::Authentication { .. }
                ),
                "{authentication}"
            );
        }
        for other in [
            "fatal: unable to access 'https://github.com/a/b/': CONNECT tunnel failed, response 403",
            "fatal: unable to access 'https://github.com/a/b/': The requested URL returned error: 500",
        ] {
            assert!(
                matches!(Failure::of(failed(other), "a".into()), Failure::Other { .. }),
                "{other}"
            );
        }
    }

    #[test]
    fn progress_stays_out_of_the_error() {
        let said = "remote: Enumerating objects: 3, done.        \nremote: Total 3 (delta 0)\nReceiving objects:  33% \
                    (1/3)\rReceiving objects:  66% (2/3)\rfatal: early EOF\nremote: a note\nfatal: gone";
        assert_eq!(without_progress(said), "fatal: early EOF\nremote: a note\nfatal: gone");
    }

    #[test]
    fn a_remotes_host() {
        for (url, host) in [
            ("git@github.com:me/app.git", Some("github.com")),
            ("work:me/app.git", Some("work")),
            (
                "https://user:token@git.example.com:8443/me/app.git",
                Some("git.example.com"),
            ),
            ("ssh://git@[::1]:22/me/app.git", Some("::1")),
            ("git@[2001:db8::1]:me/app.git", Some("2001:db8::1")),
            ("[2001:db8::1]:app.git", Some("2001:db8::1")),
            ("work:odd]name", Some("work")),
            ("work:a[b]:c", Some("work")),
            ("/Users/me/app.git", None),
            ("./odd:name", None),
            ("file:///Users/me/app.git", None),
        ] {
            assert_eq!(host_of(url).as_deref(), host, "{url}");
        }
    }

    /// Real Git over a stand-in for ssh, run as the daemon runs it, with `silence` as every limit.
    struct OverSsh {
        ssh: PathBuf,
        silence: Duration,
    }

    impl GitRunner for OverSsh {
        fn sandboxed(&self, _: &Path, args: &[&str]) -> Result<String, String> {
            panic!("{args:?} doesn't talk to the remote");
        }

        fn fed(&self, _: &Path, args: &[&str], _: Fed) -> Result<String, String> {
            panic!("{args:?} doesn't talk to the remote");
        }

        fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
            Ok(end(service))
        }

        fn remote(&self, command: Command, _: Duration) -> Result<String, CommandFailure> {
            let mut command: tokio::process::Command = command.into();
            command.env("GIT_SSH_COMMAND", &self.ssh).env("GIT_SSH_VARIANT", "ssh");
            crate::launch::git::run_remote(&mut command, self.silence)
        }

        fn stands(&self) -> Result<(), String> {
            Ok(())
        }
    }

    /// A checkout one commit behind its remote over ssh, whose new commit has a file of `size` bytes that don't compress,
    /// with the new commit and the stand-in for ssh: the script `ssh`, where `$command` is what the remote would run.
    fn over_ssh(size: usize, ssh: &str) -> (tempfile::TempDir, PathBuf, String, PathBuf) {
        use std::{io::Read, os::unix::fs::PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (origin, checkout) = (root.join("origin"), root.join("checkout"));
        git(&root, &["init", "-q", "-b", "main", "origin"]);
        git(&origin, &["commit", "-q", "--allow-empty", "-m", "one"]);
        git(&root, &["clone", "-q", "origin", "checkout"]);
        let url = format!("git@example.com:{}", origin.display());
        git(&checkout, &["remote", "set-url", "origin", &url]);
        let mut bytes = vec![0; size];
        std::fs::File::open("/dev/urandom")
            .unwrap()
            .read_exact(&mut bytes)
            .unwrap();
        std::fs::write(origin.join("file"), bytes).unwrap();
        git(&origin, &["add", "."]);
        git(&origin, &["commit", "-q", "-m", "two"]);
        let script = root.join("ssh");
        std::fs::write(&script, format!("#!/bin/sh\nfor command; do :; done\n{ssh}\n")).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let tip = git(&origin, &["rev-parse", "HEAD"]);
        (dir, checkout, tip, script)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_silent_connection_is_dropped_and_tried_again() {
        // The first connection never answers; the next ones do.
        let (_dir, checkout, tip, ssh) = over_ssh(
            10,
            r#"[ -e "$0.tried" ] || { touch "$0.tried"; sleep 60; }; eval "$command""#,
        );
        let runner = OverSsh {
            ssh,
            silence: Duration::from_secs(2),
        };
        let (read, told) = tokio::task::spawn_blocking(move || {
            let told = RefCell::new(Vec::new());
            let read = branch_tip(&runner, &depot_of(&checkout), &checkout, "main", &|retry| {
                told.borrow_mut().push(retry)
            });
            (read, told.into_inner())
        })
        .await
        .unwrap();
        assert_eq!(read.unwrap().as_str(), tip);
        let told: Vec<_> = told.iter().map(|r| (r.host.as_str(), r.attempt)).collect();
        assert_eq!(told, [("example.com", 2)]);
    }

    /// A slow connection that still brings data isn't a stalled one, however long the fetch takes.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_fetch_outlives_the_limit() {
        // About 200 KB/s: one file, which only `index-pack` reports while it comes in.
        let throttled = r#"eval "$command" | /usr/bin/perl -e '$| = 1; while (sysread(STDIN, $b, 20000)) { print $b; select(undef, undef, undef, 0.1) }'"#;
        let (_dir, checkout, tip, ssh) = over_ssh(1_500_000, throttled);
        let silence = Duration::from_secs(3);
        let runner = OverSsh { ssh, silence };
        let started = std::time::Instant::now();
        let read = tokio::task::spawn_blocking(move || {
            branch_tip(&runner, &depot_of(&checkout), &checkout, "main", &|retry| {
                panic!("{retry:?}")
            })
        })
        .await
        .unwrap();
        assert_eq!(read.unwrap().as_str(), tip);
        assert!(started.elapsed() > silence * 2, "took {:?}", started.elapsed());
    }
}
