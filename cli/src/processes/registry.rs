//! Every tree of processes the daemon answers for, by session: its pi's, and each command's it runs for the agent. It
//! follows them, limits a command's memory, ends them with their session, and remembers the processes that wouldn't end.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use tokio::sync::{Notify, oneshot};

use super::{Ending, Leader, Overuse, Process, Send, Table, Tree, table::footprint};
use crate::{
    config::SessionRuntime,
    session::{SessionKey, lock},
};

/// How often the trees are looked at while a command runs or left processes behind: a tenth of a percent of one core.
const COMMAND_LOOK: Duration = Duration::from_secs(1);
/// How often they are while there's only the pi of a sandboxed session, whose commands have trees of their own.
const PI_LOOK: Duration = Duration::from_secs(5);
/// How long processes may take to end once their command exited, before they count as left behind.
const EXIT_SETTLE: Duration = Duration::from_millis(100);

/// What happens to the processes a command leaves behind when it exits by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterExit {
    /// They keep running until the session's pi ends.
    EndWithSession,
    /// They're no longer the daemon's: the user approved the command on the host, to start something that stays.
    Release,
}

/// A process that wouldn't end, even with SIGKILL, and the command that started it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Survivor {
    pub session: SessionKey,
    pub pid: i32,
    pub started: u64,
    pub name: String,
    /// The command's text; none when the session's pi started it.
    pub command: Option<String>,
}

impl Survivor {
    /// What the user is told about it.
    pub fn warning(&self) -> String {
        let Self { pid, name, .. } = self;
        let started_by = match self.command.as_deref().map(shown_command) {
            Some(command) => format!("which `{command}` started in this session"),
            None => "which this session's pi started".into(),
        };
        format!(
            "Piton can't stop {name} (pid {pid}), {started_by}. It may keep using memory and holding locks. Stop it in a \
             terminal with `sudo kill -9 {pid}`; if it still runs, only restarting the Mac ends it. Piton keeps trying, \
             and this warning goes when the process does."
        )
    }
}

/// The longest part of a command the user is shown, in characters.
const COMMAND_SHOWN: usize = 120;

/// A command as the user is shown it: its first line, cut when it's long.
pub fn shown_command(command: &str) -> String {
    let command = command.trim();
    let line = command.lines().next().unwrap_or_default();
    let cut: String = line.chars().take(COMMAND_SHOWN).collect();
    match cut.len() < command.len() {
        true => format!("{cut}…"),
        false => cut,
    }
}

/// What the registry did that the user hears about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// Processes nothing waits for used too much memory and were stopped.
    Stopped {
        session: SessionKey,
        command: Option<String>,
        over: Overuse,
    },
    /// These wouldn't end.
    Survived { survivors: Vec<Survivor> },
}

/// Why the agent's request to stop a process did nothing, or not enough.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StopRefusal {
    #[error("no process {pid} left by this session's commands: it ended, or something else started it")]
    NotOurs { pid: i32 },
    #[error("couldn't stop {}; the user is told", super::names(processes))]
    Survived { processes: Vec<Process> },
}

enum Kind {
    /// The session's pi, and what it started itself: MCP servers, and on the host the agent's commands, which pi starts
    /// in sessions of their own.
    Pi { runtime: SessionRuntime },
    Command {
        text: String,
        after: AfterExit,
        stage: Stage,
    },
}

enum Stage {
    /// Its run waits for it, and hears here when it uses too much memory.
    Running { over: Option<oneshot::Sender<Overuse>> },
    /// It exited and left processes behind.
    Left,
}

struct Entry {
    session: SessionKey,
    kind: Kind,
    tree: Tree,
}

impl Entry {
    fn command(&self) -> Option<String> {
        match &self.kind {
            Kind::Pi { .. } => None,
            Kind::Command { text, .. } => Some(text.clone()),
        }
    }
}

type Reporter = Box<dyn Fn(Report) + std::marker::Send + Sync>;

pub struct Registry {
    entries: Mutex<Entries>,
    survivors: Mutex<Vec<Survivor>>,
    /// Who hears what it did: the daemon, once it runs.
    reporter: OnceLock<Reporter>,
    /// A command started: the next look is due sooner.
    started: Notify,
    send: Send,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            entries: Mutex::default(),
            survivors: Mutex::default(),
            reporter: OnceLock::new(),
            started: Notify::new(),
            send: super::signal,
        }
    }
}

#[derive(Default)]
struct Entries {
    next: u64,
    by_id: BTreeMap<u64, Entry>,
}

impl Registry {
    /// Who hears what the registry did. Called with none of its locks held; only the first call counts.
    pub fn report_to(&self, reporter: impl Fn(Report) + std::marker::Send + Sync + 'static) {
        let _ = self.reporter.set(Box::new(reporter));
    }

    fn report(&self, report: Report) {
        match &report {
            Report::Stopped { .. } => {}
            Report::Survived { survivors } => lock(&self.survivors).extend(survivors.iter().cloned()),
        }
        if let Some(reporter) = self.reporter.get() {
            reporter(report);
        }
    }

    fn add(&self, session: SessionKey, kind: Kind, root: i32, leader: Leader) -> u64 {
        let tree = Tree::new(root, leader);
        let mut entries = lock(&self.entries);
        entries.next += 1;
        let id = entries.next;
        entries.by_id.insert(id, Entry { session, kind, tree });
        id
    }

    fn take(&self, id: u64) -> Option<Entry> {
        lock(&self.entries).by_id.remove(&id)
    }

    /// `session`'s pi, or the fnox that starts it (`leader`), started in its own session, with pid `root`.
    pub fn pi_started(&self, session: SessionKey, root: i32, leader: Leader, runtime: SessionRuntime) {
        self.add(session, Kind::Pi { runtime }, root, leader);
        self.started.notify_one();
    }

    /// Command `text` started for `session` in its own session, with pid `root`.
    pub fn command_started(
        self: &Arc<Self>,
        session: SessionKey,
        text: String,
        root: i32,
        after: AfterExit,
    ) -> Running {
        let (tell, over) = oneshot::channel();
        let stage = Stage::Running { over: Some(tell) };
        let id = self.add(session, Kind::Command { text, after, stage }, root, Leader::Command);
        self.started.notify_one();
        Running {
            registry: self.clone(),
            id: Some(id),
            over: Some(over),
        }
    }

    /// Ends an entry's tree and reports what wouldn't end.
    async fn stop(&self, entry: Entry, ending: Ending) -> Vec<Process> {
        let (session, command) = (entry.session, entry.command());
        let left = entry.tree.stop(ending, self.send).await;
        if !left.is_empty() {
            self.report(Report::Survived {
                survivors: left
                    .iter()
                    .map(|p| Survivor {
                        session,
                        pid: p.pid,
                        started: p.started,
                        name: p.name.clone(),
                        command: command.clone(),
                    })
                    .collect(),
            });
        }
        left
    }

    /// Ends what still runs of the processes a daemon before this one started for `session` with `command`, each by its
    /// pid and when it started, with everything they started.
    pub async fn end_left(&self, session: SessionKey, command: String, processes: &[(i32, u64)]) {
        let kind = Kind::Command {
            text: command,
            after: AfterExit::EndWithSession,
            stage: Stage::Left,
        };
        let tree = Tree::of(processes, &Table::read());
        self.stop(Entry { session, kind, tree }, Ending::Gently).await;
    }

    /// `session`'s pi ended: everything it and its commands started ends too.
    pub async fn end_session(self: &Arc<Self>, session: SessionKey) {
        let ended: Vec<Entry> = {
            let mut entries = lock(&self.entries);
            let ids: Vec<u64> = entries
                .by_id
                .iter()
                .filter(|(_, e)| e.session == session)
                .map(|(id, _)| *id)
                .collect();
            ids.iter().filter_map(|id| entries.by_id.remove(id)).collect()
        };
        let mut stops = tokio::task::JoinSet::new();
        for entry in ended {
            let ending = match &entry.kind {
                Kind::Command {
                    stage: Stage::Running { .. },
                    ..
                } => Ending::Now,
                Kind::Pi { .. } | Kind::Command { stage: Stage::Left, .. } => Ending::Gently,
            };
            let registry = self.clone();
            stops.spawn(async move { registry.stop(entry, ending).await });
        }
        while stops.join_next().await.is_some() {}
    }

    /// Stops the command of `session` that process `pid` belongs to, with everything it started. Returns what ran.
    pub async fn stop_process(&self, session: SessionKey, pid: i32) -> Result<Vec<Process>, StopRefusal> {
        let table = Table::read();
        let entry = {
            let mut entries = lock(&self.entries);
            let id = entries.by_id.iter_mut().find_map(|(id, entry)| match entry.kind {
                Kind::Pi { .. } => None,
                Kind::Command { .. } => {
                    if entry.session != session {
                        return None;
                    }
                    entry.tree.refresh(&table);
                    entry.tree.holds(pid).then_some(*id)
                }
            });
            id.and_then(|id| entries.by_id.remove(&id))
        };
        let entry = entry.ok_or(StopRefusal::NotOurs { pid })?;
        let ran: Vec<Process> = entry.tree.processes().cloned().collect();
        let left = self.stop(entry, Ending::Now).await;
        match left.is_empty() {
            true => Ok(ran),
            false => Err(StopRefusal::Survived { processes: left }),
        }
    }

    /// Waits until the trees are due for the next look.
    pub async fn due(&self) {
        let commands = lock(&self.entries).by_id.values().any(|e| match e.kind {
            Kind::Pi { runtime } => match runtime {
                SessionRuntime::Host => true,
                SessionRuntime::Sandbox => false,
            },
            Kind::Command { .. } => true,
        });
        let wait = match commands || !lock(&self.survivors).is_empty() {
            true => COMMAND_LOOK,
            false => PI_LOOK,
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = self.started.notified() => {}
        }
    }

    /// Follows every tree to the processes running now, and stops what uses more than `limit` bytes: a running command
    /// through its run, which tells the agent; anything else here. In pi's tree each job in a session of its own counts
    /// by itself, and what runs in pi's own session never does.
    pub async fn look(&self, limit: u64) {
        let mut over: Vec<(Entry, Overuse)> = Vec::new();
        {
            let mut entries = lock(&self.entries);
            if entries.by_id.is_empty() {
                return;
            }
            let table = Table::read();
            let mut gone = Vec::new();
            for (id, entry) in &mut entries.by_id {
                entry.tree.refresh(&table);
                match &mut entry.kind {
                    Kind::Pi { runtime } => {
                        let runtime = *runtime;
                        for job in entry.tree.jobs() {
                            if let Some(overuse) = overuse(&job, limit) {
                                let entry = Entry {
                                    session: entry.session,
                                    kind: Kind::Pi { runtime },
                                    tree: job,
                                };
                                over.push((entry, overuse));
                            }
                        }
                    }
                    Kind::Command { stage, .. } => match stage {
                        Stage::Running { over } => {
                            if let Some(overuse) = overuse(&entry.tree, limit)
                                && let Some(tell) = over.take()
                            {
                                let _ = tell.send(overuse);
                            }
                        }
                        Stage::Left if entry.tree.is_empty() => gone.push((*id, None)),
                        Stage::Left => {
                            if let Some(overuse) = overuse(&entry.tree, limit) {
                                gone.push((*id, Some(overuse)));
                            }
                        }
                    },
                }
            }
            for (id, overuse) in gone {
                if let (Some(entry), Some(overuse)) = (entries.by_id.remove(&id), overuse) {
                    over.push((entry, overuse));
                }
            }
        }
        for (entry, overuse) in over {
            let (session, command) = (entry.session, entry.command());
            // What's left is reported as such.
            let _ = self.stop(entry, Ending::Now).await;
            self.report(Report::Stopped {
                session,
                command,
                over: overuse,
            });
        }
    }

    /// The processes a daemon before this one couldn't end.
    pub fn remember(&self, survivors: Vec<Survivor>) {
        lock(&self.survivors).extend(survivors);
    }

    /// `session`'s processes that wouldn't end.
    pub fn survivors(&self, session: SessionKey) -> Vec<Survivor> {
        lock(&self.survivors)
            .iter()
            .filter(|s| s.session == session)
            .cloned()
            .collect()
    }

    /// Tries again to end the processes that wouldn't, and returns those that are gone.
    pub fn retry(&self) -> Vec<Survivor> {
        let mut survivors = lock(&self.survivors);
        if survivors.is_empty() {
            return Vec::new();
        }
        let table = Table::read();
        let (left, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut *survivors)
            .into_iter()
            .partition(|s| table.same(s.pid, s.started).is_some());
        for survivor in &left {
            (self.send)(survivor.pid, nix::sys::signal::Signal::SIGKILL);
        }
        *survivors = left;
        gone
    }
}

fn overuse(tree: &Tree, limit: u64) -> Option<Overuse> {
    let usage = tree.usage(footprint)?;
    (usage.bytes > limit).then_some(Overuse { usage, limit })
}

/// A command the daemon waits for. Dropping it (the agent stopped waiting) stops everything the command started.
pub struct Running {
    registry: Arc<Registry>,
    /// None once its processes were stopped or left behind.
    id: Option<u64>,
    /// None once nothing can come from it: its entry is gone, because the session ended or the agent stopped the command.
    over: Option<oneshot::Receiver<Overuse>>,
}

impl Running {
    /// Resolves when the command's processes use too much memory; the caller then stops it.
    pub async fn over(&mut self) -> Overuse {
        if let Some(over) = &mut self.over {
            match over.await {
                Ok(overuse) => return overuse,
                Err(_) => self.over = None,
            }
        }
        std::future::pending().await
    }

    /// The command's processes that run now.
    pub fn processes(&self) -> Vec<Process> {
        self.id.map(|id| self.left(id)).unwrap_or_default()
    }

    /// Stops everything the command started. Returns what wouldn't end.
    pub async fn stop(self) -> Vec<Process> {
        self.end(Ending::Now).await
    }

    /// Ends everything the command started, `ending` saying how. Returns what wouldn't end.
    pub async fn end(mut self, ending: Ending) -> Vec<Process> {
        let Some(entry) = self.id.take().and_then(|id| self.registry.take(id)) else {
            return Vec::new();
        };
        let registry = self.registry.clone();
        // A task of its own: it finishes, and reports, also when nobody waits any more.
        tokio::spawn(async move { registry.stop(entry, ending).await })
            .await
            .unwrap_or_default()
    }

    /// The command exited by itself. Returns the processes it left running; the daemon keeps following them unless
    /// they're released.
    pub async fn exited(mut self) -> Vec<Process> {
        let Some(id) = self.id.take() else { return Vec::new() };
        if self.left(id).is_empty() {
            self.registry.take(id);
            return Vec::new();
        }
        // Many end on their own right after: a pipeline's last program, Git's maintenance.
        {
            let mut entries = lock(&self.registry.entries);
            if let Some(entry) = entries.by_id.get_mut(&id) {
                match &mut entry.kind {
                    Kind::Command { stage, .. } => *stage = Stage::Left,
                    Kind::Pi { .. } => {}
                }
            }
        }
        tokio::time::sleep(EXIT_SETTLE).await;
        let left = self.left(id);
        let after = lock(&self.registry.entries).by_id.get(&id).map(|e| match &e.kind {
            Kind::Command { after, .. } => *after,
            Kind::Pi { .. } => AfterExit::EndWithSession,
        });
        match after {
            Some(AfterExit::EndWithSession) if !left.is_empty() => {}
            Some(AfterExit::EndWithSession | AfterExit::Release) | None => {
                self.registry.take(id);
            }
        }
        left
    }

    fn left(&self, id: u64) -> Vec<Process> {
        let table = Table::read();
        let mut entries = lock(&self.registry.entries);
        let Some(entry) = entries.by_id.get_mut(&id) else {
            return Vec::new();
        };
        entry.tree.refresh(&table);
        entry.tree.processes().cloned().collect()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let Some(mut entry) = self.id.take().and_then(|id| self.registry.take(id)) else {
            return;
        };
        entry.tree.kill_now();
        // The rest needs waiting: what a process started just before it was killed, and what wouldn't end.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let registry = self.registry.clone();
            runtime.spawn(async move { registry.stop(entry, Ending::Now).await });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processes::tests::{in_own_group, running, start, until_holds};

    const NO_LIMIT: u64 = u64::MAX;

    #[test]
    fn a_warning_names_the_process_its_command_and_the_way_out() {
        let survivor = |command: Option<&str>| Survivor {
            session: 1,
            pid: 48701,
            started: 1,
            name: "swiftpm-testing-helper".into(),
            command: command.map(str::to_string),
        };
        let text = survivor(Some("swift test --filter Probe\nrm x")).warning();
        for part in [
            "swiftpm-testing-helper",
            "`swift test --filter Probe…`",
            "sudo kill -9 48701",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert!(survivor(None).warning().contains("this session's pi started"));
        assert_eq!(shown_command(&"é".repeat(200)).chars().count(), COMMAND_SHOWN + 1);
        assert_eq!(shown_command(" ls "), "ls");
    }

    /// A registry and what it reported.
    fn registry() -> (Arc<Registry>, Arc<Mutex<Vec<Report>>>) {
        let registry = Arc::new(Registry::default());
        let reports: Arc<Mutex<Vec<Report>>> = Arc::default();
        let kept = reports.clone();
        registry.report_to(move |report| lock(&kept).push(report));
        (registry, reports)
    }

    async fn command(
        registry: &Arc<Registry>,
        session: SessionKey,
        text: &str,
        after: AfterExit,
    ) -> (tokio::process::Child, Running, Process) {
        let (child, mut tree) = start(text);
        let root = child.id().unwrap() as i32;
        let running = registry.command_started(session, text.into(), root, after);
        let sleep = until_holds(&mut tree, "sleep").await;
        (child, running, sleep)
    }

    fn hung() -> String {
        format!("{} & wait", in_own_group("sleep 30"))
    }

    async fn ends(process: &Process) -> bool {
        for _ in 0..100 {
            if !running(process) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    #[tokio::test]
    async fn stopping_or_dropping_a_command_ends_what_it_started() {
        let (registry, reports) = registry();
        let (_child, run, sleep) = command(&registry, 1, &hung(), AfterExit::EndWithSession).await;
        assert_eq!(run.stop().await, []);
        assert!(!running(&sleep));

        // A host run too: only one that exits by itself leaves anything.
        let (_child, run, sleep) = command(&registry, 1, &hung(), AfterExit::Release).await;
        drop(run);
        assert!(ends(&sleep).await);
        assert_eq!(*lock(&reports), []);
    }

    /// What a command leaves behind runs until its session's pi ends; another session's doesn't end with it.
    #[tokio::test]
    async fn what_a_command_leaves_ends_with_its_session() {
        let (registry, _) = registry();
        let leaves = format!("{} & sleep 0.3", in_own_group("sleep 30"));
        let (mut child, run, _) = command(&registry, 1, &leaves, AfterExit::EndWithSession).await;
        child.wait().await.unwrap();
        let left = run.exited().await;
        assert_eq!(left.len(), 1, "{left:?}");
        registry.look(NO_LIMIT).await;
        assert!(running(&left[0]), "it keeps running");
        registry.end_session(2).await;
        assert!(running(&left[0]));
        registry.end_session(1).await;
        assert!(!running(&left[0]));
    }

    #[tokio::test]
    async fn what_a_released_command_leaves_stays() {
        let (registry, _) = registry();
        let leaves = format!("{} & sleep 0.3", in_own_group("sleep 30"));
        let (mut child, run, _) = command(&registry, 1, &leaves, AfterExit::Release).await;
        child.wait().await.unwrap();
        let left = run.exited().await;
        assert_eq!(left.len(), 1, "{left:?}");
        registry.end_session(1).await;
        assert!(running(&left[0]));
        crate::processes::signal(left[0].pid, nix::sys::signal::Signal::SIGKILL);
    }

    /// pi's own processes end with it, those that left its process group too.
    #[tokio::test]
    async fn what_pi_started_ends_with_it() {
        let (registry, _) = registry();
        let (_child, mut tree) = start(&hung());
        let sleep = until_holds(&mut tree, "sleep").await;
        registry.pi_started(1, sleep.session, Leader::Command, SessionRuntime::Sandbox);
        registry.end_session(1).await;
        assert!(!running(&sleep));
    }

    #[tokio::test]
    async fn the_agent_stops_only_its_session_s_commands() {
        let (registry, _) = registry();
        let (_child, _run, sleep) = command(&registry, 1, &hung(), AfterExit::EndWithSession).await;
        let not_ours = Err(StopRefusal::NotOurs { pid: sleep.pid });
        assert_eq!(registry.stop_process(2, sleep.pid).await, not_ours);
        assert_eq!(registry.stop_process(1, 1).await, Err(StopRefusal::NotOurs { pid: 1 }));
        assert!(running(&sleep));
        let stopped = registry.stop_process(1, sleep.pid).await.unwrap();
        assert!(stopped.contains(&sleep), "{stopped:?}");
        assert!(!running(&sleep));
        assert_eq!(registry.stop_process(1, sleep.pid).await, not_ours);
    }

    /// Over the limit, a running command's run hears it; what a command left behind is stopped and reported; so is a job
    /// in pi's tree, never pi.
    #[tokio::test]
    async fn too_much_memory_stops_a_command() {
        let (registry, reports) = registry();
        let (_child, mut run, sleep) = command(&registry, 1, &hung(), AfterExit::EndWithSession).await;
        registry.look(NO_LIMIT).await;
        assert!(
            tokio::time::timeout(Duration::from_millis(50), run.over())
                .await
                .is_err()
        );
        registry.look(1).await;
        let over = run.over().await;
        assert!(over.usage.bytes > 1 && over.limit == 1, "{over:?}");
        assert!(running(&sleep), "its run stops it");
        run.stop().await;

        let leaves = format!("{} & sleep 0.3", in_own_group("sleep 30"));
        let (mut child, run, _) = command(&registry, 1, &leaves, AfterExit::EndWithSession).await;
        child.wait().await.unwrap();
        let left = run.exited().await;
        registry.look(1).await;
        assert!(!running(&left[0]));

        let (_pi, mut tree) = start(
            "/usr/bin/perl -MPOSIX -e 'if (fork) { sleep 30; exit } POSIX::setsid(); exec @ARGV' sleep 30 & wait",
        );
        let job = until_holds(&mut tree, "sleep").await;
        let pi = tree
            .processes()
            .find(|p| p.pid == p.session && p.pid != job.pid)
            .unwrap()
            .clone();
        registry.pi_started(7, pi.pid, Leader::Command, SessionRuntime::Host);
        registry.look(1).await;
        assert!(!running(&job));
        assert!(running(&pi));
        registry.end_session(7).await;

        let reports = lock(&reports);
        let told: Vec<_> = reports
            .iter()
            .map(|r| match r {
                Report::Stopped { session, command, .. } => (*session, command.clone()),
                Report::Survived { survivors } => panic!("{survivors:?}"),
            })
            .collect();
        assert_eq!(told, [(1, Some(leaves)), (7, None)]);
    }

    /// What won't end, at a command's stop or with its session, is reported with its command and remembered.
    #[tokio::test]
    async fn what_wont_end_is_reported() {
        let reports: Arc<Mutex<Vec<Report>>> = Arc::default();
        let registry = Arc::new(Registry {
            send: |_, _| {},
            ..Registry::default()
        });
        let kept = reports.clone();
        registry.report_to(move |report| lock(&kept).push(report));
        let (_first, run, sleep) = command(&registry, 1, &hung(), AfterExit::EndWithSession).await;
        let left = run.stop().await;
        assert!(left.contains(&sleep), "{left:?}");
        let (_second, _run, other) = command(&registry, 1, &hung(), AfterExit::EndWithSession).await;
        registry.end_session(1).await;
        let survivors = registry.survivors(1);
        for process in [&sleep, &other] {
            let survivor = survivors.iter().find(|s| s.pid == process.pid).unwrap();
            assert_eq!(survivor.command, Some(hung()));
        }
        assert_eq!(lock(&reports).len(), 2);
        for survivor in survivors {
            crate::processes::signal(survivor.pid, nix::sys::signal::Signal::SIGKILL);
        }
    }

    /// A process that wouldn't end is remembered by its session until it's gone; a reused pid isn't it.
    #[tokio::test]
    async fn a_survivor_is_retried_until_it_is_gone() {
        let (registry, _) = registry();
        let (_child, mut tree) = start("sleep 30 & wait");
        let sleep = until_holds(&mut tree, "sleep").await;
        let survivor = |started| Survivor {
            session: 1,
            pid: sleep.pid,
            started,
            name: "sleep".into(),
            command: None,
        };
        registry.remember(vec![survivor(sleep.started), survivor(sleep.started - 1)]);
        assert_eq!(registry.survivors(2), []);
        assert_eq!(registry.retry(), [survivor(sleep.started - 1)], "another process's pid");
        assert_eq!(registry.survivors(1), [survivor(sleep.started)]);
        assert!(ends(&sleep).await, "the retry kills it");
        assert_eq!(registry.retry(), [survivor(sleep.started)]);
        assert_eq!(registry.survivors(1), []);
    }
}
