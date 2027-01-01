//! A bash call of a sandboxed session, run by the daemon: a sandboxed process can't apply a new sandbox, so the daemon,
//! outside any, starts each call where its [`Runtime`] says: through `piton sandbox-exec` in its own sandbox (the
//! session's policy, or one a grant or the user's approval widened, tagged with the call so the kernel's record of a
//! refusal names it), or, when the user chose it, on the host with no sandbox. It runs in a session of its own; its
//! output streams back to the agent's tool call. As in pi's own bash, the call ends when the shell exits, and its
//! background jobs keep running, here until the session's pi ends. The agent's stop, the timeout, and the memory limit
//! stop every process the call started (`crate::processes`).

use std::{path::Path, process::Stdio, time::Duration};

use base64::{Engine, engine::general_purpose::STANDARD};
use tokio::{
    io::AsyncReadExt,
    process::{Child, ChildStderr, ChildStdout, Command},
    sync::mpsc,
};

use super::socket::{WakeOnDrop, Writer, send};
use crate::{
    config::CommandPattern,
    daemon::Daemon,
    launch::{Env, basis::Basis, sandbox::Policy},
    processes::{self, AfterExit, Overuse, Process, Registry, Running},
    session::{Holds, SessionCmd, SessionKey},
};

/// How long output may still arrive after the shell exits, as pi waits for its pipes (`EXIT_STDIO_GRACE_MS`).
pub const EXIT_GRACE: Duration = Duration::from_millis(100);

/// A request to run something through the daemon (`agent.sock`, `run`): a bash call or `!` command of a sandboxed
/// session, or a program code in pi's process asks to run (#407).
#[derive(Debug, Clone)]
pub struct RunRequest {
    pub origin: Origin,
    pub cwd: std::path::PathBuf,
    /// Seconds, as the bash tool takes it.
    pub timeout: Option<f64>,
    /// Why the agent or the extension asks to run it outside the session's sandbox, shown to the user.
    pub reason: Option<String>,
}

/// Who a run is for, and what each brings.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Origin {
    /// The agent's bash tool call: the daemon accepts only a call pi reported running with this command, once.
    /// `rerun` asks to run it again after the sandbox blocked it, hinting where (the user is asked).
    BashCall {
        call_id: String,
        command: String,
        /// pi's shell environment for the call (its `PI_*` variables, its bin folder on `PATH`): used when the call runs
        /// at the session's own policy. Like every command's environment, it reaches only the command, after the
        /// sandbox is applied, never the unsandboxed helper.
        #[serde(default)]
        env: Env,
        #[serde(default)]
        rerun: Option<Rerun>,
    },
    /// A command the user typed (`!`): always at the session's own policy.
    Typed {
        command: String,
        #[serde(default)]
        env: Env,
    },
    /// Code in pi's process (an extension, a workflow tool): a program and where it asks to run.
    Pi { program: Program, runtime: Asked },
}

/// What a run from pi's process runs.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Program {
    /// A shell command, in pi's shell with its `shellCommandPrefix`, as a bash call runs.
    Shell { command: String },
    /// A program and its arguments, with no shell: `argv[0]` is looked up on the run's `PATH`.
    Exec { argv: Argv },
}

/// A nonempty argument vector.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(try_from = "Vec<String>")]
pub struct Argv(Vec<String>);

impl TryFrom<Vec<String>> for Argv {
    type Error = &'static str;

    fn try_from(argv: Vec<String>) -> Result<Self, Self::Error> {
        match argv.first() {
            Some(program) if !program.is_empty() => Ok(Self(argv)),
            Some(_) | None => Err("argv needs a program"),
        }
    }
}

impl Argv {
    pub fn words(&self) -> &[String] {
        &self.0
    }
}

impl Program {
    /// The command text a saved `[[sandbox.commands]]` entry and a session approval match: a shell command as it is,
    /// an argument vector as shell words (each quoted unless it's plain).
    pub fn text(&self) -> String {
        match self {
            Program::Shell { command } => command.clone(),
            Program::Exec { argv } => argv.0.iter().map(|w| shell_word(w)).collect::<Vec<_>>().join(" "),
        }
    }
}

/// `word` as one shell word: as it is when it has only plain characters, else single-quoted.
pub(crate) fn shell_word(word: &str) -> String {
    let plain = !word.is_empty()
        && word.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | '=' | '+' | ',' | '@' | '%')
        });
    match plain {
        true => word.to_string(),
        false => format!("'{}'", word.replace('\'', "'\\''")),
    }
}

/// Where code in pi's process asks a run to happen.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Asked {
    /// The session's own sandbox: never asked about.
    Sandbox {},
    /// The session's sandbox widened by `[sandbox]` entries, as a narrowed `[[sandbox.commands]]` grant takes them.
    Widened { grants: crate::config::GrantEntries },
    /// The host, with no sandbox.
    Host {},
}

/// The agent's rerun request: the runtime it hints, which the question opens on. The user may choose the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rerun {
    pub runtime: super::command_question::Target,
}

impl RunRequest {
    /// The command text the question shows and approvals match.
    pub fn command_text(&self) -> String {
        match &self.origin {
            Origin::BashCall { command, .. } | Origin::Typed { command, .. } => command.clone(),
            Origin::Pi { program, .. } => program.text(),
        }
    }
}

/// What the session decided for a request.
#[derive(Debug, Clone)]
pub enum RunDecision {
    /// The daemon runs it.
    Run(Box<Approved>),
    /// Not run: a refusal (the request doesn't match a running call, a question is pending), or the user's answer.
    NotRun { reason: String },
}

/// What the session says to a request when it gets it.
#[derive(Debug)]
pub enum Received {
    /// It names a bash call pi hasn't reported: ask again shortly.
    NotReported,
    /// Taken: the decision comes at once, or once the user answered.
    Taken(tokio::sync::oneshot::Receiver<RunDecision>),
}

/// What the session says about a call that failed in its own sandbox.
#[derive(Debug)]
pub enum Failed {
    /// Nothing recorded yet: look again shortly.
    Wait,
    /// No question: the blocks the agent is shown (each `operation target`, with why it isn't asked about) and a note.
    Report { blocks: Vec<String>, note: Option<String> },
    /// The user is asked: the blocks, and the decision that follows.
    Asked {
        blocks: Vec<String>,
        decision: tokio::sync::oneshot::Receiver<RunDecision>,
    },
}

/// Where a command runs, decided by the daemon. Only [`Runtime::Host`] runs without a sandbox, and only a saved
/// `runtime = "host"` entry or the user's answer makes one.
#[derive(Debug, Clone, PartialEq)]
pub enum Runtime {
    /// The session's own sandbox: a plain call, or a command the user typed. Tagged with the call.
    Session(Policy),
    /// The session's sandbox widened (never past the floor), tagged with the call.
    Widened { policy: Policy, by: Why },
    /// The host, with no sandbox.
    Host { by: Why },
}

/// What made a command run widened or on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// A saved `[[sandbox.commands]]` entry matched it.
    Grant(CommandPattern),
    /// The user approved it in the block question.
    Approval,
    /// The user approved this exact command for the session in an earlier block question.
    Session,
}

impl Runtime {
    /// What the agent is told about where it ran: `None` for the session's own sandbox (nothing changed).
    pub fn ran(&self) -> Option<Ran> {
        let by = |why: &Why| match why {
            Why::Grant(_) => RanBy::Grant,
            Why::Approval => RanBy::Approval,
            Why::Session => RanBy::Session,
        };
        match self {
            Runtime::Session(_) => None,
            Runtime::Widened { by: why, .. } => Some(Ran {
                runtime: RanRuntime::Sandbox,
                by: by(why),
            }),
            Runtime::Host { by: why } => Some(Ran {
                runtime: RanRuntime::Host,
                by: by(why),
            }),
        }
    }
}

/// Where a widened or host run ran, as sent to the agent before its output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Ran {
    pub runtime: RanRuntime,
    pub by: RanBy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RanRuntime {
    /// A widened sandbox.
    Sandbox,
    Host,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RanBy {
    Grant,
    Approval,
    /// Approved for this session.
    Session,
}

/// The variables a launch sets that reach `agent.sock`: never given to a host run, which has no sandbox and nothing to
/// ask the channel.
const SESSION_ONLY: [&str; 2] = [super::TOKEN_ENV, super::SOCKET_ENV];

/// What `run` answers, line by line: where it runs, its output, then how it ended.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunLine {
    /// Where a widened or host run runs, before its output: the agent's result says so.
    Ran(Ran),
    /// A chunk of the running command's output, base64.
    Output {
        data: String,
    },
    /// The daemon's run ended: the exit code, or 128 + the signal.
    Exit {
        code: i32,
    },
    /// The blocks the daemon recorded for a failed run (`operation target`, with why one isn't asked about), and a note.
    Blocks {
        blocks: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// The run failed on a block and the user is asked to run it again: what follows is the rerun's, or `not_rerun`.
    Blocked,
    /// The user didn't approve running it again: the first run's exit follows.
    NotRerun {
        reason: String,
    },
    TimedOut,
    /// Its processes used too much memory and were stopped: what the agent is told.
    OverMemory {
        message: String,
    },
    /// What the agent is told about the run before how it ended: processes that still run, connections refused and why.
    Note {
        text: String,
    },
    /// Not run, with why: the user denied it, didn't answer, or the request doesn't match a running call.
    NotRun {
        reason: String,
    },
    /// The run couldn't happen: the session ended, or the command couldn't be started.
    Error {
        message: String,
    },
}

/// How long a request waits for pi's report of its bash call. The report comes on pi's output and the request on
/// `agent.sock`, so the request can be read first: pi sends the report before it runs the call, but doesn't always wait
/// until it's written (docs/pi-findings.md), and a busy Mac makes either late. Only a request for a call that pi never
/// reports waits this long.
const REPORT_WAIT: Duration = Duration::from_secs(5);
/// How often a request looks for its call while it waits.
const REPORT_POLL: Duration = Duration::from_millis(10);

/// How long a failed call waits for the kernel's record of its blocks: it usually comes within ~5 ms
/// (docs/pi-findings.md), and the wait ends at the first look that finds one.
const BLOCK_WAIT: Duration = Duration::from_millis(50);
/// How often a failed call looks for its blocks while it waits.
const BLOCK_POLL: Duration = Duration::from_millis(10);

/// Decides a run with its session (a grant, the user's answer), runs it when approved, and streams it back. A bash
/// call that fails in the session's own sandbox on a block an approved rerun lifts is asked about, and the rerun's
/// result is the call's; a run from pi's process already chose where it runs, so its exit is its own.
pub async fn serve(daemon: &Daemon, session: SessionKey, request: RunRequest, write: &mut Writer) {
    let ended = || RunLine::Error {
        message: "unknown or ended session".into(),
    };
    let Some(handle) = daemon.session(session) else {
        send(write, &ended()).await;
        return;
    };
    // Wakes the session when the agent stops waiting, so it closes the question at once.
    let _wake = WakeOnDrop(handle.tx.clone());
    let Some(decision) = taken(&handle.tx, &request).await else {
        send(write, &ended()).await;
        return;
    };
    let asked_for = request;
    let unanswered = || RunLine::Error {
        message: "the session ended before the user answered".into(),
    };
    let approved = match decision.await {
        Ok(RunDecision::Run(approved)) => approved,
        Ok(RunDecision::NotRun { reason }) => {
            send(write, &RunLine::NotRun { reason }).await;
            return;
        }
        Err(_) => {
            send(write, &unanswered()).await;
            return;
        }
    };
    let Some(end) = execute(daemon, &approved, session, write).await else {
        return;
    };
    if !tell(&handle, &asked_for.origin, write).await {
        return;
    }
    let asks_after_failure = match &asked_for.origin {
        Origin::BashCall { .. } => true,
        Origin::Typed { .. } | Origin::Pi { .. } => false,
    };
    let code = match (&approved.runtime, end) {
        (Runtime::Session(_), RunLine::Exit { code }) if code != 0 && asks_after_failure => code,
        (_, last) => {
            send(write, &last).await;
            return;
        }
    };
    // Failed in the session's own sandbox: the session decides whether to ask, after the kernel's record had its time.
    let started = tokio::time::Instant::now();
    let nothing = || Failed::Report {
        blocks: Vec::new(),
        note: None,
    };
    let failed = loop {
        let last = started.elapsed() >= BLOCK_WAIT;
        let (reply, answer) = tokio::sync::oneshot::channel();
        let asked = SessionCmd::RunFailed {
            request: asked_for.clone(),
            last,
            reply,
        };
        if handle.tx.send(asked).is_err() {
            break nothing();
        }
        match answer.await {
            Ok(Failed::Wait) => tokio::time::sleep(BLOCK_POLL).await,
            Ok(failed @ (Failed::Report { .. } | Failed::Asked { .. })) => break failed,
            Err(_) => break nothing(),
        }
    };
    let first_exit = RunLine::Exit { code };
    match failed {
        // The loop above waits it out.
        Failed::Wait => {}
        Failed::Report { blocks, note } => {
            if (!blocks.is_empty() || note.is_some()) && !send(write, &RunLine::Blocks { blocks, note }).await {
                return;
            }
            send(write, &first_exit).await;
        }
        Failed::Asked { blocks, decision } => {
            if !send(write, &RunLine::Blocks { blocks, note: None }).await || !send(write, &RunLine::Blocked).await {
                return;
            }
            let reason = match decision.await {
                Ok(RunDecision::Run(rerun)) => {
                    if let Some(last) = execute(daemon, &rerun, session, write).await
                        && tell(&handle, &asked_for.origin, write).await
                    {
                        send(write, &last).await;
                    }
                    return;
                }
                Ok(RunDecision::NotRun { reason }) => reason,
                Err(_) => "the session ended before the user answered".to_string(),
            };
            if send(write, &RunLine::NotRerun { reason }).await {
                send(write, &first_exit).await;
            }
        }
    }
}

/// Gives `request` to its session, again until pi reported the call it names or had its time to ([`REPORT_WAIT`]):
/// where the decision comes. `None` when the session ended.
async fn taken(
    session: &mpsc::UnboundedSender<SessionCmd>,
    request: &RunRequest,
) -> Option<tokio::sync::oneshot::Receiver<RunDecision>> {
    let started = tokio::time::Instant::now();
    loop {
        let (reply, received) = tokio::sync::oneshot::channel();
        let asked = SessionCmd::RunCommand {
            request: request.clone(),
            last: started.elapsed() >= REPORT_WAIT,
            reply,
        };
        session.send(asked).ok()?;
        match received.await.ok()? {
            Received::NotReported => tokio::time::sleep(REPORT_POLL).await,
            Received::Taken(decision) => return Some(decision),
        }
    }
}

/// Sends what the session has for the agent about the bash call that just ran (why its connections were refused), before
/// how it ended. False when the agent stopped listening.
async fn tell(handle: &crate::session::SessionHandle, origin: &Origin, write: &mut Writer) -> bool {
    let call = match origin {
        Origin::BashCall { call_id, .. } => call_id.clone(),
        Origin::Typed { .. } | Origin::Pi { .. } => return true,
    };
    let (reply, told) = tokio::sync::oneshot::channel();
    if handle.tx.send(SessionCmd::Told { call, reply }).is_err() {
        return true;
    }
    for text in told.await.unwrap_or_default() {
        if !send(write, &RunLine::Note { text }).await {
            return false;
        }
    }
    true
}

/// Runs `approved` and streams its output: the `ran` line first when it isn't the session's own sandbox. A sandboxed
/// run gets a call token of its own in place of pi's, valid for its process group until it ends. Returns the line that
/// ends it (not sent yet); `None` when the agent stopped listening.
async fn execute(daemon: &Daemon, approved: &Approved, session: SessionKey, write: &mut Writer) -> Option<RunLine> {
    let helper = match crate::launch::helper() {
        Ok(helper) => helper,
        Err(e) => return Some(RunLine::Error { message: e.to_string() }),
    };
    let Some(handle) = daemon.session(session) else {
        return Some(RunLine::Error {
            message: "unknown or ended session".into(),
        });
    };
    if let Some(ran) = approved.runtime.ran()
        && !send(write, &RunLine::Ran(ran)).await
    {
        return None;
    }
    let command = match &approved.spawn {
        Spawn::Shell { command, .. } => command.clone(),
        Spawn::Exec { argv } => Program::Exec { argv: argv.clone() }.text(),
    };
    let call = match &approved.runtime {
        Runtime::Session(_) | Runtime::Widened { .. } => match daemon.agent_tokens().issue_call(session) {
            Ok(call) => Some(call),
            Err(e) => {
                return Some(RunLine::Error {
                    message: format!("can't make the call's token: {e}"),
                });
            }
        },
        Runtime::Host { .. } => None,
    };
    let env = call_env(&approved.env, call.as_ref());
    let (events, mut output) = mpsc::unbounded_channel();
    let spec = RunSpec {
        helper: &helper,
        runtime: &approved.runtime,
        spawn: &approved.spawn,
        cwd: &approved.cwd,
        place: RunPlace::Checkout(&handle.basis),
        env: &env,
        timeout: approved.timeout.as_ref(),
        call: call.as_ref(),
        owner: Owner {
            processes: daemon.processes(),
            session,
            command: &command,
        },
    };
    let run = run(spec, events);
    tokio::pin!(run);
    let output_line = |chunk: &[u8]| RunLine::Output {
        data: STANDARD.encode(chunk),
    };
    let end = loop {
        tokio::select! {
            end = &mut run => break end,
            Some(RunEvent::Output(chunk)) = output.recv() => {
                if !send(write, &output_line(&chunk)).await {
                    return None;
                }
            }
        }
    };
    // What the command printed before it ended.
    while let Ok(RunEvent::Output(chunk)) = output.try_recv() {
        if !send(write, &output_line(&chunk)).await {
            return None;
        }
    }
    let (last, note) = match end {
        RunEnd::Exited { code, left } => {
            crate::log!("session {session}: command run by the daemon exited with {code}");
            (RunLine::Exit { code }, left_note(&approved.runtime, &left))
        }
        RunEnd::TimedOut { survived } => {
            crate::log!("session {session}: command run by the daemon timed out");
            (RunLine::TimedOut, survived_note(&survived))
        }
        RunEnd::OverMemory { over, survived } => {
            crate::log!("session {session}: command run by the daemon stopped: {over}");
            let message = format!("Piton stopped this command: {over}.");
            (RunLine::OverMemory { message }, survived_note(&survived))
        }
        RunEnd::Failed { reason } => {
            crate::log!("session {session}: command run by the daemon failed: {reason}");
            (RunLine::Error { message: reason }, None)
        }
    };
    if let Some(text) = note
        && !send(write, &RunLine::Note { text }).await
    {
        return None;
    }
    Some(last)
}

/// What the agent is told about the processes a command left running; nothing when it left none.
fn left_note(runtime: &Runtime, left: &[Process]) -> Option<String> {
    if left.is_empty() {
        return None;
    }
    let names = processes::names(left);
    Some(match after_exit(runtime) {
        AfterExit::EndWithSession => format!(
            "Still running in the background: {names}. They end when this session's pi does; `stop_process` stops them \
             sooner."
        ),
        AfterExit::Release => {
            format!("Still running in the background on the host: {names}. Piton doesn't stop them.")
        }
    })
}

/// What the agent is told about processes that wouldn't end with their command.
fn survived_note(survived: &[Process]) -> Option<String> {
    (!survived.is_empty()).then(|| {
        format!(
            "Piton couldn't stop {}, which this command started. The user is warned and Piton keeps trying: say so in \
             your next message, and don't work around what they hold.",
            processes::names(survived)
        )
    })
}

/// What happens to the processes a command leaves when it exits: a sandboxed one's end with the session; what the user
/// approved on the host may start something that stays (a daemon, a relay).
fn after_exit(runtime: &Runtime) -> AfterExit {
    match runtime {
        Runtime::Session(_) | Runtime::Widened { .. } => AfterExit::EndWithSession,
        Runtime::Host { .. } => AfterExit::Release,
    }
}

/// A run's environment: `env` with the call's own token in place of whatever token it held (pi's, from the launch
/// environment or the extension's), or with no token at all when the run has none (a host run).
fn call_env(env: &Env, call: Option<&super::channel::CallToken>) -> Env {
    let mut env = env.clone();
    match call {
        Some(call) => env.insert(super::TOKEN_ENV.into(), call.token.clone()),
        None => env.remove(super::TOKEN_ENV),
    };
    env
}

/// A host run's environment: the session's launch environment (the workspace's environment tools included, as the
/// user's own shell would have them) without [`SESSION_ONLY`].
pub fn host_env(launch: &Env) -> Env {
    let mut env = launch.clone();
    for name in SESSION_ONLY {
        env.remove(name);
    }
    env
}

/// A command the daemon runs, everything decided by the daemon.
#[derive(Debug, Clone)]
pub struct Approved {
    pub runtime: Runtime,
    pub spawn: Spawn,
    pub cwd: std::path::PathBuf,
    pub env: Env,
    pub timeout: Option<TimeLimit>,
}

/// How long a command may run. The time one of its connections waits for the user doesn't count.
#[derive(Debug, Clone)]
pub struct TimeLimit {
    pub after: Duration,
    /// The command's connections that wait: its sandbox's at the gate, or none for a command with no gate.
    pub holds: Holds,
}

impl TimeLimit {
    /// A limit for a command no gate holds connections of.
    pub fn new(after: Duration) -> Self {
        Self {
            after,
            holds: Holds::default(),
        }
    }
}

/// pi's shell settings, read the way pi reads them: `shellPath` and `shellCommandPrefix` from the agent directory's
/// `settings.json`, then the workspace's `.pi/settings.json` over them. Neither file is writable from the sandbox (the
/// agent directory's settings and protected files), so a request can't choose the shell a granted command runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiShell {
    pub shell: String,
    pub prefix: Option<String>,
}

impl PiShell {
    /// From the launch environment (`PI_CODING_AGENT_DIR`, else `~/.pi/agent`) and the workspace.
    pub fn read(env: &Env, home: &Path, workspace: &Path) -> Self {
        let agent_dir = env
            .get("PI_CODING_AGENT_DIR")
            .filter(|v| !v.is_empty())
            .map(|v| crate::config::expand_home(v, home))
            .map(|p| if p.is_absolute() { p } else { workspace.join(p) })
            .unwrap_or_else(|| home.join(".pi/agent"));
        let mut shell = None;
        let mut prefix = None;
        for file in [agent_dir.join("settings.json"), workspace.join(".pi/settings.json")] {
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            let Ok(serde_json::Value::Object(settings)) = serde_json::from_str(&text) else {
                continue;
            };
            if let Some(path) = settings.get("shellPath").and_then(serde_json::Value::as_str) {
                shell = Some(crate::config::expand_home(path, home).to_string_lossy().into_owned());
            }
            if let Some(p) = settings.get("shellCommandPrefix").and_then(serde_json::Value::as_str) {
                prefix = Some(p.to_string());
            }
        }
        Self {
            shell: shell.unwrap_or_else(|| "/bin/bash".into()),
            prefix: prefix.filter(|p| !p.is_empty()),
        }
    }

    /// `command` as pi runs it: after the prefix, on its own line.
    pub fn command(&self, command: &str) -> String {
        match &self.prefix {
            Some(prefix) => format!("{prefix}\n{command}"),
            None => command.to_string(),
        }
    }
}

/// What the run's first process is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Spawn {
    /// The shell (`/bin/bash`, or pi's `shellPath`) and the command it runs with `-c` (with pi's `shellCommandPrefix`).
    Shell { shell: String, command: String },
    /// A program and its arguments, with no shell.
    Exec { argv: Argv },
}

impl Spawn {
    /// The process to start and its arguments.
    fn argv(&self) -> Vec<&str> {
        match self {
            Spawn::Shell { shell, command } => vec![shell.as_str(), "-c", command.as_str()],
            Spawn::Exec { argv } => argv.words().iter().map(String::as_str).collect(),
        }
    }
}

/// One command to run.
#[derive(Clone)]
pub struct RunSpec<'a> {
    /// `<piton> sandbox-exec`, for a sandboxed runtime.
    pub helper: &'a Path,
    pub runtime: &'a Runtime,
    pub spawn: &'a Spawn,
    pub cwd: &'a Path,
    pub place: RunPlace<'a>,
    pub env: &'a Env,
    pub timeout: Option<&'a TimeLimit>,
    /// The call's token, bound to the run's process group once it starts.
    pub call: Option<&'a super::channel::CallToken>,
    pub owner: Owner<'a>,
}

/// Where a command works, which is looked at right before it starts: it may have waited for the user, or for the one before it.
#[derive(Clone, Copy)]
pub enum RunPlace<'a> {
    /// A checkout, as it was found when the run was decided.
    Checkout(&'a Basis),
    /// A folder Piton made for it.
    Own,
}

/// Whose a run's processes are.
#[derive(Clone, Copy)]
pub struct Owner<'a> {
    pub processes: &'a std::sync::Arc<Registry>,
    pub session: SessionKey,
    /// The command as the user is shown it when its processes need them.
    pub command: &'a str,
}

/// What a run sends while it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunEvent {
    Output(Vec<u8>),
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunEnd {
    /// The shell exited: its code, or 128 + the signal that ended it, and the processes it left running.
    Exited { code: i32, left: Vec<Process> },
    /// Stopped at its time limit; `survived` wouldn't end.
    TimedOut { survived: Vec<Process> },
    /// Stopped over the memory limit; `survived` wouldn't end.
    OverMemory { over: Overuse, survived: Vec<Process> },
    /// The command couldn't be started.
    Failed { reason: String },
}

/// A command that was started. Dropping it stops everything the command started.
pub struct Started {
    pub child: Child,
    pub running: Running,
    pub stdout: ChildStdout,
    pub stderr: ChildStderr,
}

/// Starts `spec`'s command where its runtime says, in a session of its own. Its timeout is the caller's.
pub fn start(spec: &RunSpec<'_>) -> Result<Started, String> {
    begin(spec, Stdio::null())
}

/// [`start`], with an input the caller writes to: the child's `stdin`.
pub fn start_with_input(spec: &RunSpec<'_>) -> Result<Started, String> {
    begin(spec, Stdio::piped())
}

fn begin(spec: &RunSpec<'_>, input: Stdio) -> Result<Started, String> {
    let mut command = match spec.runtime {
        Runtime::Session(policy) | Runtime::Widened { policy, .. } => sandboxed(spec, policy)?,
        // No helper and no policy: the shell or program itself, with the environment the daemon chose for a host run.
        Runtime::Host { .. } => {
            let argv = spec.spawn.argv();
            let mut command = Command::from(processes::command(argv[0]));
            command.args(&argv[1..]).env_clear().envs(spec.env);
            command
        }
    };
    let program = command.as_std().get_program().to_string_lossy().into_owned();
    match spec.place {
        RunPlace::Checkout(basis) => basis.checkout_stays().map_err(|e| e.to_string())?,
        RunPlace::Own => {}
    }
    command
        .current_dir(spec.cwd)
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = processes::own_session(&mut command)
        .spawn()
        .map_err(|e| format!("can't start {program}: {}", processes::open_files::explain(&e)))?;
    let root = child.id().map(|pid| pid as i32).ok_or("it has no pid")?;
    // The child's pid is its group's and its session's: the call's token is its processes' from now on.
    if let Some(call) = spec.call {
        call.started(root);
    }
    let running = spec.owner.processes.command_started(
        spec.owner.session,
        spec.owner.command.to_string(),
        root,
        after_exit(spec.runtime),
    );
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err("no output pipes".into());
    };
    Ok(Started {
        child,
        running,
        stdout,
        stderr,
    })
}

/// A command's exit code: its own, or 128 + the signal that ended it.
pub fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status.code().or_else(|| status.signal().map(|s| 128 + s)).unwrap_or(1)
}

/// Runs `spec`, sending its output to `events` as it comes, until the shell exits. Dropping the returned future (the
/// agent stopped waiting), the timeout, and the memory limit stop every process it started.
pub async fn run(spec: RunSpec<'_>, events: mpsc::UnboundedSender<RunEvent>) -> RunEnd {
    let Started {
        mut child,
        mut running,
        mut stdout,
        mut stderr,
    } = match start(&spec) {
        Ok(started) => started,
        Err(reason) => return RunEnd::Failed { reason },
    };
    let forward = |events: mpsc::UnboundedSender<RunEvent>| {
        move |chunk: &[u8]| {
            let _ = events.send(RunEvent::Output(chunk.to_vec()));
        }
    };
    let pipes = async {
        tokio::join!(
            pump(&mut stdout, forward(events.clone())),
            pump(&mut stderr, forward(events))
        );
    };
    let waited = async {
        tokio::pin!(pipes);
        let mut drained = false;
        let status = tokio::select! {
            status = child.wait() => status,
            // Both pipes closed first: the shell's exit follows.
            () = &mut pipes => {
                drained = true;
                child.wait().await
            }
        };
        // A background job holding the pipes doesn't hold the call: what arrives soon after the exit is kept.
        if !drained {
            let _ = tokio::time::timeout(EXIT_GRACE, &mut pipes).await;
        }
        status
    };
    let timed_out = async {
        match spec.timeout {
            Some(limit) => limit.holds.unheld_for(limit.after).await,
            None => std::future::pending().await,
        }
    };
    let status = tokio::select! {
        biased;
        status = waited => status,
        over = running.over() => {
            let survived = running.stop().await;
            return RunEnd::OverMemory { over, survived };
        }
        () = timed_out => {
            let survived = running.stop().await;
            return RunEnd::TimedOut { survived };
        }
    };
    let left = running.exited().await;
    match status {
        Ok(status) => RunEnd::Exited {
            code: exit_code(status),
            left,
        },
        Err(e) => RunEnd::Failed {
            reason: format!("waiting for the command: {e}"),
        },
    }
}

/// `<piton> sandbox-exec -- <shell> -c <command>` with `policy`. The helper is unsandboxed until it applies the policy:
/// the command's environment (which a request may have chosen) reaches only the command, after the sandbox is on.
fn sandboxed(spec: &RunSpec<'_>, policy: &Policy) -> Result<Command, String> {
    let policy = serde_json::to_string(policy).map_err(|e| format!("can't encode the sandbox: {e}"))?;
    let own = [(crate::launch::sandbox::POLICY_ENV.to_string(), policy)]
        .into_iter()
        .collect();
    let env =
        crate::launch::handoff::for_helper(spec.env, own).map_err(|e| format!("can't encode the environment: {e}"))?;
    let mut command = Command::from(processes::command(spec.helper));
    command
        .args(["sandbox-exec", "--"])
        .args(spec.spawn.argv())
        .env_clear()
        .envs(&env);
    Ok(command)
}

/// Hands what `reader` gives to `send` until it closes.
pub async fn pump(reader: &mut (impl AsyncReadExt + Unpin), mut send: impl FnMut(&[u8])) {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => send(&buf[..n]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for `piton sandbox-exec`: says what it got itself (a policy, the command's `X`), then runs the rest of
    /// its arguments after `--` in the environment the handoff carries, so the tests need no sandbox (sandboxes don't
    /// nest).
    fn fake_helper(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("helper");
        std::fs::write(
            &path,
            "#!/bin/sh\n[ \"$1\" = sandbox-exec ] && [ \"$2\" = -- ] || exit 99\nshift 2\necho \"policy=${PITON_SANDBOX_POLICY:+set} \
             own-x=${X:-none}\"\nexec /usr/bin/env -i $(printf '%s' \"$PITON_LAUNCH_ENV\" | /usr/bin/python3 -I -c 'import \
             json,sys,shlex; print(\" \".join(shlex.quote(k+\"=\"+v) for k,v in json.load(sys.stdin)[\"env\"].items()))') \"$@\"\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn policy() -> Policy {
        Policy {
            rules: Vec::new(),
            keychain: false,
            services: crate::launch::sandbox::Services::Every {
                source: crate::launch::sandbox::Source::Workspace,
            },
            apps: crate::launch::sandbox::Apps::Closed,
            network: crate::launch::sandbox::Network::Open {
                source: crate::launch::sandbox::Source::Workspace,
            },
            listen: crate::launch::sandbox::Listen::Closed,
            tag: String::new(),
            own_services: Vec::new(),
            lifts: Default::default(),
        }
    }

    fn owner(processes: &std::sync::Arc<Registry>) -> Owner<'_> {
        Owner {
            processes,
            session: 1,
            command: "test",
        }
    }

    /// A shell that exited and left nothing running.
    fn exited(code: i32) -> RunEnd {
        RunEnd::Exited { code, left: Vec::new() }
    }

    async fn collect(spec: RunSpec<'_>) -> (String, RunEnd) {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let end = run(spec, tx).await;
        let mut out = Vec::new();
        while let Ok(RunEvent::Output(chunk)) = rx.try_recv() {
            out.extend(chunk);
        }
        (String::from_utf8_lossy(&out).into_owned(), end)
    }

    /// The shell and prefix come from pi's settings files, the workspace's over the agent directory's.
    #[test]
    fn reads_pi_shell_settings() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let workspace = home.join("w");
        let none = PiShell::read(&Env::new(), home, &workspace);
        assert_eq!(
            none,
            PiShell {
                shell: "/bin/bash".into(),
                prefix: None
            }
        );
        assert_eq!(none.command("ls"), "ls");
        std::fs::create_dir_all(home.join("agent")).unwrap();
        std::fs::write(
            home.join("agent/settings.json"),
            r#"{"shellPath": "~/bin/zsh", "shellCommandPrefix": "shopt -s expand_aliases"}"#,
        )
        .unwrap();
        let env: Env = [("PI_CODING_AGENT_DIR".to_string(), "~/agent".to_string())]
            .into_iter()
            .collect();
        let read = PiShell::read(&env, home, &workspace);
        assert_eq!(read.shell, home.join("bin/zsh").to_string_lossy());
        assert_eq!(read.command("ls"), "shopt -s expand_aliases\nls");
        std::fs::create_dir_all(workspace.join(".pi")).unwrap();
        std::fs::write(
            workspace.join(".pi/settings.json"),
            r#"{"shellCommandPrefix": "set -e"}"#,
        )
        .unwrap();
        assert_eq!(PiShell::read(&env, home, &workspace).command("ls"), "set -e\nls");
    }

    /// It may have waited long for the user's yes.
    #[tokio::test]
    async fn a_command_runs_only_in_the_checkout_it_was_decided_for() {
        let disk = crate::project::place::tests::Disk::new();
        let app = disk.repository("app");
        let basis = crate::launch::basis::tests::basis(&app, None);
        let processes = std::sync::Arc::default();
        let env: Env = [("PATH".to_string(), "/usr/bin:/bin".to_string())].into();
        let host = Runtime::Host { by: Why::Approval };
        let spawn = sh("touch ran");
        let touch = || {
            collect(RunSpec {
                helper: Path::new("/nowhere"),
                runtime: &host,
                spawn: &spawn,
                cwd: &app,
                place: RunPlace::Checkout(&basis),
                env: &env,
                timeout: None,
                call: None,
                owner: owner(&processes),
            })
        };
        assert_eq!(touch().await.1, exited(0));
        std::fs::rename(&app, disk.root.join("away")).unwrap();
        disk.repository("app");
        let (_, end) = touch().await;
        assert!(
            matches!(&end, RunEnd::Failed { reason } if reason.contains("another repository")),
            "{end:?}"
        );
        assert!(!app.join("ran").exists());
    }

    #[tokio::test]
    async fn output_streams_and_the_exit_code_returns() {
        let processes = std::sync::Arc::default();
        let dir = tempfile::tempdir().unwrap();
        let helper = fake_helper(dir.path());
        let env: Env = [
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ("X".to_string(), "1".to_string()),
        ]
        .into_iter()
        .collect();
        let sandboxed = Runtime::Session(policy());
        let (out, end) = collect(RunSpec {
            helper: &helper,
            runtime: &sandboxed,
            spawn: &sh("echo out; echo err >&2; pwd; echo cmd-x=$X; exit 3"),
            cwd: dir.path(),
            place: RunPlace::Own,
            env: &env,
            timeout: None,
            call: None,
            owner: owner(&processes),
        })
        .await;
        assert!(
            out.contains("policy=set own-x=none"),
            "the helper doesn't get the command's environment: {out}"
        );
        assert!(out.contains("out\n") && out.contains("err\n"), "{out}");
        let cwd = std::fs::canonicalize(dir.path()).unwrap();
        assert!(out.contains(&cwd.display().to_string()), "{out}");
        assert!(out.contains("cmd-x=1"), "the command does: {out}");
        assert_eq!(end, exited(3));

        // On the host: the shell itself, no helper and no policy, with the given environment.
        let host = Runtime::Host { by: Why::Approval };
        let (out, end) = collect(RunSpec {
            helper: &helper,
            runtime: &host,
            spawn: &sh("echo policy=${PITON_SANDBOX_POLICY:-none} cmd-x=$X; pwd; exit 4"),
            cwd: dir.path(),
            place: RunPlace::Own,
            env: &env,
            timeout: None,
            call: None,
            owner: owner(&processes),
        })
        .await;
        assert!(!out.contains("own-x"), "the helper didn't run: {out}");
        assert!(out.contains("policy=none cmd-x=1"), "{out}");
        assert!(out.contains(&cwd.display().to_string()), "{out}");
        assert_eq!(end, exited(4));
    }

    fn sh(command: &str) -> Spawn {
        Spawn::Shell {
            shell: "/bin/sh".into(),
            command: command.into(),
        }
    }

    /// A program with arguments runs with no shell, through the helper in a sandbox and directly on the host: its
    /// arguments arrive as they were, nothing expands them.
    #[tokio::test]
    async fn an_argv_runs_with_no_shell() {
        let processes = std::sync::Arc::default();
        let dir = tempfile::tempdir().unwrap();
        let helper = fake_helper(dir.path());
        let env: Env = [("PATH".to_string(), "/usr/bin:/bin".to_string())]
            .into_iter()
            .collect();
        let argv = Spawn::Exec {
            argv: Argv::try_from(vec!["printf".to_string(), "[%s]".into(), "$HOME; x".into()]).unwrap(),
        };
        for runtime in [Runtime::Session(policy()), Runtime::Host { by: Why::Approval }] {
            let (out, end) = collect(RunSpec {
                helper: &helper,
                runtime: &runtime,
                spawn: &argv,
                cwd: dir.path(),
                place: RunPlace::Own,
                env: &env,
                timeout: None,
                call: None,
                owner: owner(&processes),
            })
            .await;
            assert_eq!(end, exited(0), "{out}");
            // `printf '[%s]' '$HOME; x'`: one argument, unexpanded, and no `;` splitting it.
            assert!(out.ends_with("[$HOME; x]"), "{out}");
        }
    }

    /// A session that takes a request once it looked `looks` times, or at the last look: how long the request waited.
    async fn waited(looks: usize) -> Duration {
        let (session, mut asked) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut seen = 0;
            while let Some(SessionCmd::RunCommand { last, reply, .. }) = asked.recv().await {
                seen += 1;
                let (decide, decision) = tokio::sync::oneshot::channel();
                let answer = match last || seen >= looks {
                    true => Received::Taken(decision),
                    false => Received::NotReported,
                };
                let _ = reply.send(answer);
                let _ = decide.send(RunDecision::NotRun {
                    reason: "decided".into(),
                });
            }
        });
        let request = RunRequest {
            origin: Origin::BashCall {
                call_id: "1".into(),
                command: "ls".into(),
                env: Env::new(),
                rerun: None,
            },
            cwd: "/".into(),
            timeout: None,
            reason: None,
        };
        let started = tokio::time::Instant::now();
        let decision = taken(&session, &request).await.expect("the session runs");
        assert!(matches!(decision.await, Ok(RunDecision::NotRun { .. })));
        started.elapsed()
    }

    /// A request that comes before pi's report of its call waits for it, and no longer than its time when there's none.
    #[tokio::test(start_paused = true)]
    async fn an_early_request_waits_for_its_call_a_bounded_time() {
        assert!(waited(1).await < REPORT_POLL, "reported already: at once");
        let late = waited(5).await;
        assert!(late >= REPORT_POLL * 4 && late < REPORT_WAIT, "{late:?}");
        let never = waited(usize::MAX).await;
        assert!(never >= REPORT_WAIT && never < REPORT_WAIT * 2, "{never:?}");
    }

    #[tokio::test]
    async fn a_request_to_an_ended_session_has_no_decision() {
        let (session, asked) = mpsc::unbounded_channel();
        drop(asked);
        let request = RunRequest {
            origin: Origin::Typed {
                command: "ls".into(),
                env: Env::new(),
            },
            cwd: "/".into(),
            timeout: None,
            reason: None,
        };
        assert!(taken(&session, &request).await.is_none());
    }

    #[test]
    fn an_argv_needs_a_program_and_renders_as_shell_words() {
        assert!(Argv::try_from(Vec::new()).is_err());
        assert!(Argv::try_from(vec![String::new()]).is_err());
        let program = Program::Exec {
            argv: Argv::try_from(vec![
                "git".to_string(),
                "branch".into(),
                "-D".into(),
                "it's a/b c".into(),
            ])
            .unwrap(),
        };
        assert_eq!(program.text(), "git branch -D 'it'\\''s a/b c'");
        let parsed: Origin = serde_json::from_value(serde_json::json!({
            "kind": "pi",
            "program": {"kind": "exec", "argv": ["git", "branch", "-D", "x"]},
            "runtime": {"kind": "widened", "grants": {"allow_git_control_files": true}},
        }))
        .unwrap();
        assert!(matches!(
            parsed,
            Origin::Pi {
                runtime: Asked::Widened { .. },
                ..
            }
        ));
        for bad in [
            serde_json::json!({"kind": "pi", "program": {"kind": "exec", "argv": []}, "runtime": {"kind": "host"}}),
            serde_json::json!({"kind": "pi", "program": {"kind": "shell", "command": "x"}, "runtime": {"kind": "vm"}}),
            serde_json::json!({"kind": "pi", "program": {"kind": "shell", "command": "x", "extra": 1}, "runtime": {"kind": "host"}}),
            serde_json::json!({"kind": "pi", "program": {"kind": "shell", "command": "x"}, "runtime": {"kind": "widened", "grants": {"profile": "yolo"}}}),
            serde_json::json!({"kind": "typed", "command": "x", "rerun": {"runtime": "host"}}),
            serde_json::json!({"kind": "bash_call", "command": "x"}),
        ] {
            assert!(serde_json::from_value::<Origin>(bad.clone()).is_err(), "{bad}");
        }
    }

    /// A call's token is bound to the run's own process group once it starts; its processes may use it, others may not.
    #[tokio::test]
    async fn a_run_binds_its_call_token_to_its_group() {
        let processes = std::sync::Arc::default();
        let dir = tempfile::tempdir().unwrap();
        let helper = fake_helper(dir.path());
        let tokens = std::sync::Arc::new(super::super::Tokens::default());
        let call = tokens.issue_call(1).unwrap();
        let env: Env = [("PATH".to_string(), "/usr/bin:/bin".to_string())]
            .into_iter()
            .collect();
        let host = Runtime::Host { by: Why::Approval };
        let (out, end) = collect(RunSpec {
            helper: &helper,
            runtime: &host,
            // On the host the shell is the run's first process: its pid is the group's.
            spawn: &sh("echo $$"),
            cwd: dir.path(),
            place: RunPlace::Own,
            env: &env,
            timeout: None,
            call: Some(&call),
            owner: owner(&processes),
        })
        .await;
        assert_eq!(end, exited(0));
        let group: i32 = out.trim().parse().unwrap();
        let member = super::super::channel::Peer {
            pid: group,
            group: Some(group),
            #[cfg(target_os = "macos")]
            audit: super::super::channel::AuditToken([0; 8]),
        };
        assert!(matches!(
            tokens.accept(&call.token, &member),
            Ok(super::super::channel::Caller::Call { session: 1, .. })
        ));
        let outsider = super::super::channel::Peer {
            group: Some(std::process::id() as i32),
            ..member
        };
        assert!(tokens.accept(&call.token, &outsider).is_err());
    }

    /// A run's environment carries its own call token in place of pi's, and a host run none.
    #[test]
    fn a_run_never_carries_pi_s_token() {
        let tokens = std::sync::Arc::new(super::super::Tokens::default());
        let call = tokens.issue_call(1).unwrap();
        let env: Env = [(super::super::TOKEN_ENV.to_string(), "pi's".to_string())]
            .into_iter()
            .collect();
        assert_eq!(
            call_env(&env, Some(&call)).get(super::super::TOKEN_ENV),
            Some(&call.token)
        );
        assert_eq!(call_env(&env, None).get(super::super::TOKEN_ENV), None);
    }

    /// A host run gets the session's launch environment without what reaches `agent.sock`.
    #[test]
    fn a_host_run_drops_the_session_s_own_variables() {
        let launch: Env = [
            ("PATH", "/w/bin:/usr/bin"),
            ("RUST_LOG", "debug"),
            (super::super::TOKEN_ENV, "t"),
            (super::super::SOCKET_ENV, "/s/agent.sock"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let env = host_env(&launch);
        assert_eq!(env.get("PATH").map(String::as_str), Some("/w/bin:/usr/bin"));
        assert_eq!(env.get("RUST_LOG").map(String::as_str), Some("debug"));
        for gone in SESSION_ONLY {
            assert!(!env.contains_key(gone), "{gone}");
        }
    }

    #[test]
    fn only_a_widened_or_host_run_is_reported() {
        assert_eq!(Runtime::Session(policy()).ran(), None);
        let grant = Why::Grant(CommandPattern::new("log show *").unwrap());
        assert_eq!(
            Runtime::Widened {
                policy: policy(),
                by: Why::Approval
            }
            .ran(),
            Some(Ran {
                runtime: RanRuntime::Sandbox,
                by: RanBy::Approval
            })
        );
        assert_eq!(
            Runtime::Host { by: grant }.ran(),
            Some(Ran {
                runtime: RanRuntime::Host,
                by: RanBy::Grant
            })
        );
    }

    /// A timeout, and dropping the run (the agent's stop), stop everything the command started, also a child that left
    /// its process group, as `swiftpm-testing-helper` and a mise task do (#813). A command that finishes leaves its
    /// background job running, as pi's bash does, even while it holds the pipes: a sandboxed one's until the session
    /// ends.
    #[tokio::test]
    async fn stopping_ends_everything_and_finishing_doesnt() {
        let dir = tempfile::tempdir().unwrap();
        let helper = fake_helper(dir.path());
        let env: Env = [("PATH".to_string(), "/usr/bin:/bin".to_string())]
            .into_iter()
            .collect();
        for runtime in [Runtime::Session(policy()), Runtime::Host { by: Why::Approval }] {
            let sub = dir.path().join(format!("{}", runtime.ran().is_some()));
            std::fs::create_dir_all(&sub).unwrap();
            stops_and_finishes(&helper, &runtime, &sub, &env).await;
        }
    }

    async fn stops_and_finishes(helper: &Path, runtime: &Runtime, dir: &Path, env: &Env) {
        let processes: std::sync::Arc<Registry> = std::sync::Arc::default();
        let marker = |name: &str| dir.join(name);
        let spec = |spawn, timeout| RunSpec {
            helper,
            runtime,
            spawn,
            cwd: dir,
            place: RunPlace::Own,
            env,
            timeout,
            call: None,
            owner: owner(&processes),
        };
        // Its background child, in a process group of its own, leaves the marker unless it's stopped.
        let leaves = |name: &str, then: &str| {
            sh(&format!(
                "/usr/bin/perl -e 'setpgrp(0, 0); sleep 2; open(my $f, \">\", \"{name}\")' & {then}"
            ))
        };
        let (timed, stopped, kept) = (
            leaves("timed", "sleep 5"),
            leaves("stopped", "sleep 5"),
            leaves("kept", "echo started"),
        );

        // A connection waiting for the user when the limit would pass: the command runs on, and is stopped once the
        // limit passed without the wait.
        let limit = TimeLimit::new(Duration::from_millis(500));
        let hold = limit.holds.hold();
        let started = std::time::Instant::now();
        let answer = async {
            tokio::time::sleep(Duration::from_millis(800)).await;
            drop(hold);
        };
        let ((_, end), ()) = tokio::join!(collect(spec(&timed, Some(&limit))), answer);
        assert_eq!(end, RunEnd::TimedOut { survived: Vec::new() });
        assert!(
            started.elapsed() >= Duration::from_millis(1300),
            "the wait didn't count"
        );

        let (tx, _rx) = mpsc::unbounded_channel();
        let dropped = tokio::time::timeout(Duration::from_millis(500), run(spec(&stopped, None), tx)).await;
        assert!(dropped.is_err(), "still running when dropped");

        let started = std::time::Instant::now();
        let (out, end) = collect(spec(&kept, None)).await;
        let RunEnd::Exited { code: 0, left } = end else {
            panic!("{end:?}")
        };
        assert_eq!(left.len(), 1, "{left:?}");
        assert!(left_note(runtime, &left).unwrap().contains(&left[0].pid.to_string()));
        assert!(out.contains("started"), "{out}");
        assert!(
            started.elapsed() < Duration::from_millis(1500),
            "the background job doesn't hold the call"
        );

        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert!(!marker("timed").exists(), "stopped at the timeout");
        assert!(!marker("stopped").exists(), "stopped with the call");
        assert!(
            marker("kept").exists(),
            "a finished command's background job keeps running"
        );
    }

    /// A command over the memory limit is stopped, and the agent hears why.
    #[tokio::test]
    async fn a_command_over_the_memory_limit_is_stopped() {
        let processes: std::sync::Arc<Registry> = std::sync::Arc::default();
        let dir = tempfile::tempdir().unwrap();
        let helper = fake_helper(dir.path());
        let env = Env::new();
        let host = Runtime::Host { by: Why::Approval };
        let limit = TimeLimit::new(Duration::from_secs(20));
        let grows = sh("/usr/bin/perl -e 'my $x = \"a\" x 200_000_000; sleep 30'");
        let run = collect(RunSpec {
            helper: &helper,
            runtime: &host,
            spawn: &grows,
            cwd: dir.path(),
            place: RunPlace::Own,
            env: &env,
            timeout: Some(&limit),
            call: None,
            owner: owner(&processes),
        });
        let watch = async {
            loop {
                processes.due().await;
                processes.look(100_000_000).await;
            }
        };
        let (_, end) = tokio::select! {
            end = run => end,
            () = watch => unreachable!(),
        };
        let RunEnd::OverMemory { over, survived } = end else {
            panic!("{end:?}")
        };
        assert!(over.usage.bytes > 100_000_000);
        assert!(over.to_string().contains("perl"), "{over}");
        assert_eq!(survived, []);
    }
}
