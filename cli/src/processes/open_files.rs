//! How many files the daemon may have open, and what the programs it starts get.
//!
//! Every live session costs the daemon three or four files for as long as its pi runs, and a command a few more. macOS starts a
//! program with room for 256 (launchd and a terminal alike), so the daemon raises its own limit ([`raise`]). A limit is inherited,
//! and some programs behave differently with a high one (they close or scan every possible file), so what the daemon starts
//! gets back the limit the daemon was given: it's started with [`command`].
//!
//! Since every start begins there, that's also where work that must start nothing is held to it ([`without_programs`]).

use std::{cell::Cell, ffi::OsStr, io, os::unix::process::CommandExt, process::Command, sync::OnceLock};

use nix::{
    errno::Errno,
    sys::resource::{Resource, getrlimit, rlim_t, setrlimit},
};

/// The room the daemon makes: macOS's `OPEN_MAX`, which it accepts whatever the hard limit, and enough for a few thousand
/// sessions.
const ROOM: rlim_t = 10_240;

/// The soft limit this process was given, once it raised its own.
static GIVEN: OnceLock<rlim_t> = OnceLock::new();

/// The room there is, and what [`raise`] did for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Room {
    Raised {
        from: rlim_t,
        to: rlim_t,
    },
    /// There was room already.
    Enough {
        limit: rlim_t,
    },
    /// The hard limit leaves no more.
    Capped {
        limit: rlim_t,
    },
    /// macOS refused.
    Refused {
        why: Errno,
    },
}

impl std::fmt::Display for Room {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Room::Raised { from, to } => write!(f, "room for {to}; what the daemon starts keeps {from}"),
            Room::Enough { limit } => write!(f, "room for {limit}"),
            Room::Capped { limit } => write!(
                f,
                "room for only {limit}, this process's hard limit: with many sessions, commands may fail to start"
            ),
            Room::Refused { why } => write!(
                f,
                "can't make more room ({}): with many sessions, commands may fail to start",
                why.desc()
            ),
        }
    }
}

/// Makes room for [`ROOM`] open files, or as many as the hard limit allows. Called once, before anything is started.
pub fn raise() -> Room {
    let (soft, hard) = match getrlimit(Resource::RLIMIT_NOFILE) {
        Ok(limits) => limits,
        Err(why) => return Room::Refused { why },
    };
    let raised = room(soft, hard);
    if let Room::Raised { from, to } = raised {
        if let Err(why) = setrlimit(Resource::RLIMIT_NOFILE, to, hard) {
            return Room::Refused { why };
        }
        let _ = GIVEN.set(from);
    }
    raised
}

/// What a process with these limits can make.
fn room(soft: rlim_t, hard: rlim_t) -> Room {
    let to = ROOM.min(hard);
    match (soft >= ROOM, soft >= to) {
        (true, _) => Room::Enough { limit: soft },
        (false, true) => Room::Capped { limit: soft },
        (false, false) => Room::Raised { from: soft, to },
    }
}

thread_local! {
    /// What this thread is doing that must start no program.
    static STARTS_NOTHING: Cell<Option<&'static str>> = const { Cell::new(None) };
}

/// Does `work`, named `what`, which is done so often that it must start no program: one that begins on this thread
/// meanwhile is a bug. A debug build, so every test, panics there; a release build logs it and goes on.
pub fn without_programs<T>(what: &'static str, work: impl FnOnce() -> T) -> T {
    struct Before(Option<&'static str>);
    impl Drop for Before {
        fn drop(&mut self) {
            STARTS_NOTHING.set(self.0);
        }
    }
    let _before = Before(STARTS_NOTHING.replace(Some(what)));
    work()
}

/// Finishes what macOS's notification library sets up at its first use, before the first program is started. Watching a folder is
/// such a use, on a thread of its own, and a process that's forked during it is killed before it becomes the program (signal 9,
/// "crashed on child side of fork pre-exec" in its crash report).
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn settle_notifications() {
    unsafe extern "C" {
        /// Whether `token` is a registration of this process's (`notify.h`).
        fn notify_is_valid_token(token: libc::c_int) -> bool;
    }
    static SETTLED: std::sync::Once = std::sync::Once::new();
    SETTLED.call_once(|| {
        // SAFETY: it takes any number and only looks it up. The library sets itself up for that.
        unsafe { notify_is_valid_token(0) };
    });
}

#[cfg(not(target_os = "macos"))]
fn settle_notifications() {}

/// `program`, to be started with the limit this process was given. Everything the daemon starts begins here.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    if let Some(what) = STARTS_NOTHING.get() {
        let bug = format!(
            "{what} must start no program, and starts {}",
            program.as_ref().display()
        );
        match cfg!(debug_assertions) {
            true => panic!("{bug}"),
            false => crate::log!("{bug}"),
        }
    }
    settle_notifications();
    let mut command = Command::new(program);
    if let Some(given) = GIVEN.get() {
        give(&mut command, *given);
    }
    command
}

/// Has `command`'s process start with the soft limit `soft`; its hard limit stays.
#[allow(unsafe_code)]
fn give(command: &mut Command, soft: rlim_t) {
    // SAFETY: the closure runs between fork and exec, where only async-signal-safe calls are allowed: these two are plain
    // system calls, and turning their error into an `io::Error` allocates nothing.
    unsafe {
        command.pre_exec(move || {
            let (_, hard) = getrlimit(Resource::RLIMIT_NOFILE)?;
            setrlimit(Resource::RLIMIT_NOFILE, soft.min(hard), hard)?;
            Ok(())
        });
    }
}

/// `error` for the user: running out of open files in plain words, anything else as it says itself.
pub fn explain(error: &io::Error) -> String {
    match error.raw_os_error().map(Errno::from_raw) {
        Some(Errno::EMFILE) => "Piton has too many files open right now. Try again in a moment".into(),
        Some(Errno::ENFILE) => "this Mac has too many files open right now. Try again in a moment".into(),
        Some(_) | None => error.to_string(),
    }
}

/// The source files that have one of `texts` in their code, tests aside, by their paths in `src/`.
#[cfg(test)]
pub fn sources_with(texts: &[&str]) -> Vec<String> {
    use std::path::{Path, PathBuf};
    fn files(dir: &Path, into: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => files(&path, into),
                false => into.push(path),
            }
        }
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut all = Vec::new();
    files(&src, &mut all);
    let mut found: Vec<String> = all
        .iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs") && !path.ends_with("tests.rs"))
        .filter(|path| {
            let text = std::fs::read_to_string(path).unwrap();
            let code = ["", "pub ", "pub(crate) "].iter().fold(text.as_str(), |code, visible| {
                code.split(&format!("#[cfg(test)]\n{visible}mod tests")).next().unwrap()
            });
            texts.iter().any(|text| code.contains(text))
        })
        .map(|path| path.strip_prefix(&src).unwrap().display().to_string())
        .collect();
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use nix::sys::resource::RLIM_INFINITY;

    use super::*;

    #[test]
    fn the_limit_goes_up_as_far_as_the_hard_one() {
        assert_eq!(room(256, RLIM_INFINITY), Room::Raised { from: 256, to: ROOM });
        assert_eq!(room(256, 4096), Room::Raised { from: 256, to: 4096 });
        assert_eq!(room(256, 256), Room::Capped { limit: 256 });
        assert_eq!(room(ROOM, RLIM_INFINITY), Room::Enough { limit: ROOM });
        assert_eq!(room(65_536, RLIM_INFINITY), Room::Enough { limit: 65_536 });
    }

    /// Also while this process has a file open beyond the child's limit, as the daemon does.
    #[test]
    fn a_child_gets_the_limit_it_is_given_and_keeps_the_hard_one() {
        let limits = |command: &mut Command| {
            let out = command.args(["-c", "ulimit -Sn; ulimit -Hn"]).output().unwrap();
            let text = String::from_utf8(out.stdout).unwrap();
            let lines: Vec<String> = text.lines().map(str::to_string).collect();
            assert_eq!(lines.len(), 2, "{text}");
            lines
        };
        let own = limits(&mut Command::new("/bin/sh"));
        let files: Vec<_> = (0..40).map(|_| std::fs::File::open("/dev/null").unwrap()).collect();
        let mut child = Command::new("/bin/sh");
        give(&mut child, 32);
        assert_eq!(limits(&mut child), ["32".to_string(), own[1].clone()]);
        drop(files);
    }

    #[test]
    fn work_that_must_start_no_program_cant() {
        let start = || drop(command("git"));
        without_programs("the outer", || {
            assert_eq!(without_programs("the inner", || 7), 7);
            let refused = std::panic::catch_unwind(start).unwrap_err();
            let said = refused.downcast_ref::<String>().unwrap();
            assert_eq!(said, "the outer must start no program, and starts git");
            // Another thread's work isn't this one's.
            std::thread::spawn(start).join().unwrap();
        });
        start();
        assert!(std::panic::catch_unwind(|| without_programs("one that fails", || panic!())).is_err());
        start();
    }

    #[test]
    fn running_out_is_said_in_plain_words() {
        let said = |errno: Errno| explain(&io::Error::from(errno));
        assert_eq!(
            said(Errno::EMFILE),
            "Piton has too many files open right now. Try again in a moment"
        );
        assert!(said(Errno::ENFILE).starts_with("this Mac has too many files open"));
        assert_eq!(said(Errno::ENOENT), io::Error::from(Errno::ENOENT).to_string());
        assert_eq!(explain(&io::Error::other("no")), "no");
    }

    /// Where a start and a settings file's read are reported.
    #[test]
    fn starts_and_configuration_reads_say_it_too() {
        use crate::{
            config::ConfigError,
            launch::{LaunchError, fnox::FnoxError},
        };
        for errno in [Errno::EMFILE, Errno::ENFILE, Errno::EACCES] {
            let error = || io::Error::from(errno);
            let why = explain(&error());
            let launch = LaunchError::Spawn {
                program: "pi".into(),
                source: error(),
            };
            assert_eq!(launch.to_string(), format!("can't run pi: {why}"));
            assert_eq!(FnoxError::Spawn(error()).to_string(), format!("can't run fnox: {why}"));
            let read = ConfigError::Read {
                path: "/c".into(),
                source: error(),
            };
            assert_eq!(read.to_string(), format!("can't read /c: {why}"));
        }
    }

    /// Whatever the daemon starts gets its limit back. The others here never run in the daemon's own process: the dev
    /// instance, the reloader, the log collector and setup are commands of their own, and the last three become the program.
    #[test]
    fn everything_the_daemon_starts_gets_its_limit_back() {
        assert_eq!(
            sources_with(&["Command::new("]),
            [
                "dev/mod.rs",
                "launch/handoff.rs",
                "launch/sandbox/apply.rs",
                "launch/sandbox/network/ssh.rs",
                "logging/collector.rs",
                "processes/open_files.rs",
                "setup/service.rs",
                "xcode_app/build.rs",
                "xcode_app/mac.rs",
                "xcode_app/patch.rs",
            ]
        );
    }
}
