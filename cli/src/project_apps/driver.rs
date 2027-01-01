//! One project app's task: it runs the definition's commands in order, finds out when the app is ready, does what's asked of
//! it, and ends everything it started. It alone changes the run's state (`state.rs`).

use std::{path::PathBuf, sync::Arc, time::Duration};

use tokio::{
    process::{Child, ChildStdout},
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
};

use super::{
    Starts,
    logs::Logs,
    ready,
    state::{Event, State, Step},
    xcode::{Over, Reloader, Said, ShownUpdate},
};
use crate::{
    agent::{
        PiShell, Runtime,
        run::{EXIT_GRACE, Owner, RunPlace, RunSpec, Spawn, Started, exit_code, pump, start, start_with_input},
    },
    config::tables::project_apps::{Launch, ProjectAppDefinition, Ready},
    launch::{Env, basis::Basis},
    processes::{Ending, Process, Registry, Running},
    session::{Holds, SessionKey, now_ms},
    xcode_app::{self, Update, XcodeApp},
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
    pub definition: ProjectAppDefinition,
    pub checkout: PathBuf,
    /// The checkout as it was found: every command of the run is for that one, however long after.
    pub basis: Arc<Basis>,
    /// Asked right before each command but `stop`.
    pub starts: Arc<Starts>,
    pub place: Place,
    /// `PITON_SEED`, `PITON_APP`, and the ports.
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
    /// What last became of changed code, for an app Piton keeps up to date.
    pub update: Option<ShownUpdate>,
}

impl Now {
    pub fn new(state: State) -> Self {
        Self {
            state,
            since: now_ms(),
            update: None,
        }
    }
}

/// What's asked of a run.
pub enum Ask {
    Stop,
    /// `taken`: whether it begins now. `done`: how it ended; the app keeps running whichever it is.
    Reload {
        taken: oneshot::Sender<Result<(), Refused>>,
        done: oneshot::Sender<Reloaded>,
    },
    Reset {
        taken: oneshot::Sender<Result<(), Refused>>,
    },
    /// Bring an app Piton opened to the front.
    Front,
}

/// How a reload ended: what became of the change when Piton's reloader did it, or why the app runs on as it was.
pub type Reloaded = Result<Option<Update>, String>;

/// Why a run doesn't do what's asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("the app is busy: wait until it's ready")]
    Busy,
    #[error("this app has no `reload` command: it takes changes by itself, or needs a reset or a new start")]
    NoReload,
    #[error("the app ended: start it again")]
    Over,
}

/// How a run ends.
enum End {
    Stopped,
    Failed {
        step: Step,
        reason: String,
    },
    /// The app ended by itself, whatever else was going on.
    AppExited {
        reason: String,
    },
}

impl From<Over> for End {
    fn from(over: Over) -> Self {
        match over {
            // As good as the user's Stop.
            Over::Quit => End::Stopped,
            Over::Failed(reason) => End::AppExited { reason },
        }
    }
}

fn failed(step: Step, reason: impl Into<String>) -> End {
    End::Failed {
        step,
        reason: reason.into(),
    }
}

/// The app once it's ready.
enum App {
    /// There's none, or its `start` finished: Piton doesn't see what that launched.
    Unseen,
    /// The process its `start` keeps.
    Kept(Child),
    /// Piton's reloader has it.
    Xcode(Reloader),
}

impl App {
    /// Resolves with what's heard of it; never for one that isn't seen.
    async fn said(&mut self) -> Said {
        match self {
            App::Unseen => std::future::pending().await,
            App::Kept(child) => {
                let code = child.wait().await.map_or(1, exit_code);
                Said::Over(Over::Failed(format!("the app ended by itself with exit code {code}")))
            }
            App::Xcode(reloader) => reloader.next().await,
        }
    }

    /// Resolves when it ends by itself.
    async fn exited(&mut self) -> End {
        loop {
            match self.said().await {
                Said::Over(over) => return over.into(),
                Said::Ready | Said::Building | Said::Updated { .. } => {}
            }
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
        app: App::Unseen,
        left: Left::Nothing,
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
        End::AppExited { reason } => (Step::Start, reason),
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
        app: App::Unseen,
        left: Left::ToStop,
        held: Vec::new(),
    };
    driver.clean().await;
}

/// What's there for the definition's `stop`.
enum Left {
    /// No command of the run began, or none since `stop` ran.
    Nothing,
    ToStop,
}

struct Driver {
    job: Job,
    now: watch::Sender<Now>,
    app: App,
    left: Left,
    /// Every command started and what it left running: they end with the app, not with their command.
    held: Vec<Running>,
}

impl Driver {
    fn apply(&self, event: Event) {
        let Job { session, name, .. } = &self.job;
        let next = self.now.borrow().state.next(event);
        match next {
            Ok(state) => {
                crate::log!("session {session}: project app {name}: {state:?}");
                self.now.send_modify(|now| (now.state, now.since) = (state, now_ms()));
            }
            // A bug here, never something a user does.
            Err(invalid) => crate::log!("session {session}: project app {name}: {invalid}"),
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
        self.now.send_modify(|now| now.update = None);
        self.app = self.start_app(asks).await?;
        self.keep_processes();
        self.apply(Event::Done);
        Ok(())
    }

    /// Waits on a ready app: does one thing that's asked, or ends.
    async fn ready(&mut self, asks: &mut mpsc::UnboundedReceiver<Ask>) -> Result<(), End> {
        let ask = tokio::select! {
            ask = asks.recv() => ask,
            said = self.app.said() => {
                match said {
                    Said::Ready => {}
                    Said::Building => {
                        self.apply(Event::Reload);
                        self.updated(false, asks).await?;
                        self.apply(Event::Done);
                    }
                    Said::Updated { update, .. } => self.show(&update),
                    Said::Over(over) => return Err(over.into()),
                }
                return Ok(());
            }
            over = over_memory(&mut self.held) => return Err(failed(Step::Start, over)),
            () = tokio::time::sleep(LOOK) => {
                self.keep_processes();
                return Ok(());
            }
        };
        match ask {
            None | Some(Ask::Stop) => Err(End::Stopped),
            Some(Ask::Front) => {
                if let App::Xcode(reloader) = &mut self.app {
                    reloader.ask(xcode_app::Ask::Open).await;
                }
                Ok(())
            }
            Some(Ask::Reload { taken, done }) => {
                let reload = match &self.job.definition.launch {
                    Launch::Command { reload, .. } => reload.clone(),
                    Launch::Xcode(_) => {
                        self.apply(Event::Reload);
                        let _ = taken.send(Ok(()));
                        if let App::Xcode(reloader) = &mut self.app {
                            reloader.ask(xcode_app::Ask::Reload).await;
                        }
                        let _ = done.send(match self.updated(true, asks).await? {
                            Update::Kept { because } => Err(because),
                            update @ (Update::Reloaded { .. } | Update::Relaunched { .. } | Update::Unchanged) => {
                                Ok(Some(update))
                            }
                        });
                        self.apply(Event::Done);
                        return Ok(());
                    }
                };
                let Some(reload) = reload else {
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
                        let _ = done.send(Ok(None));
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

    /// Waits until the reloader is done with a change: one it was asked for, or the one it's building.
    async fn updated(&mut self, wanted: bool, asks: &mut mpsc::UnboundedReceiver<Ask>) -> Result<Update, End> {
        let too_long = tokio::time::sleep(self.job.definition.timeout.get());
        tokio::pin!(too_long);
        loop {
            let said = tokio::select! {
                said = self.app.said() => said,
                () = stop_asked(asks) => return Err(End::Stopped),
                over = over_memory(&mut self.held) => return Err(End::AppExited { reason: over }),
                () = &mut too_long => return Err(End::AppExited { reason: self.too_long() }),
            };
            match said {
                Said::Updated { update, asked } => {
                    self.show(&update);
                    // One it was building when it was asked comes first.
                    if asked || !wanted {
                        return Ok(update);
                    }
                }
                Said::Over(over) => return Err(over.into()),
                Said::Ready | Said::Building => {}
            }
        }
    }

    /// Shows `update` to the user. That the app has it all says nothing new, but that it isn't behind any more.
    fn show(&self, update: &Update) {
        let line = match update {
            Update::Reloaded { views } => format!("hot reloaded {}", views.join(", ")),
            Update::Relaunched { because } => format!("built and opened again: {because}"),
            Update::Kept { because } => format!("the app runs on as it was: {because}"),
            Update::Unchanged => {
                self.now.send_if_modified(|now| {
                    let behind = now.update.take_if(|shown| matches!(shown.update, Update::Kept { .. }));
                    behind.is_some()
                });
                return;
            }
        };
        self.job.logs.note(&line);
        self.now
            .send_modify(|now| now.update = Some(ShownUpdate::now(update.clone())));
    }

    /// Runs one of the definition's commands to its end.
    async fn step(&mut self, step: Step, command: &str, asks: &mut mpsc::UnboundedReceiver<Ask>) -> Result<(), End> {
        let (mut child, output) = self.spawn(step, command)?;
        let limit = self.job.definition.timeout.get();
        let holds = self.job.place.holds.clone();
        let code = tokio::select! {
            code = finished(&mut child, output) => code,
            end = self.app.exited() => return Err(end),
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
        let (start, ready) = match self.job.definition.launch.clone() {
            Launch::Command { start, ready, .. } => (start, ready),
            Launch::Xcode(app) => return self.start_xcode(app, asks).await,
        };
        let is_ready: std::pin::Pin<Box<dyn Future<Output = ()> + Send>> = match ready {
            Ready::Exit => {
                self.step(Step::Start, &start, asks).await?;
                return Ok(App::Unseen);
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
        Ok(match finished_already {
            true => App::Unseen,
            false => App::Kept(child),
        })
    }

    /// Starts the reloader, and waits until it built and opened the app.
    async fn start_xcode(&mut self, app: XcodeApp, asks: &mut mpsc::UnboundedReceiver<Ask>) -> Result<App, End> {
        let mut app = App::Xcode(self.reloader(app)?);
        let limit = self.job.definition.timeout.get();
        let holds = self.job.place.holds.clone();
        let too_long = holds.unheld_for(limit);
        tokio::pin!(too_long);
        let end = loop {
            let said = tokio::select! {
                said = app.said() => said,
                () = stop_asked(asks) => break End::Stopped,
                over = over_memory(&mut self.held) => break failed(Step::Start, over),
                () = &mut too_long => break failed(Step::Start, self.too_long()),
            };
            match said {
                Said::Ready => return Ok(app),
                Said::Over(over) => break over.into(),
                Said::Building | Said::Updated { .. } => {}
            }
        };
        // So it's ended as a running one is, its app first.
        self.app = app;
        Err(end)
    }

    fn reloader(&mut self, app: XcodeApp) -> Result<Reloader, End> {
        let starts = self.job.starts.clone();
        let Some(_allowed) = starts.allowed() else {
            return Err(End::Stopped);
        };
        self.left = Left::ToStop;
        let command = format!("xcode: {app}");
        self.job.logs.note(&command);
        let spec = xcode_app::Spec {
            name: self.job.name.clone(),
            app,
            environment: self.job.variables.clone().into_iter().collect(),
        };
        let wrong = |reason: String| failed(Step::Start, reason);
        let spec = serde_json::to_string(&spec).map_err(|e| wrong(e.to_string()))?;
        let argv = vec![self.job.helper.to_string_lossy().into_owned(), "xcode-app".into()];
        let mut env = self.job.place.env.clone();
        env.insert(xcode_app::SPEC_ENV.into(), spec);
        let spawn = Spawn::Exec {
            argv: argv.try_into().map_err(|e: &str| wrong(e.to_string()))?,
        };
        let started = start_with_input(&self.run_spec(&spawn, &env, &command)).map_err(wrong)?;
        let (child, stdout) = self.hold_reloader(started);
        self.keep_processes();
        Ok(Reloader::new(child, stdout, self.job.logs.clone()))
    }

    fn hold_reloader(&mut self, started: Started) -> (Child, ChildStdout) {
        let Started {
            child,
            running,
            stdout,
            mut stderr,
        } = started;
        let logs = self.job.logs.clone();
        tokio::spawn(async move { pump(&mut stderr, |chunk| logs.push(chunk)).await });
        self.held.push(running);
        (child, stdout)
    }

    /// After a command that touched the running app: waits until its address answers again, when it has one.
    async fn answering(&mut self, step: Step, asks: &mut mpsc::UnboundedReceiver<Ask>) -> Result<(), End> {
        let address = match &self.job.definition.launch {
            Launch::Command { ready: Ready::Url, .. } => self.job.address.clone().unwrap_or_default(),
            Launch::Command {
                ready: Ready::Exit | Ready::Output(_),
                ..
            }
            | Launch::Xcode(_) => return Ok(()),
        };
        tokio::select! {
            // First: a server that ended may have left another one's answer at its address.
            biased;
            end = self.app.exited() => Err(end),
            () = ready::answers(&address) => Ok(()),
            () = stop_asked(asks) => Err(End::Stopped),
            () = tokio::time::sleep(self.job.definition.timeout.get()) => Err(failed(step, self.too_long())),
        }
    }

    fn too_long(&self) -> String {
        format!(
            "it took longer than {} (the app's `timeout`)",
            self.job.definition.timeout
        )
    }

    /// Starts `command`, its output going to the logs. What it starts is held until the run ends.
    fn spawn(&mut self, step: Step, command: &str) -> Result<(Child, Output), End> {
        let starts = self.job.starts.clone();
        let Some(_allowed) = starts.allowed() else {
            return Err(End::Stopped);
        };
        self.left = Left::ToStop;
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
        let spawn = Spawn::Shell {
            shell: job.place.shell.shell.clone(),
            command: job.place.shell.command(command),
        };
        start(&self.run_spec(&spawn, &env, command))
    }

    /// `spawn` where the run's commands run, shown to the user as `command`.
    fn run_spec<'a>(&'a self, spawn: &'a Spawn, env: &'a Env, command: &'a str) -> RunSpec<'a> {
        let job = &self.job;
        RunSpec {
            helper: &job.helper,
            runtime: &job.place.runtime,
            spawn,
            cwd: &job.checkout,
            place: RunPlace::Checkout(&job.basis),
            env,
            timeout: None,
            // Its commands ask the daemon nothing.
            call: None,
            owner: Owner {
                processes: &job.processes,
                session: job.session,
                command,
            },
        }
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

    /// Runs `stop` when there's something for it, then ends every process the run started.
    async fn clean(&mut self) {
        // Its end is wanted from here on. Kept until everything ended: dropping it kills the app, before `stop` had its turn.
        let app = std::mem::replace(&mut self.app, App::Unseen);
        let _app = match app {
            App::Xcode(reloader) => {
                if tokio::time::timeout(STOP_LIMIT, reloader.end()).await.is_err() {
                    self.job.logs.note("the app didn't quit in time");
                }
                App::Unseen
            }
            app @ (App::Unseen | App::Kept(_)) => app,
        };
        let stop = match std::mem::replace(&mut self.left, Left::Nothing) {
            Left::Nothing => None,
            Left::ToStop => self.job.definition.stop.clone(),
        };
        if let Some(stop) = stop {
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
            Some(Ask::Front) => {}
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
        agent::Why, config::tables::project_apps::tests::definition, processes::table::Table,
        project_apps::state::Phase, session::lock,
    };

    /// A run of the definition `text` in `dir`, on the host's own shell, driven as the daemon does.
    struct Run {
        asks: mpsc::UnboundedSender<Ask>,
        now: watch::Receiver<Now>,
        logs: Arc<Logs>,
        starts: Arc<Starts>,
        kept: Kept,
    }

    fn job(text: &str, dir: &std::path::Path, ports: &BTreeMap<String, u16>) -> (Job, Kept) {
        let definition = definition(text).unwrap();
        let mut variables: Env = [
            ("PITON_SEED".to_string(), dir.join("seed").display().to_string()),
            ("PITON_APP".to_string(), "web_1".to_string()),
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
            basis: crate::launch::basis::tests::basis(&std::fs::canonicalize(dir).unwrap(), None),
            starts: Arc::default(),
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
        drive_job(job, kept)
    }

    fn drive_job(job: Job, kept: Kept) -> Run {
        let (logs, starts) = (job.logs.clone(), job.starts.clone());
        let (asks, asked) = mpsc::unbounded_channel();
        let (sender, now) = watch::channel(Now::new(State::Preparing));
        tokio::spawn(drive(job, asked, sender));
        Run {
            asks,
            now,
            logs,
            starts,
            kept,
        }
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
             start = 'echo \"start $PITON_APP\" >> order; echo Listening; sleep 60 & wait'\n\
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

    /// Once a run may start nothing more, only its `stop` runs, wherever it was: before its first command, in one, or stopping
    /// the app to start it over, when it hasn't heard yet that it ends.
    #[tokio::test]
    async fn a_run_that_may_start_nothing_more() {
        let text = "[web]\nprepare = 'echo prepare >> order'\nseed = 'echo seed >> order'\nstart = 'echo start >> order'\n\
                    stop = 'echo stop >> order; while [ -e held ]; do sleep 0.05; done'\n";
        let over = |state: &State| state.phase() == Phase::Over;
        let dir = tempfile::tempdir().unwrap();
        let (first, kept) = job(text, dir.path(), &BTreeMap::new());
        first.starts.end();
        let mut run = drive_job(first, kept);
        assert_eq!(run.until(over).await, State::Stopped);
        assert_eq!(read(dir.path(), "order"), "", "there's nothing to stop");

        let dir = tempfile::tempdir().unwrap();
        let slow = text.replace("echo prepare >> order", "echo prepare >> order; sleep 0.5");
        let mut preparing = self::run(&slow, dir.path(), &BTreeMap::new());
        let start = preparing.logs.mark();
        preparing.logs.until(start, "prepare").await;
        preparing.starts.end();
        assert_eq!(preparing.until(over).await, State::Stopped);
        assert_eq!(read(dir.path(), "order"), "prepare\nstop\n");

        let dir = tempfile::tempdir().unwrap();
        let mut resetting = self::run(text, dir.path(), &BTreeMap::new());
        assert_eq!(resetting.settled().await, State::Ready);
        std::fs::write(dir.path().join("held"), "").unwrap();
        let mark = resetting.logs.mark();
        resetting.reset().await.unwrap();
        resetting.logs.until(mark, "stop").await;
        resetting.starts.end();
        std::fs::remove_file(dir.path().join("held")).unwrap();
        assert_eq!(resetting.until(over).await, State::Stopped);
        assert_eq!(read(dir.path(), "order"), "prepare\nseed\nstart\nstop\n");
    }

    /// A run can last for days: no step of it, its `stop` included, works in what has the checkout's place by then.
    #[tokio::test]
    async fn no_step_runs_in_another_checkout() {
        let disk = crate::project::place::tests::Disk::new();
        let app = disk.repository("app");
        let text = "[web]\nseed = 'echo seed >> order'\nstart = 'echo start >> order'\nstop = 'echo stop >> order'\n";
        let mut run = run(text, &app, &BTreeMap::new());
        assert_eq!(run.settled().await, State::Ready);
        std::fs::rename(&app, disk.root.join("away")).unwrap();
        disk.repository("app");
        run.reset().await.unwrap();
        let end = run.until(|state| state.phase() == Phase::Over).await;
        assert!(
            matches!(&end, State::Failed { reason, .. } if reason.contains("another repository")),
            "{end:?}"
        );
        assert!(!app.join("order").exists());
        assert_eq!(read(&disk.root.join("away"), "order"), "seed\nstart\n");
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
        assert_eq!(reload(&with).1.await.unwrap(), Ok(None));
        with.settled().await;
        with.stop().await;

        let mut without = run(&format!("[web]\n{start}"), dir.path(), &BTreeMap::new());
        assert_eq!(without.settled().await, State::Ready);
        assert_eq!(reload(&without).0.await.unwrap(), Err(Refused::NoReload));
        without.stop().await;
    }

    /// A run whose reloader is the shell script `script`, in place of `piton`.
    fn xcode_run(script: &str, dir: &std::path::Path) -> Run {
        use std::os::unix::fs::PermissionsExt;
        let helper = dir.join("piton");
        std::fs::write(&helper, format!("#!/bin/bash\n{script}\n")).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let text = "[web]\nxcode = { project = 'Desk.xcodeproj', scheme = 'Desk' }\nstop = 'echo stop >> order'\n";
        let (job, kept) = job(text, dir, &BTreeMap::new());
        drive_job(Job { helper, ..job }, kept)
    }

    const READY: &str = "echo '{\"kind\":\"ready\"}'";
    /// The app quits once the reloader's input closes.
    const UNTIL_CLOSED: &str = "while read -r ask; do echo \"$ask\" >> order; done; echo quit >> order";

    fn relaunched(because: &str, asked: bool) -> String {
        format!(
            "echo '{{\"kind\":\"updated\",\"update\":{{\"kind\":\"relaunched\",\"because\":\"{because}\"}},\"asked\":{asked}}}'"
        )
    }

    impl Run {
        fn reload(&self) -> (oneshot::Receiver<Result<(), Refused>>, oneshot::Receiver<Reloaded>) {
            let (taken, begins) = oneshot::channel();
            let (done, ended) = oneshot::channel();
            self.asks.send(Ask::Reload { taken, done }).unwrap();
            (begins, ended)
        }

        /// The update shown last, once `wanted` is.
        async fn updated(&self, wanted: impl Fn(&Update) -> bool) -> Now {
            let mut now = self.now.clone();
            let shown = now.wait_for(|now| now.update.as_ref().is_some_and(|shown| wanted(&shown.update)));
            tokio::time::timeout(Duration::from_secs(20), shown)
                .await
                .unwrap()
                .unwrap()
                .clone()
        }
    }

    /// What the reloader does by itself is shown; a build is a state of its own. The app quits before `stop` runs.
    #[tokio::test]
    async fn a_reloader_that_follows_saves() {
        let dir = tempfile::tempdir().unwrap();
        let script = format!(
            "echo \"$1 $PITON_XCODE_APP\" > got; echo building >&2; {READY}\nwhile [ ! -e saved ]; do sleep 0.02; done\n\
             echo '{{\"kind\":\"updated\",\"update\":{{\"kind\":\"reloaded\",\"views\":[\"Card\"]}},\"asked\":false}}'\n\
             while [ ! -e other ]; do sleep 0.02; done; echo '{{\"kind\":\"building\"}}'\n\
             while [ ! -e built ]; do sleep 0.02; done; {}\n{UNTIL_CLOSED}",
            relaunched("a new file", false)
        );
        let mut run = xcode_run(&script, dir.path());
        assert_eq!(run.settled().await, State::Ready, "{}", run.logs.tail(20));
        let got = read(dir.path(), "got");
        assert!(got.starts_with("xcode-app {") && got.contains("PITON_APP"), "{got}");
        std::fs::write(dir.path().join("saved"), "").unwrap();
        let now = run.updated(|update| matches!(update, Update::Reloaded { .. })).await;
        assert_eq!(now.state, State::Ready, "a hot reload is over before it could be shown");
        std::fs::write(dir.path().join("other"), "").unwrap();
        run.until(|state| *state == State::Reloading).await;
        assert_eq!(run.reset().await, Err(Refused::Busy));
        std::fs::write(dir.path().join("built"), "").unwrap();
        run.updated(|update| matches!(update, Update::Relaunched { .. })).await;
        assert_eq!(run.settled().await, State::Ready);
        run.asks.send(Ask::Front).unwrap();
        run.stop().await;
        assert_eq!(read(dir.path(), "order"), "{\"kind\":\"open\"}\nquit\nstop\n");
        assert!(run.logs.tail(20).contains("building"), "what it prints is the run's");
    }

    /// An asked reload answers with its own outcome, not that of the build that was under way.
    #[tokio::test]
    async fn a_reloader_that_is_asked() {
        let dir = tempfile::tempdir().unwrap();
        let script = format!(
            "{READY}; read -r ask; {}; {}\nread -r ask\n\
             echo '{{\"kind\":\"updated\",\"update\":{{\"kind\":\"kept\",\"because\":\"A.swift: error\"}},\"asked\":true}}'\n\
             read -r ask; echo '{{\"kind\":\"updated\",\"update\":{{\"kind\":\"unchanged\"}},\"asked\":true}}'\n{UNTIL_CLOSED}",
            relaunched("earlier", false),
            relaunched("asked", true)
        );
        let mut run = xcode_run(&script, dir.path());
        assert_eq!(run.settled().await, State::Ready);
        let because = "asked".to_string();
        assert_eq!(run.reload().1.await.unwrap(), Ok(Some(Update::Relaunched { because })));
        run.settled().await;
        assert_eq!(run.reload().1.await.unwrap(), Err("A.swift: error".into()));
        assert_eq!(run.settled().await, State::Ready, "the app runs on");
        run.updated(|update| matches!(update, Update::Kept { .. })).await;
        assert_eq!(run.reload().1.await.unwrap(), Ok(Some(Update::Unchanged)));
        run.settled().await;
        assert_eq!(run.now.borrow().update, None, "it isn't behind any more");
        run.stop().await;
    }

    #[tokio::test]
    async fn how_a_reloader_s_app_ends() {
        let failed = "echo '{\"kind\":\"failed\",\"reason\":\"the app crashed\"}'; exit 1";
        let quit = "echo '{\"kind\":\"quit\"}'";
        for (script, reason) in [
            (failed.to_string(), Some("the app crashed")),
            (format!("{READY}; {failed}"), Some("the app crashed")),
            (format!("{READY}; exit 3"), Some("reloader ended")),
            (format!("{READY}; {quit}"), None),
            // While it's asked for something.
            (format!("{READY}; read -r ask; {failed}"), Some("the app crashed")),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut run = xcode_run(&script, dir.path());
            if script.contains("read -r") {
                assert_eq!(run.settled().await, State::Ready);
                assert!(run.reload().1.await.is_err(), "the run's state says how it ended");
            }
            match (run.until(|state| state.phase() == Phase::Over).await, reason) {
                (State::Failed { reason: said, .. }, Some(reason)) => assert!(said.contains(reason), "{said}"),
                (State::Stopped, None) => {}
                (state, _) => panic!("{script}: {state:?}"),
            }
            assert_eq!(read(dir.path(), "order"), "stop\n", "whichever it is");
            assert_eq!(run.alive(), []);
        }
    }
}
