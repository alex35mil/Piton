//! Running a command that must keep printing: one that goes silent for too long is ended, with everything it started. A
//! command that still prints runs for as long as it takes.

use std::{
    io,
    process::{ExitStatus, Stdio},
    time::Duration,
};

use tokio::{io::AsyncReadExt, process::Command};

use super::{Ending, Leader, Tree, names, own_session, signal};

/// How long to wait for output still on its way once the command exited. Something it left running can hold its pipes
/// open (ssh with `ControlPersist`), which isn't the command being silent.
const DRAIN: Duration = Duration::from_millis(200);

#[derive(Debug)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Why a command has no result.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error(transparent)]
    Io(#[from] io::Error),
    /// It printed nothing for `after`, and was ended.
    #[error("no output for {}s", after.as_secs())]
    Silent { after: Duration },
}

/// Runs `command` in a session of its own, with no input, until it exits; ends it once it printed nothing for `silence`
/// on either output.
pub async fn run(command: &mut Command, silence: Duration) -> Result<Output, RunError> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = own_session(command).spawn()?;
    let root = child.id();
    let (mut out, mut err) = (
        child.stdout.take().expect("piped stdout"),
        child.stderr.take().expect("piped stderr"),
    );
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let (mut out_open, mut err_open) = (true, true);
    let mut exited = None;
    loop {
        let wait = match exited {
            Some(status) if !out_open && !err_open => return Ok(Output { status, stdout, stderr }),
            Some(_) => DRAIN,
            None => silence,
        };
        tokio::select! {
            read = out.read_buf(&mut stdout), if out_open => out_open = read? > 0,
            read = err.read_buf(&mut stderr), if err_open => err_open = read? > 0,
            status = child.wait(), if exited.is_none() => exited = Some(status?),
            () = tokio::time::sleep(wait) => match exited {
                Some(status) => return Ok(Output { status, stdout, stderr }),
                None => {
                    if let Some(pid) = root {
                        let left = Tree::new(pid as i32, Leader::Command).stop(Ending::Gently, signal).await;
                        if !left.is_empty() {
                            crate::log!("a silent command's processes wouldn't end: {}", names(&left));
                        }
                    }
                    return Err(RunError::Silent { after: silence });
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    #[tokio::test]
    async fn a_silent_command_is_ended_with_its_children() {
        let dir = tempfile::tempdir().unwrap();
        let (pid, cleaned) = (dir.path().join("pid"), dir.path().join("cleaned"));
        let script = format!(
            "trap 'touch {}; exit' TERM; sleep 30 & echo $! > {}; wait",
            cleaned.display(),
            pid.display()
        );
        let started = Instant::now();
        let ended = run(&mut shell(&script), Duration::from_millis(500)).await;
        assert!(matches!(ended, Err(RunError::Silent { .. })), "{ended:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(cleaned.exists(), "it could clean up first");
        let child: i32 = std::fs::read_to_string(pid).unwrap().trim().parse().unwrap();
        assert!(nix::sys::signal::kill(nix::unistd::Pid::from_raw(child), None).is_err());
    }

    /// Output on either stream keeps a command going past the limit.
    #[tokio::test]
    async fn a_command_that_prints_outlives_the_limit() {
        let script = "for i in 1 2 3 4 5 6; do sleep 0.3; echo $i >&2; done; echo done; exit 3";
        let started = Instant::now();
        let out = run(&mut shell(script), Duration::from_millis(1200)).await.unwrap();
        assert!(started.elapsed() > Duration::from_millis(1200));
        assert_eq!(out.status.code(), Some(3));
        assert_eq!(
            (out.stdout.as_slice(), out.stderr.as_slice()),
            (&b"done\n"[..], &b"1\n2\n3\n4\n5\n6\n"[..])
        );
    }

    /// What a command leaves running with its output open isn't waited for, nor taken for silence.
    #[tokio::test]
    async fn a_command_that_exited_is_done() {
        let started = Instant::now();
        let out = run(&mut shell("sleep 5 & echo hi"), Duration::from_secs(20))
            .await
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(out.stdout, b"hi\n");
    }
}
