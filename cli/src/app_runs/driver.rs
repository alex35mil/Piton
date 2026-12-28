//! One app run's task: it runs the definition's commands in order, finds out when the app is ready, does what's asked of
//! it, and ends everything it started. It alone changes the run's state (`state.rs`).

use std::{path::PathBuf, sync::Arc, time::Duration};

use tokio::{
    process::Child,
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
};

use super::{
    logs::Logs,
    ready,
    state::{Event, State, Step},
};
use crate::{
    agent::{
        PiShell, Runtime,
        run::{EXIT_GRACE, Owner, RunSpec, Spawn, Started, exit_code, pump, start},
    },
    config::tables::app_runs::{AppRunDefinition, Ready},
    launch::Env,
    processes::{Ending, Process, Registry, Running},
    session::{Holds, SessionKey, now_ms},
};

/// How long `stop` may take: a session's end, a worker's deletion, and the daemon's shutdown wait for it.
const STOP_LIMIT: Duration = Duration::from_secs(20);
/// How often a ready app's processes are read again, for a daemon that finds them after a crash.
const LOOK: Duration = Duration::from_secs(10);

/// Where a run's commands run, from its session: the same for all of them.
#[derive(Clone)]
pub struct Place {
    pub runtime: Runtime,
    pub shell: PiShell,
    /// The session's launch environment, without what reaches `agent.sock`.
    pub env: Env,
    /// The run's connections that wait for the user at the network gate: a step's time doesn't pass meanwhile.
    pub holds: Holds,
}

/// Takes a run's processes as they are now, each by its pid and when it started.
pub type KeepProcesses = Box<dyn Fn(&[(i32, u64)]) + Send + Sync>;

/// What the task works from.
pub struct Job {
    pub session: SessionKey,
    pub name: String,
    pub definition: AppRunDefinition,
    pub checkout: PathBuf,
    pub place: Place,
    /// `PITON_SEED`, `PITON_APP_RUN`, and the ports.
    pub variables: Env,
    pub address: Option<String>,
    pub helper: PathBuf,
    pub processes: Arc<Registry>,
    pub logs: Arc<Logs>,
    /// Keeps the processes that run now, for a daemon that finds them after a crash.
    pub keep: KeepProcesses,
}

/// The run's state, and since when (Unix ms).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Now {
    pub state: State,
    pub since: u64,
}

impl Now {
    pub fn new(state: State) -> Self {
        Self { state, since: now_ms() }
    }
}

/// What's asked of a run.
pub enum Ask {
    Stop,
    /// `taken`: whether it begins now. `done`: how the command ended; the app keeps running whichever it is.
    Reload {
        taken: oneshot::Sender<Result<(), Refused>>,
        done: oneshot::Sender<Result<(), String>>,
    },
    Reset {
        taken: oneshot::Sender<Result<(), Refused>>,
    },
}

/// Why a run doesn't do what's asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("the app run is busy: wait until it's ready")]
    Busy,
    #[error("this app run has no `reload` command: the app takes changes by itself, or needs a reset or a new start")]
    NoReload,
    #[error("the app run ended: start it again")]
    Over,
}

/// How a run ends.
enum End {
    Stopped,
    Failed {
        step: Step,
        reason: String,
    },
    /// The process its `start` keeps ended by itself, whatever else was going on.
    AppExited {
        code: i32,
    },
}

fn failed(step: Step, reason: impl Into<String>) -> End {
    End::Failed {
        step,
        reason: reason.into(),
    }
}

/// The app once it's ready: the process its `start` keeps, or none when `start` finished, and while there's no app.
struct App(Option<Child>);

impl App {
    /// Resolves with its exit code when it ends by itself; never for one whose `start` finished.
    async fn exited(&mut self) -> i32 {
        match &mut self.0 {
            Some(child) => child.wait().await.map_or(1, exit_code),
            None => std::future::pending().await,
        }
    }
}

/// The tasks that move what a command prints to the logs. They go on when nobody waits for them.
type Output = [JoinHandle<()>; 2];

/// Runs `job` until it's stopped or fails, and ends everything it started.
pub async fn drive(job: Job, mut asks: mpsc::UnboundedReceiver<Ask>, now: watch::Sender<Now>) {
    let mut driver = Driver {
        job,
        now,
        app: App(None),
        held: Vec::new(),
    };
    let (step, reason) = match driver.live(&mut asks).await {
        End::Stopped => {
            driver.apply(Event::Stop);
            driver.clean().await;
            driver.apply(Event::Ended);
            return;
        }
        End::Failed { step, reason } => (step, reason),
        End::AppExited { code } => (Step::Start, format!("the app ended by itself with exit code {code}")),
    };
    driver.job.logs.note(&format!("{step} failed: {reason}"));
    // The state says so once nothing runs any more: only then can another run take its place.
    driver.clean().await;
    driver.apply(Event::Failed { step, reason });
}

/// Runs only the definition's `stop`, for a run another daemon left behind.
pub async fn stop_left(job: Job) {
    let mut driver = Driver {
        job,
        now: watch::Sender::new(Now::new(State::Stopping)),
        app: App(None),
        held: Vec::new(),
    };
    driver.clean().await;
}

struct Driver {
    job: Job,
    now: watch::Sender<Now>,
    app: App,
    /// Every command started and what it left running: they end with the app, not with their command.
    held: Vec<Running>,
}

impl Driver {
    fn apply(&self, event: Event) {
        let Job { session, name, .. } = &self.job;
        let next = self.now.borrow().state.next(event);
        match next {
            Ok(state) => {
                crate::log!("session {session}: app run {name}: {state:?}");
                self.now.send_replace(Now::new(state));
            }
            // A bug here, never something a user does.
            Err(invalid) => crate::log!("session {session}: app run {name}: {invalid}"),
        }
    }

    async fn live(&mut self, asks: &mut mpsc::UnboundedReceiver<Ask>) -> End {
        match self.begin(asks).await {
            Err(end) => end,
            Ok(()) => loop {
                match self.ready(asks).await {
                    Ok(()) => {}
                    Err(end) => return end,
                }
            },
        }
    }

    /// From nothing to a ready app.
    async fn begin(&mut self, asks: &mut mpsc::UnboundedReceiver<Ask>) -> Result<(), End> {
        if let Some(prepare) = self.job.definition.prepare.clone() {
            self.step(Step::Prepare, &prepare, asks).await?;
        }
        self.apply(Event::Done);
        self.seed_and_start(asks).await
    }

    async fn seed_and_start(&mut self, asks: &mut mpsc::UnboundedReceiver<Ask>) -> Result<(), End> {
        if let Some(seed) = self.job.definition.seed.clone() {
            self.step(Step::Seed, &seed, asks).await?;
        }
        self.apply(Event::Done);
        self.app = self.start_app(asks).await?;
        self.keep_processes();
        self.apply(Event::Done);
        Ok(())
    }

    /// Waits on a ready app: does one thing that's asked, or ends.
    async fn ready(&mut self, asks: &mut mpsc::UnboundedReceiver<Ask>) -> Result<(), End> {
        let ask = tokio::select! {
            ask = asks.recv() => ask,
            code = self.app.exited() => return Err(End::AppExited { code }),
            over = over_memory(&mut self.held) => return Err(failed(Step::Start, over)),
            () = tokio::time::sleep(LOOK) => {
                self.keep_processes();
                return Ok(());
            }
        };
        match ask {
            None | Some(Ask::Stop) => Err(End::Stopped),
            Some(Ask::Reload { taken, done }) => {
                let Some(reload) = self.job.definition.reload.clone() else {
                    let _ = taken.send(Err(Refused::NoReload));
                    return Ok(());
                };
                self.apply(Event::Reload);
                let _ = taken.send(Ok(()));
                let reloaded = match self.step(Step::Reload, &reload, asks).await {
                    Ok(()) => self.answering(Step::Reload, asks).await,
                    Err(end) => Err(end),
                };
                match reloaded {
                    Ok(()) => {
                        let _ = done.send(Ok(()));
                    }
                    // The app runs on as it was: code that doesn't compile yet isn't the end of it.
                    Err(End::Failed { reason, .. }) => {
                        self.job.logs.note(&format!("reload failed: {reason}"));
                        let _ = done.send(Err(reason));
                    }
                    // Whoever asked hears from the run's state how it ended.
                    Err(end @ (End::Stopped | End::AppExited { .. })) => return Err(end),
                }
                self.apply(Event::Done);
                Ok(())
            }
            Some(Ask::Reset { taken }) => {
                self.apply(Event::Reset);
                let _ = taken.send(Ok(()));
                match self.job.definition.reset.clone() {
                    Some(reset) => {
                        self.step(Step::Reset, &reset, asks).await?;
                        self.answering(Step::Reset, asks).await?;
                        self.apply(Event::Done);
                    }
                    None => {
                        self.clean().await;
                        self.apply(Event::StartOver);
                        self.seed_and_start(asks).await?;
                    }
                }
                Ok(())
            }
        }
    }

    /// Runs one of the definition's commands to its end.
    async fn step(&mut self, step: Step, command: &str, asks: &mut mpsc::UnboundedReceiver<Ask>) -> Result<(), End> {
        let (mut child, output) = self.spawn(step, command)?;
        let limit = self.job.definition.timeout.get();
        let holds = self.job.place.holds.clone();
        let code = tokio::select! {
            code = finished(&mut child, output) => code,
            code = self.app.exited() => return Err(End::AppExited { code }),
            () = stop_asked(asks) => return Err(End::Stopped),
            over = over_memory(&mut self.held) => return Err(failed(step, over)),
            () = holds.unheld_for(limit) => return Err(failed(step, self.too_long())),
        };
        match code {
            0 => Ok(()),
            code => Err(failed(step, format!("its command ended with exit code {code}"))),
        }
    }

    /// Runs `start` until the app is ready.
    async fn start_app(&mut self, asks: &mut mpsc::UnboundedReceiver<Ask>) -> Result<App, End> {
        let start = self.job.definition.start.clone();
        let is_ready: std::pin::Pin<Box<dyn Future<Output = ()> + Send>> = match self.job.definition.ready.clone() {
            Ready::Exit => {
                self.step(Step::Start, &start, asks).await?;
                return Ok(App(None));
            }
            Ready::Url => {
                let address = self.job.address.clone().unwrap_or_default();
                Box::pin(async move { ready::answers(&address).await })
            }
            Ready::Output(text) => {
                let (logs, mark) = (self.job.logs.clone(), self.job.logs.mark());
                Box::pin(async move { logs.until(mark, &text).await })
            }
        };
        let (mut child, output) = self.spawn(Step::Start, &start)?;
        let limit = self.job.definition.timeout.get();
        let holds = self.job.place.holds.clone();
        let too_long = holds.unheld_for(limit);
        tokio::pin!(is_ready, too_long);
        // `start` may finish once it started a server of its own: then only its address or output tells.
        let mut finished_already = false;
        {
            let ended = finished(&mut child, output);
            tokio::pin!(ended);
            loop {
                tokio::select! {
                    biased;
                    () = &mut is_ready => break,
                    code = &mut ended, if !finished_already => match code {
                        0 => finished_already = true,
                        code => {
                            return Err(failed(
                                Step::Start,
                                format!("the app ended with exit code {code} before it was ready"),
                            ));
                        }
                    },
                    () = stop_asked(asks) => return Err(End::Stopped),
                    over = over_memory(&mut self.held) => return Err(failed(Step::Start, over)),
                    () = &mut too_long => return Err(failed(Step::Start, self.too_long())),
                }
            }
        }
        Ok(App((!finished_already).then_some(child)))
    }

    /// After a command that touched the running app: waits until its address answers again, when it has one.
    async fn answering(&mut self, step: Step, asks: &mut mpsc::UnboundedReceiver<Ask>) -> Result<(), End> {
        let address = match self.job.definition.ready {
            Ready::Url => self.job.address.clone().unwrap_or_default(),
            Ready::Exit | Ready::Output(_) => return Ok(()),
        };
        tokio::select! {
            // First: a server that ended may have left another one's answer at its address.
            biased;
            code = self.app.exited() => Err(End::AppExited { code }),
            () = ready::answers(&address) => Ok(()),
            () = stop_asked(asks) => Err(End::Stopped),
            () = tokio::time::sleep(self.job.definition.timeout.get()) => Err(failed(step, self.too_long())),
        }
    }

    fn too_long(&self) -> String {
        format!(
            "it took longer than {} (the run's `timeout`)",
            self.job.definition.timeout
        )
    }

    /// Starts `command`, its output going to the logs. What it starts is held until the run ends.
    fn spawn(&mut self, step: Step, command: &str) -> Result<(Child, Output), End> {
        self.job.logs.note(&format!("{step}: {command}"));
        let started = self.start(command).map_err(|reason| failed(step, reason))?;
        let (child, output) = self.hold(started);
        self.keep_processes();
        Ok((child, output))
    }

    fn start(&self, command: &str) -> Result<Started, String> {
        let job = &self.job;
        let mut env = job.place.env.clone();
        env.extend(job.variables.clone());
        start(&RunSpec {
            helper: &job.helper,
            runtime: &job.place.runtime,
            spawn: &Spawn::Shell {
                shell: job.place.shell.shell.clone(),
                command: job.place.shell.command(command),
            },
            cwd: &job.checkout,
            env: &env,
            timeout: None,
            // Its commands ask the daemon nothing.
            call: None,
            owner: Owner {
                processes: &job.processes,
                session: job.session,
                command,
            },
        })
    }

    fn hold(&mut self, started: Started) -> (Child, Output) {
        let Started {
            child,
            running,
            mut stdout,
            mut stderr,
        } = started;
        let logs = self.job.logs.clone();
        let out = tokio::spawn(async move { pump(&mut stdout, |chunk| logs.push(chunk)).await });
        let logs = self.job.logs.clone();
        let err = tokio::spawn(async move { pump(&mut stderr, |chunk| logs.push(chunk)).await });
        self.held.push(running);
        let output = [out, err];
        (child, output)
    }

    fn keep_processes(&self) {
        let processes: Vec<(i32, u64)> = self
            .held
            .iter()
            .flat_map(Running::processes)
            .map(|Process { pid, started, .. }| (pid, started))
            .collect();
        (self.job.keep)(&processes);
    }

    /// Runs `stop`, then ends every process the run started.
    async fn clean(&mut self) {
        // Its end is wanted from here on. Kept until everything ended: dropping it kills the app, before `stop` had its turn.
        let _app = std::mem::replace(&mut self.app, App(None));
        if let Some(stop) = self.job.definition.stop.clone() {
            self.job.logs.note(&format!("stop: {stop}"));
            match self.start(&stop) {
                Ok(started) => {
                    let (mut child, output) = self.hold(started);
                    match tokio::time::timeout(STOP_LIMIT, finished(&mut child, output)).await {
                        Ok(0) => {}
                        Ok(code) => self.job.logs.note(&format!("stop ended with exit code {code}")),
                        Err(_) => self
                            .job
                            .logs
                            .note(&format!("stop took longer than {} s", STOP_LIMIT.as_secs())),
                    }
                }
                Err(reason) => self.job.logs.note(&format!("stop didn't run: {reason}")),
            }
        }
        let mut ends = JoinSet::new();
        for running in self.held.drain(..) {
            ends.spawn(running.end(Ending::Gently));
        }
        while ends.join_next().await.is_some() {}
    }
}

/// `child`'s exit code, once what it printed is in the logs. A background job that holds the pipes doesn't hold it up; its
/// output keeps coming.
async fn finished(child: &mut Child, output: Output) -> i32 {
    let code = child.wait().await.map_or(1, exit_code);
    let _ = tokio::time::timeout(EXIT_GRACE, futures_util::future::join_all(output)).await;
    code
}

/// Resolves when the run is asked to stop, or nobody can ask it anything any more; whatever else is asked is refused.
async fn stop_asked(asks: &mut mpsc::UnboundedReceiver<Ask>) {
    loop {
        match asks.recv().await {
            None | Some(Ask::Stop) => return,
            Some(Ask::Reload { taken, .. } | Ask::Reset { taken }) => {
                let _ = taken.send(Err(Refused::Busy));
            }
        }
    }
}

/// Resolves with what to say when one of the commands' processes use too much memory.
async fn over_memory(held: &mut [Running]) -> String {
    let waits: Vec<_> = held.iter_mut().map(|running| Box::pin(running.over())).collect();
    match waits.is_empty() {
        true => std::future::pending().await,
        false => futures_util::future::select_all(waits).await.0.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, sync::Mutex};

    use super::*;

    /// The processes kept for a run, as its `Job` hands them on.
    type Kept = Arc<Mutex<Vec<(i32, u64)>>>;
    use crate::{
        agent::Why, app_runs::state::Phase, config::tables::app_runs::tests::definition, processes::table::Table,
        session::lock,
    };

    /// A run of the definition `text` in `dir`, on the host's own shell, driven as the daemon does.
    struct Run {
        asks: mpsc::UnboundedSender<Ask>,
        now: watch::Receiver<Now>,
        logs: Arc<Logs>,
        kept: Kept,
    }

    fn job(text: &str, dir: &std::path::Path, ports: &BTreeMap<String, u16>) -> (Job, Kept) {
        let definition = definition(text).unwrap();
        let mut variables: Env = [
            ("PITON_SEED".to_string(), dir.join("seed").display().to_string()),
            ("PITON_APP_RUN".to_string(), "web_1".to_string()),
        ]
        .into();
        variables.extend(ports.iter().map(|(name, port)| (name.clone(), port.to_string())));
        let kept = Kept::default();
        let keep = kept.clone();
        let job = Job {
            session: 1,
            name: "web".into(),
            address: definition.address(ports),
            definition,
            checkout: dir.to_path_buf(),
            place: Place {
                runtime: Runtime::Host { by: Why::Approval },
                shell: PiShell {
                    shell: "/bin/bash".into(),
                    prefix: None,
                },
                env: [("PATH".to_string(), "/usr/bin:/bin".to_string())].into(),
                holds: Holds::default(),
            },
            variables,
            helper: "/nowhere".into(),
            processes: Arc::default(),
            logs: Arc::default(),
            keep: Box::new(move |processes| *lock(&keep) = processes.to_vec()),
        };
        (job, kept)
    }

    fn run(text: &str, dir: &std::path::Path, ports: &BTreeMap<String, u16>) -> Run {
        let (job, kept) = job(text, dir, ports);
        let logs = job.logs.clone();
        let (asks, asked) = mpsc::unbounded_channel();
        let (sender, now) = watch::channel(Now::new(State::Preparing));
        tokio::spawn(drive(job, asked, sender));
        Run { asks, now, logs, kept }
    }

    impl Run {
        async fn until(&mut self, wanted: impl Fn(&State) -> bool) -> State {
            let mut now = self.now.clone();
            let found = tokio::time::timeout(Duration::from_secs(20), now.wait_for(|now| wanted(&now.state))).await;
            match found {
                Ok(now) => now.unwrap().state.clone(),
                Err(_) => panic!("still {:?}\n{}", self.now.borrow().state, self.logs.tail(50)),
            }
        }

        async fn settled(&mut self) -> State {
            self.until(|state| state.phase() != Phase::Busy).await
        }

        async fn stop(&mut self) {
            self.asks.send(Ask::Stop).unwrap();
            assert_eq!(self.until(|state| state.phase() == Phase::Over).await, State::Stopped);
        }

        async fn reset(&mut self) -> Result<(), Refused> {
            let (taken, answer) = oneshot::channel();
            self.asks.send(Ask::Reset { taken }).unwrap();
            answer.await.unwrap()
        }

        fn alive(&self) -> Vec<(i32, u64)> {
            let table = Table::read();
            lock(&self.kept)
                .iter()
                .copied()
                .filter(|(pid, started)| table.same(*pid, *started).is_some())
                .collect()
        }
    }

    fn read(dir: &std::path::Path, name: &str) -> String {
        std::fs::read_to_string(dir.join(name)).unwrap_or_default()
    }

    /// The commands run in order with the run's variables, and nothing is left once it's stopped.
    #[tokio::test]
    async fn an_app_that_prints_when_it_s_ready() {
        let dir = tempfile::tempdir().unwrap();
        let mut run = run(
            "[web]\nprepare = 'echo prepare >> order'\nseed = 'echo \"seed $PITON_SEED\" >> order'\n\
             start = 'echo \"start $PITON_APP_RUN\" >> order; echo Listening; sleep 60 & wait'\n\
             ready = { output = 'Listening' }\nstop = 'echo stop >> order'\n",
            dir.path(),
            &BTreeMap::new(),
        );
        assert_eq!(run.settled().await, State::Ready);
        assert!(
            run.alive().len() >= 2,
            "the shell and its sleep are followed: {:?}",
            lock(&run.kept)
        );
        run.stop().await;
        assert_eq!(run.alive(), [], "everything it started ended");
        let seed = dir.path().join("seed");
        assert_eq!(
            read(dir.path(), "order"),
            format!("prepare\nseed {}\nstart web_1\nstop\n", seed.display())
        );
    }

    /// Ready once its address answers; a crash later fails it, with why.
    #[tokio::test]
    async fn an_app_with_an_address() {
        let dir = tempfile::tempdir().unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut run = run(
            "[web]\nstart = 'sleep 0.3; exec /usr/bin/perl -MIO::Socket::INET -e \"\\$s = IO::Socket::INET->new(LocalAddr \
             => q(127.0.0.1), LocalPort => \\$ENV{PORT}, Listen => 5, ReuseAddr => 1); while (\\$c = \\$s->accept) { \
             sysread(\\$c, \\$b, 1000); print \\$c qq(HTTP/1.0 200 OK\\r\\n\\r\\n); close \\$c; exit 3 if \\$b =~ /quit/ }\"'\n\
             ports = ['PORT']\nurl = 'http://localhost:$PORT/'\n",
            dir.path(),
            &BTreeMap::from([("PORT".to_string(), port)]),
        );
        assert_eq!(run.settled().await, State::Ready, "{}", run.logs.tail(20));
        ready::answers(&format!("http://localhost:{port}/quit")).await;
        let State::Failed { step, reason } = run.until(|state| state.phase() == Phase::Over).await else {
            panic!("it ended by itself");
        };
        assert_eq!(step, Step::Start);
        assert!(reason.contains("exit code 3"), "{reason}");
    }

    /// `start` finishes and what it launched is `stop`'s; a reset without a command stops, seeds, and starts again.
    #[tokio::test]
    async fn an_app_its_start_launches() {
        let dir = tempfile::tempdir().unwrap();
        let mut run = run(
            "[web]\nprepare = 'echo prepare >> order'\nseed = 'echo seed >> order'\nstart = 'echo start >> order'\n\
             stop = 'echo stop >> order'\n",
            dir.path(),
            &BTreeMap::new(),
        );
        assert_eq!(run.settled().await, State::Ready);
        run.reset().await.unwrap();
        assert_eq!(run.settled().await, State::Ready);
        run.stop().await;
        assert_eq!(
            read(dir.path(), "order"),
            "prepare\nseed\nstart\nstop\nseed\nstart\nstop\n"
        );
    }

    /// A step that fails ends the run with its reason, its output, and its `stop`.
    #[tokio::test]
    async fn a_step_that_fails() {
        let dir = tempfile::tempdir().unwrap();
        let mut run = run(
            "[web]\nseed = 'sleep 60 & echo no such table >&2; exit 7'\nstart = 'touch started'\nstop = 'touch stopped'\n",
            dir.path(),
            &BTreeMap::new(),
        );
        let State::Failed { step, reason } = run.settled().await else {
            panic!("the seed failed");
        };
        assert_eq!(step, Step::Seed);
        assert!(reason.contains("exit code 7"), "{reason}");
        assert!(run.logs.tail(10).contains("no such table"), "{}", run.logs.tail(10));
        assert!(dir.path().join("stopped").exists() && !dir.path().join("started").exists());
        assert_eq!(run.alive(), []);
    }

    /// A stop ends the step it's in; a reset meanwhile is refused.
    #[tokio::test]
    async fn a_stop_while_it_prepares() {
        let dir = tempfile::tempdir().unwrap();
        let mut run = run(
            "[web]\nprepare = 'sleep 60'\nstart = 'x'\nstop = 'true'\n",
            dir.path(),
            &BTreeMap::new(),
        );
        let start = run.logs.mark();
        run.logs.until(start, "prepare").await;
        assert_eq!(run.reset().await, Err(Refused::Busy));
        run.stop().await;
        assert_eq!(run.alive(), []);
    }

    /// A step has the run's `timeout`.
    #[tokio::test]
    async fn a_step_that_takes_too_long() {
        let dir = tempfile::tempdir().unwrap();
        let mut run = run(
            "[web]\nstart = 'sleep 60'\nready = { output = 'never' }\ntimeout = '300ms'\n",
            dir.path(),
            &BTreeMap::new(),
        );
        let State::Failed { reason, .. } = run.settled().await else {
            panic!("it never got ready");
        };
        assert!(reason.contains("300ms"), "{reason}");
        assert_eq!(run.alive(), []);
    }

    /// `stop` has its turn while the app still runs, for a stop and for a reset without a command.
    #[tokio::test]
    async fn stop_runs_before_the_app_is_ended() {
        let dir = tempfile::tempdir().unwrap();
        let mut run = run(
            "[web]\nstart = 'echo $$ > pid; echo up; while :; do sleep 0.05; done'\nready = { output = 'up' }\n\
             stop = 'sleep 0.2; if kill -0 $(cat pid); then echo alive >> seen; else echo gone >> seen; fi'\n",
            dir.path(),
            &BTreeMap::new(),
        );
        assert_eq!(run.settled().await, State::Ready);
        run.reset().await.unwrap();
        assert_eq!(run.settled().await, State::Ready);
        run.stop().await;
        assert_eq!(read(dir.path(), "seen"), "alive\nalive\n");
        assert_eq!(run.alive(), []);
    }

    /// An app that ends while it's reloaded or reset fails the run at once, not after the step's `timeout`: here `reload`
    /// and `reset` end the app and go on.
    #[tokio::test]
    async fn an_app_that_ends_during_a_step() {
        for step in [Step::Reload, Step::Reset] {
            let dir = tempfile::tempdir().unwrap();
            let text = format!(
                "[web]\nstart = 'echo $$ > pid; echo up; trap \"exit 3\" TERM; while :; do sleep 0.05; done'\n\
                 ready = {{ output = 'up' }}\n{step} = 'kill $(cat pid); sleep 60'\n"
            );
            let mut run = run(&text, dir.path(), &BTreeMap::new());
            assert_eq!(run.settled().await, State::Ready);
            let (taken, _begins) = oneshot::channel();
            let (done, ended) = oneshot::channel();
            let ask = match step {
                Step::Reload => Ask::Reload { taken, done },
                Step::Prepare | Step::Seed | Step::Start | Step::Reset => {
                    drop(done);
                    Ask::Reset { taken }
                }
            };
            run.asks.send(ask).unwrap();
            let State::Failed { reason, .. } = run.until(|state| state.phase() == Phase::Over).await else {
                panic!("the app ended");
            };
            assert!(reason.contains("exit code 3"), "{step}: {reason}");
            assert!(ended.await.is_err(), "never said to run on");
            assert_eq!(run.alive(), []);
        }
    }

    /// A failed reload leaves the app running; without a command it's refused.
    #[tokio::test]
    async fn a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let start = "start = 'echo up; sleep 60'\nready = { output = 'up' }\n";
        let reload = |run: &Run| {
            let (taken, begins) = oneshot::channel();
            let (done, ended) = oneshot::channel();
            run.asks.send(Ask::Reload { taken, done }).unwrap();
            (begins, ended)
        };
        let mut with = run(
            &format!("[web]\n{start}reload = 'test -e ok'\n"),
            dir.path(),
            &BTreeMap::new(),
        );
        assert_eq!(with.settled().await, State::Ready);
        let (begins, ended) = reload(&with);
        assert_eq!(begins.await.unwrap(), Ok(()));
        assert!(ended.await.unwrap().is_err());
        assert_eq!(with.settled().await, State::Ready);
        std::fs::write(dir.path().join("ok"), "").unwrap();
        assert_eq!(reload(&with).1.await.unwrap(), Ok(()));
        with.settled().await;
        with.stop().await;

        let mut without = run(&format!("[web]\n{start}"), dir.path(), &BTreeMap::new());
        assert_eq!(without.settled().await, State::Ready);
        assert_eq!(reload(&without).0.await.unwrap(), Err(Refused::NoReload));
        without.stop().await;
    }
}
