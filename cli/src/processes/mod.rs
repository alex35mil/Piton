//! The processes a command started: which they are, how much memory they use, and stopping them all.
//!
//! A process group isn't "everything a command started": any child can leave it, and `swiftpm-testing-helper` and every
//! `mise run` task do. So a command starts in a session of its own ([`own_session`]), which its processes stay in when
//! they change groups and when their parent ends, and a [`Tree`] also follows the ones that start a session themselves,
//! with everything in it.
//!
//! - [`table`]: the process table and each process's memory.
//! - [`registry`]: the trees the daemon watches, by session, and the processes it couldn't stop.
//! - [`quiet`]: running a command that's ended when it goes silent.
//! - [`output`]: what a short command printed, whoever else has its pipes.
//! - [`open_files`]: how many files the daemon may have open, and [`command`], which every program it starts begins with.

pub mod open_files;
pub mod output;
pub mod quiet;
pub mod registry;
pub mod table;

use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};

#[cfg(target_os = "macos")]
pub use self::table::pid_version;
pub use self::{
    open_files::command,
    registry::{AfterExit, Registry, Report, Running, Survivor, shown_command},
    table::{Process, Table, descends_from, executable},
};

/// How long stopped processes may take to end: SIGKILL ends all but one stuck in the kernel, or another user's, at once.
const STOP_WAIT: Duration = Duration::from_secs(2);
/// How long processes may take to end by themselves after SIGTERM, when they're ended gently.
const TERMINATE_WAIT: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(20);

/// Makes `command`'s process start a session of its own, so everything it starts can be found ([`Tree`]). Its pid is
/// then its process group's and its session's.
#[allow(unsafe_code)]
pub fn own_session(command: &mut tokio::process::Command) -> &mut tokio::process::Command {
    // SAFETY: the closure runs between fork and exec, where only async-signal-safe calls are allowed: `setsid` is one,
    // and turning its error into an `io::Error` allocates nothing.
    unsafe { command.pre_exec(|| nix::unistd::setsid().map(drop).map_err(std::io::Error::from)) }
}

/// What the process at a tree's root is, which decides whether some of what it starts isn't the tree's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leader {
    /// A command: everything it starts is the tree's.
    Command,
    /// fnox, with the command it was given under it. Its daemon isn't the tree's: fnox starts one when none runs, to
    /// keep secrets for every program of the user's, and it outlives the fnox that started it.
    Fnox,
}

/// How a tree's processes are ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// SIGKILL at once: a hung command, or one the agent stopped.
    Now,
    /// SIGTERM first, so a server can clean up.
    Gently,
}

/// Every process one command started that still runs: those in a session of the tree, and those that descend from one.
/// A process can't join a session from outside, so every session a process of the tree is in is the tree's: its other
/// processes belong too, also when their parent ended before anyone looked.
#[derive(Debug, Clone)]
pub struct Tree {
    /// The session the command started, its pid's number.
    root: i32,
    leader: Leader,
    /// The root's process as last seen running: its name is known after it ended too.
    root_process: Option<Process>,
    /// The tree's sessions with a process left at the last look: a number no process has may become another's.
    sessions: BTreeSet<i32>,
    seen: BTreeMap<i32, Process>,
}

impl Tree {
    /// The tree of a command started in its own session with pid `root`, still running or not waited for.
    pub fn new(root: i32, leader: Leader) -> Self {
        let mut tree = Self::unseen(root, leader);
        tree.refresh(&Table::read());
        tree
    }

    fn unseen(root: i32, leader: Leader) -> Self {
        Self {
            root,
            leader,
            root_process: None,
            sessions: BTreeSet::from([root]),
            seen: BTreeMap::new(),
        }
    }

    /// The tree of `processes`, each by its pid and when it started: those that still run, with everything they started
    /// and everything in their sessions.
    fn of(processes: &[(i32, u64)], table: &Table) -> Self {
        let seen: BTreeMap<i32, Process> = processes
            .iter()
            .filter_map(|(pid, started)| table.same(*pid, *started))
            .map(|p| (p.pid, p.clone()))
            .collect();
        let mut tree = Self {
            root: 0,
            leader: Leader::Command,
            root_process: None,
            sessions: seen
                .values()
                .map(|p| p.session)
                .filter(|session| *session != 0)
                .collect(),
            seen,
        };
        tree.refresh(table);
        tree
    }

    /// Follows the tree to `table`: ended processes go, new ones come.
    pub fn refresh(&mut self, table: &Table) {
        // Followed while it runs: a script that starts the program has another name first.
        self.root_process = match self.root_process.take() {
            Some(root) => Some(table.same(root.pid, root.started).cloned().unwrap_or(root)),
            None => table.get(self.root).cloned(),
        };
        self.seen = std::mem::take(&mut self.seen)
            .into_values()
            .filter_map(|seen| Some((table.same(seen.pid, seen.started)?, seen.parent)))
            // fnox's daemon was in fnox's session for a moment, before it started its own; its parent was fnox then, which
            // may have ended since.
            .filter(|(now, parent)| !self.is_fnox_daemon(now, *parent))
            .map(|(now, _)| now)
            .map(|now| (now.pid, now.clone()))
            .collect();
        // Members of its sessions and children of its processes, which bring sessions and children of their own, until a
        // pass finds none.
        loop {
            let new: Vec<Process> = table
                .iter()
                .filter(|p| !self.seen.contains_key(&p.pid))
                .filter(|p| self.sessions.contains(&p.session) || self.seen.contains_key(&p.parent))
                .filter(|p| !self.is_fnox_daemon(p, p.parent))
                .cloned()
                .collect();
            if new.is_empty() {
                break;
            }
            // 0: it ended before its session was read.
            self.sessions
                .extend(new.iter().map(|p| p.session).filter(|session| *session != 0));
            self.seen.extend(new.into_iter().map(|p| (p.pid, p)));
        }
        self.sessions = self
            .processes()
            .map(|p| p.session)
            .filter(|session| *session != 0)
            .collect();
    }

    /// Whether `process`, which `parent` started, is the daemon of this tree's fnox: a fnox too, its own child, leading a
    /// session of its own.
    /// Nothing an agent starts can pass for it: that descends from fnox's command, and an orphan's parent becomes
    /// launchd, never fnox.
    fn is_fnox_daemon(&self, process: &Process, parent: i32) -> bool {
        match self.leader {
            Leader::Command => false,
            Leader::Fnox => {
                parent == self.root
                    && process.session == process.pid
                    && self.root_process.as_ref().is_some_and(|fnox| fnox.name == process.name)
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.seen.is_empty()
    }

    pub fn holds(&self, pid: i32) -> bool {
        self.seen.contains_key(&pid)
    }

    pub fn processes(&self) -> impl Iterator<Item = &Process> {
        self.seen.values()
    }

    /// The tree's parts by the session they're in, without the command's own: what each job a program started in a
    /// session of its own holds.
    pub fn jobs(&self) -> Vec<Tree> {
        self.sessions
            .iter()
            .filter(|session| **session != self.root)
            .map(|session| Tree {
                root: *session,
                leader: Leader::Command,
                root_process: None,
                sessions: BTreeSet::from([*session]),
                seen: self
                    .processes()
                    .filter(|p| p.session == *session)
                    .map(|p| (p.pid, p.clone()))
                    .collect(),
            })
            .collect()
    }

    /// The memory the tree uses, as `measure` counts a process's; `None` when none could be measured.
    pub fn usage(&self, measure: impl Fn(i32) -> Option<u64>) -> Option<Usage> {
        let measured: Vec<(u64, &Process)> = self.processes().filter_map(|p| Some((measure(p.pid)?, p))).collect();
        let (most, largest) = measured.iter().max_by_key(|(bytes, _)| *bytes)?;
        Some(Usage {
            bytes: measured.iter().map(|(bytes, _)| bytes).sum(),
            largest: (*largest).clone(),
            largest_bytes: *most,
        })
    }

    /// Ends every process of the tree with `send`, those it starts meanwhile included, and returns the ones that
    /// wouldn't end.
    pub async fn stop(mut self, ending: Ending, send: Send) -> Vec<Process> {
        match ending {
            Ending::Now => {}
            Ending::Gently => {
                self.end(Signal::SIGTERM, TERMINATE_WAIT, send).await;
            }
        }
        self.end(Signal::SIGKILL, STOP_WAIT, send).await
    }

    /// Kills what the tree holds now, without waiting: the first step when the caller can't wait.
    pub fn kill_now(&mut self) {
        self.refresh(&Table::read());
        for process in self.processes() {
            signal(process.pid, Signal::SIGKILL);
        }
    }

    /// Sends `with` to every process of the tree until none is left or `wait` passes: SIGTERM once to each, SIGKILL at
    /// every look. Returns what's left.
    async fn end(&mut self, with: Signal, wait: Duration, send: Send) -> Vec<Process> {
        let started = Instant::now();
        let mut told = BTreeSet::new();
        loop {
            self.refresh(&Table::read());
            if self.is_empty() {
                return Vec::new();
            }
            if started.elapsed() >= wait {
                return self.processes().cloned().collect();
            }
            for process in self.processes() {
                if told.insert(process.pid) || with == Signal::SIGKILL {
                    send(process.pid, with);
                }
            }
            tokio::time::sleep(POLL).await;
        }
    }
}

/// Stops everything a command started when dropped: however its wait ends, which `kill_on_drop` alone does only for the
/// command itself.
pub struct StopOnDrop(Tree);

impl StopOnDrop {
    /// The command started in its own session with pid `root`.
    pub fn new(root: i32, leader: Leader) -> Self {
        Self(Tree::new(root, leader))
    }
}

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.kill_now();
    }
}

/// The memory a tree uses, and the process that uses the most of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    pub bytes: u64,
    pub largest: Process,
    pub largest_bytes: u64,
}

/// A tree that used more memory than a command may.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overuse {
    pub usage: Usage,
    pub limit: u64,
}

impl std::fmt::Display for Overuse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "its processes used {} of memory, over the limit of {} ([tools.bash] memory_percent); the largest was {} \
             with {}",
            gigabytes(self.usage.bytes),
            gigabytes(self.limit),
            self.usage.largest,
            gigabytes(self.usage.largest_bytes)
        )
    }
}

/// How a process is signalled: [`signal`], but for a test of one that won't end.
pub type Send = fn(i32, Signal);

fn signal(pid: i32, signal: Signal) {
    let _ = kill(Pid::from_raw(pid), signal);
}

/// `bytes` as people read them: `33.2 GB`.
fn gigabytes(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / f64::from(1 << 30))
}

/// `processes` named in one line.
pub fn names(processes: &[Process]) -> String {
    processes.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A shell command in its own session, and its tree.
    pub(crate) fn start(command: &str) -> (tokio::process::Child, Tree) {
        let mut shell = tokio::process::Command::new("/bin/sh");
        shell
            .args(["-c", command])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null());
        let child = own_session(&mut shell).spawn().unwrap();
        let tree = Tree::new(child.id().unwrap() as i32, Leader::Command);
        (child, tree)
    }

    /// `command` run in a process group of its own, as `swiftpm-testing-helper` and a mise task run.
    pub(crate) fn in_own_group(command: &str) -> String {
        format!("/usr/bin/perl -e 'setpgrp(0, 0); exec @ARGV' {command}")
    }

    /// The tree once it holds a process named `name`.
    pub(crate) async fn until_holds(tree: &mut Tree, name: &str) -> Process {
        for _ in 0..250 {
            tree.refresh(&Table::read());
            if let Some(found) = tree.processes().find(|p| p.name == name) {
                return found.clone();
            }
            tokio::time::sleep(POLL).await;
        }
        panic!("no {name} in {:?}", tree.processes().collect::<Vec<_>>());
    }

    pub(crate) fn running(process: &Process) -> bool {
        Table::read().same(process.pid, process.started).is_some()
    }

    #[tokio::test]
    async fn a_child_in_its_own_group_stops_with_its_command() {
        let (_child, mut tree) = start(&format!("{} & wait", in_own_group("sleep 30")));
        let sleep = until_holds(&mut tree, "sleep").await;
        assert_ne!(
            nix::unistd::getpgid(Some(Pid::from_raw(sleep.pid))).unwrap().as_raw(),
            sleep.session,
            "it left the command's group"
        );
        assert_eq!(tree.stop(Ending::Now, signal).await, []);
        assert!(!running(&sleep));
    }

    /// A child whose parent ended is still found by its session, by a tree that never saw it before.
    #[tokio::test]
    async fn an_orphan_stops_with_its_command() {
        let (mut child, tree) = start(&format!("({} &) ; exit 0", in_own_group("sleep 30")));
        child.wait().await.unwrap();
        let mut late = Tree::unseen(tree.root, Leader::Command);
        let sleep = until_holds(&mut late, "sleep").await;
        assert_eq!(late.stop(Ending::Now, signal).await, []);
        assert!(!running(&sleep));
    }

    /// A child in a session of its own is followed through its parent, and kept once the parent ended.
    #[tokio::test]
    async fn a_child_in_its_own_session_stops_with_its_command() {
        // The child has perl as its parent for a second: long enough to be seen.
        let detached = "/usr/bin/perl -MPOSIX -e 'if (fork) { sleep 1; exit } POSIX::setsid(); exec @ARGV' sleep 30";
        let (mut child, mut tree) = start(detached);
        let sleep = until_holds(&mut tree, "sleep").await;
        assert_ne!(sleep.session, tree.root);
        child.wait().await.unwrap();
        tree.refresh(&Table::read());
        assert!(tree.holds(sleep.pid), "kept after its parent ended");
        assert!(
            !tree.sessions.contains(&tree.root),
            "nothing is left in the command's own session"
        );
        assert_eq!(tree.stop(Ending::Now, signal).await, []);
        assert!(!running(&sleep));
    }

    /// An orphan in a session a program of the tree started is found by that session, as a host session's background job
    /// is: pi starts each command in a session of its own.
    #[test]
    fn an_orphan_in_a_member_s_session_is_the_tree_s() {
        let mut tree = Tree::unseen(10, Leader::Command);
        // 20 leads a session of its own; 21 is its orphan, seen for the first time.
        tree.refresh(&Table::of([
            process(10, 1, 1, 10),
            process(20, 2, 10, 20),
            process(21, 3, 1, 20),
        ]));
        assert_eq!(pids(&tree), [10, 20, 21]);
        // One that started after its leader ended, while the session lives.
        tree.refresh(&Table::of([
            process(10, 1, 1, 10),
            process(21, 3, 1, 20),
            process(22, 4, 1, 20),
        ]));
        assert_eq!(pids(&tree), [10, 21, 22]);
    }

    /// SIGTERM lets a process clean up; one that ignores it is killed.
    #[tokio::test]
    async fn ending_gently_lets_a_process_clean_up() {
        let dir = tempfile::tempdir().unwrap();
        let (cleaned, ready) = (dir.path().join("cleaned"), dir.path().join("ready"));
        let (_child, tree) = start(&format!(
            "(trap '' TERM; sleep 30) & trap 'touch {}; exit' TERM; touch {}; while :; do sleep 0.05; done",
            cleaned.display(),
            ready.display()
        ));
        while !ready.exists() {
            tokio::time::sleep(POLL).await;
        }
        assert_eq!(tree.stop(Ending::Gently, signal).await, []);
        assert!(cleaned.exists());
    }

    /// What can't be killed is returned.
    #[tokio::test]
    async fn a_process_that_wont_end_is_returned() {
        let (_child, mut tree) = start("sleep 30");
        let left = tree.end(Signal::SIGKILL, Duration::from_millis(100), |_, _| {}).await;
        assert!(!left.is_empty());
        assert_eq!(tree.stop(Ending::Now, signal).await, []);
    }

    fn process(pid: i32, started: u64, parent: i32, session: i32) -> Process {
        Process {
            pid,
            started,
            parent,
            session,
            name: format!("p{pid}"),
        }
    }

    fn pids(tree: &Tree) -> Vec<i32> {
        tree.processes().map(|p| p.pid).collect()
    }

    /// A pid that another process got isn't the tree's, nor is a session's number used again after the session ended. (While
    /// a session lives, the kernel gives no new process its number.)
    #[test]
    fn reused_numbers_are_not_the_tree_s() {
        let mut tree = Tree::unseen(10, Leader::Command);
        tree.refresh(&Table::of([
            process(10, 1, 1, 10),
            process(11, 2, 10, 11),
            process(12, 3, 11, 11),
            process(99, 1, 1, 99),
        ]));
        assert_eq!(pids(&tree), [10, 11, 12]);
        // 12 ended, and is someone else's now, with a child.
        tree.refresh(&Table::of([
            process(11, 2, 10, 11),
            process(12, 9, 99, 99),
            process(13, 9, 12, 99),
        ]));
        assert_eq!(pids(&tree), [11]);
        // Another command got the number of the command's own session, which ended.
        tree.refresh(&Table::of([process(11, 2, 1, 11), process(10, 20, 1, 10)]));
        assert_eq!(pids(&tree), [11]);
    }

    /// What another daemon started is found by the processes it kept, never by a pid someone else has now.
    #[test]
    fn a_tree_is_found_again_by_its_processes() {
        let table = Table::of([
            process(11, 2, 1, 10),
            process(12, 3, 1, 10),
            process(13, 4, 11, 13),
            process(20, 9, 1, 20),
        ]);
        assert_eq!(pids(&Tree::of(&[(10, 1), (11, 2), (20, 5)], &table)), [11, 12, 13]);
        assert!(Tree::of(&[(20, 5)], &table).is_empty());
    }

    /// fnox's daemon and what runs under it aren't a launch's; everything under fnox's command is, a program that names
    /// itself fnox and leads a session included.
    #[test]
    fn fnox_s_daemon_is_not_the_tree_s() {
        let named = |name: &str, process: Process| Process {
            name: name.into(),
            ..process
        };
        let fnox = named("fnox", process(10, 1, 1, 10));
        let pi = named("node", process(11, 2, 10, 10));
        // Before it starts its own session, the daemon can't be told apart yet.
        let starting = named("fnox", process(12, 3, 10, 10));
        let daemon = Process {
            session: 12,
            ..starting.clone()
        };
        let op = named("op", process(13, 4, 12, 12));
        let posing = named("fnox", process(14, 5, 11, 14));
        let own_session = named("node", process(15, 6, 10, 15));
        let mut tree = Tree::unseen(10, Leader::Fnox);
        tree.refresh(&Table::of([fnox.clone(), starting]));
        assert_eq!(pids(&tree), [10, 12]);
        let table = Table::of([fnox, pi, daemon, op, posing, own_session]);
        tree.refresh(&table);
        assert_eq!(pids(&tree), [10, 11, 14, 15]);
        // Seen only before that, with its fnox gone since.
        let mut late = Tree::unseen(10, Leader::Fnox);
        late.refresh(&Table::of([named("sh", process(10, 1, 1, 10))]));
        late.refresh(&Table::of([
            named("fnox", process(10, 1, 1, 10)),
            named("fnox", process(12, 3, 10, 10)),
        ]));
        late.refresh(&Table::of([named("fnox", process(12, 3, 1, 12))]));
        assert!(late.is_empty());
        let mut command = Tree::unseen(10, Leader::Command);
        command.refresh(&table);
        assert_eq!(pids(&command), [10, 11, 12, 13, 14, 15]);
    }

    /// A tree's jobs are the sessions its programs started; its own isn't one.
    #[test]
    fn jobs_are_the_other_sessions() {
        let mut tree = Tree::unseen(10, Leader::Command);
        tree.refresh(&Table::of([
            process(10, 1, 1, 10),
            process(11, 2, 10, 10),
            process(20, 3, 11, 20),
            process(21, 4, 20, 20),
            process(30, 5, 10, 30),
        ]));
        let jobs = tree.jobs();
        assert_eq!(jobs.iter().map(pids).collect::<Vec<_>>(), [vec![20, 21], vec![30]]);
        let usage = jobs[0].usage(|pid| Some(pid as u64)).unwrap();
        assert_eq!((usage.bytes, usage.largest.pid, usage.largest_bytes), (41, 21, 21));
        assert_eq!(tree.usage(|_| None), None);
    }
}
