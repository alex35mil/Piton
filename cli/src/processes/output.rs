//! What a short command printed, read until the command itself ends. Waiting for its pipes to close can take forever:
//! macOS makes a pipe and marks it as the daemon's own in two steps, so a program another thread starts in between gets
//! its end too, and keeps it for as long as it runs.

use std::{
    io::{self, Read},
    os::fd::{AsFd, BorrowedFd},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};

use nix::{
    errno::Errno,
    fcntl::{FcntlArg, OFlag, fcntl},
    poll::{PollFd, PollFlags, PollTimeout, poll},
};

/// Between two looks at a command that says nothing: how late its end is noticed when something else has its pipes.
const LOOK: Duration = Duration::from_millis(2);

/// Runs `command` with no input. Everything it wrote before it ended is there; what it left running isn't waited for.
pub fn output(command: &mut Command) -> io::Result<Output> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    finished(command.spawn()?)
}

/// The same for a `command` whose stdin and stdout its caller set: they stay as they are.
pub fn given(command: &mut Command) -> io::Result<Output> {
    finished(command.stderr(Stdio::piped()).spawn()?)
}

/// The same for one that was started, with its stderr piped. Its stdout is read when that's piped too: one that goes into a
/// file, or nowhere, leaves nothing to read.
pub fn finished(child: Child) -> io::Result<Output> {
    match read(child, None)? {
        Finished::Ended(output) => Ok(output),
        Finished::Late => unreachable!("it has no limit"),
    }
}

/// What a command with a limit came to.
#[derive(Debug)]
pub enum Finished {
    Ended(Output),
    /// It still ran when its time was over, and was ended.
    Late,
}

/// [`finished`], for one that may take `limit` from now.
pub fn finished_within(child: Child, limit: Duration) -> io::Result<Finished> {
    read(child, Some(Instant::now() + limit))
}

fn read(mut child: Child, until: Option<Instant>) -> io::Result<Finished> {
    let mut out = child.stdout.take();
    let mut err = child.stderr.take().expect("piped stderr");
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let mut pause = Duration::from_micros(50);
    let status = (|| {
        out.as_ref().map_or(Ok(()), never_wait)?;
        never_wait(&err)?;
        loop {
            // Asked before the pipes are emptied: once it ended, nothing of its own comes after.
            let ended = child.try_wait()?;
            let printed = match &mut out {
                Some(out) => take(out, &mut stdout)?,
                None => Pipe::Closed,
            };
            let pipes = (printed, take(&mut err, &mut stderr)?);
            if ended.is_some() {
                return Ok(ended);
            }
            if until.is_some_and(|until| Instant::now() >= until) {
                return Ok(None);
            }
            match pipes {
                // Nobody has them any more: only its end is left to wait for, which most reach right away.
                (Pipe::Closed, Pipe::Closed) => {
                    std::thread::sleep(pause);
                    pause = LOOK.min(pause * 2);
                }
                (Pipe::Open, Pipe::Open) => wait(out.iter().map(AsFd::as_fd).chain([err.as_fd()]))?,
                (Pipe::Open, Pipe::Closed) => wait(out.iter().map(AsFd::as_fd))?,
                (Pipe::Closed, Pipe::Open) => wait([err.as_fd()])?,
            }
        }
    })();
    match status {
        Ok(Some(status)) => Ok(Finished::Ended(Output { status, stdout, stderr })),
        Ok(None) | Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            status.map(|_| Finished::Late)
        }
    }
}

fn never_wait(pipe: &impl AsFd) -> io::Result<()> {
    let flags = OFlag::from_bits_retain(fcntl(pipe, FcntlArg::F_GETFL)?);
    fcntl(pipe, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
    Ok(())
}

/// Until one of `pipes` has something or closes, or for [`LOOK`].
fn wait<'a>(pipes: impl IntoIterator<Item = BorrowedFd<'a>>) -> io::Result<()> {
    let polled = pipes.into_iter().map(|pipe| PollFd::new(pipe, PollFlags::POLLIN));
    let mut polled: Vec<_> = polled.collect();
    let limit = PollTimeout::try_from(LOOK).unwrap_or(PollTimeout::ZERO);
    match poll(&mut polled, limit) {
        Ok(_) | Err(Errno::EINTR) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Whether anything still has the other end of a pipe.
enum Pipe {
    Open,
    Closed,
}

/// Adds what's in `pipe` now.
fn take(pipe: &mut impl Read, to: &mut Vec<u8>) -> io::Result<Pipe> {
    match pipe.read_to_end(to) {
        Ok(_) => Ok(Pipe::Closed),
        // What was read until then is in `to`.
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(Pipe::Open),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Output {
        output(Command::new("/bin/sh").args(["-c", script])).unwrap()
    }

    #[test]
    fn a_pipe_something_else_keeps_open_is_not_waited_for() {
        let started = Instant::now();
        let out = shell("sleep 20 & echo $!; echo oops >&2; exit 3");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!((out.status.code(), out.stderr.as_slice()), (Some(3), &b"oops\n"[..]));
        let left: i32 = String::from_utf8(out.stdout).unwrap().trim().parse().unwrap();
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(left), nix::sys::signal::SIGKILL).unwrap();
    }

    /// What was given to read and to write into stays so: only what it says is read.
    #[test]
    fn a_command_keeps_the_files_it_was_given() {
        let dir = tempfile::tempdir().unwrap();
        let (asked, answer) = (dir.path().join("asked"), dir.path().join("answer"));
        std::fs::write(&asked, "a question").unwrap();
        let child = Command::new("/bin/sh")
            .args(["-c", "cat; echo said >&2"])
            .stdin(std::fs::File::open(&asked).unwrap())
            .stdout(std::fs::File::create(&answer).unwrap())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let out = finished(child).unwrap();
        assert_eq!(
            (out.stdout.as_slice(), out.stderr.as_slice()),
            (&b""[..], &b"said\n"[..])
        );
        assert_eq!(std::fs::read_to_string(&answer).unwrap(), "a question");
    }

    /// The limit holds while it's silent, with its pipes open or closed, and what has them from it isn't waited for.
    #[test]
    fn a_limit_ends_what_goes_on() {
        let within = |script: &str, limit: u64| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]).stdin(Stdio::null());
            let child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
            let pid = nix::unistd::Pid::from_raw(child.id() as i32);
            let started = Instant::now();
            let finished = finished_within(child, Duration::from_millis(limit)).unwrap();
            assert!(started.elapsed() < Duration::from_secs(10), "{script}");
            (finished, pid)
        };
        for script in ["exec sleep 20", "exec sleep 20 >&- 2>&-", "echo said; exec sleep 20"] {
            let (finished, pid) = within(script, 200);
            assert!(matches!(finished, Finished::Late), "{script}");
            assert!(nix::sys::signal::kill(pid, None).is_err(), "{script}: it's gone");
        }
        for script in [
            "echo said; exit 3",
            "echo said; exec >&- 2>&-; sleep 0.1; exit 3",
            "sleep 15 & echo said; exit 3",
        ] {
            let Finished::Ended(out) = within(script, 9000).0 else {
                panic!("{script}: late")
            };
            assert_eq!(
                (out.status.code(), out.stdout.as_slice()),
                (Some(3), &b"said\n"[..]),
                "{script}"
            );
        }
    }

    /// It may close its pipes and go on: its end is what counts.
    #[test]
    fn closed_pipes_are_not_its_end() {
        let out = shell("echo said; exec >&- 2>&-; sleep 0.2; exit 4");
        assert_eq!((out.status.code(), out.stdout.as_slice()), (Some(4), &b"said\n"[..]));
    }

    /// More than a pipe holds, on both, up to the last byte.
    #[test]
    fn everything_it_printed_is_there() {
        let out = shell("head -c 3000000 /dev/zero; head -c 2000000 /dev/zero >&2; printf end");
        assert!(out.status.success());
        assert_eq!((out.stdout.len(), out.stderr.len()), (3_000_003, 2_000_000));
        assert!(out.stdout.ends_with(b"end"));
    }
}
