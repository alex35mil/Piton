//! App runs as every caller uses them (`crate::app_runs`): planning a start from the project's configuration, starting
//! it once what the user must decide is decided, ending a session's, opening one for the user, and ending what a killed
//! daemon left. Asking the user is the agent channel's (`agent/app_runs.rs`).

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::{Deserialize, Serialize};

use super::Daemon;
use crate::{
    agent::{PiShell, Runtime, Why, host_env},
    app_runs::{self, AppRun, Driven, Job, Logs, Opens, Phase, Place, Refused, ShownAppRun, Spec},
    config::tables::app_runs::AppRunDefinition,
    launch::{self, SessionRuntime},
    project::place::CheckoutPlace,
    session::{Holds, SessionCmd, SessionKey, lock},
    state::KeptAppRun,
};

/// What a start is asked with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRunStart {
    pub name: String,
    /// A seed file, from the checkout's top folder.
    pub seed: Option<String>,
    /// On the host, though its definition doesn't need it.
    pub on_host: bool,
    /// Take the place of the live run that holds it.
    pub replace: bool,
}

/// What the user does to a run in the apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppRunAction {
    Stop,
    Reset,
    /// On this Mac, whichever device asks.
    Open,
}

/// The live run a start can't run beside.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Holder {
    pub id: String,
    pub session: SessionKey,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub checkout: PathBuf,
}

impl std::fmt::Display for Holder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.title {
            Some(title) => write!(f, "the session \"{title}\"")?,
            None => write!(f, "session {}", self.session)?,
        }
        write!(f, " ({})", self.checkout.display())
    }
}

/// Why an app run isn't started, or doesn't do what's asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AppRunRefusal {
    #[error("the session ended")]
    Ended,
    #[error("the project's configuration can't be used: {message}")]
    Configuration { message: String },
    #[error("the project has no app run {name:?}; it has {}", listed(known))]
    Unknown { name: String, known: Vec<String> },
    #[error("{message}")]
    Seed { message: String },
    #[error("{name} already runs in this session; pass `replace` to start it over")]
    Yours { name: String },
    #[error(
        "{name} is held by {holder}. Only one can run at a time. Pass `replace` only when the user wants this one \
         instead: Piton asks them before it stops the other"
    )]
    Held { name: String, holder: Holder },
    #[error("{name} doesn't run in this session")]
    NotRunning { name: String },
    #[error("{message}")]
    Refused { message: String },
    #[error("{message}")]
    Failed { message: String },
}

fn listed(known: &[String]) -> String {
    match known.is_empty() {
        true => "none (they're described in `[app_runs.<name>]` of .piton/config.toml)".into(),
        false => known.join(", "),
    }
}

impl From<Refused> for AppRunRefusal {
    fn from(refused: Refused) -> Self {
        AppRunRefusal::Refused {
            message: refused.to_string(),
        }
    }
}

fn failed(e: impl std::fmt::Display) -> AppRunRefusal {
    AppRunRefusal::Failed { message: e.to_string() }
}

/// A start that can be made, and what the user decides first.
#[derive(Debug, Clone)]
pub struct AppRunPlan {
    pub spec: Spec,
    /// The live run it replaces.
    pub replaces: Option<Holder>,
    pub asks: Option<Asks>,
}

/// Why the user is asked before a start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asks {
    /// It would run on the host.
    Host,
    /// It would stop another session's run.
    Replace,
    HostAndReplace,
}

impl Daemon {
    /// The project's app runs, by name, as `session`'s project describes them.
    pub fn app_run_definitions(&self, source: &Path) -> Result<BTreeMap<String, AppRunDefinition>, AppRunRefusal> {
        let configuration = |message: String| AppRunRefusal::Configuration { message };
        let table = self
            .project_config(source)
            .map_err(configuration)?
            .app_runs
            .map_err(|e| configuration(e.to_string()))?;
        table
            .definitions()
            .map_err(|issue| configuration(format!("{}: {}", issue.key, issue.reason)))
    }

    /// `session`'s checkout as it is now, or that the session ended.
    fn app_run_workspace(&self, session: SessionKey) -> Result<(CheckoutPlace, SessionRuntime), AppRunRefusal> {
        let handle = self.session(session).ok_or(AppRunRefusal::Ended)?;
        let shared = handle.snapshot();
        let record = self.records.get(session).ok_or(AppRunRefusal::Ended)?;
        let place = self.record_place(&record).map_err(failed)?;
        Ok((place, shared.runtime))
    }

    /// What `session`'s project describes.
    pub fn session_app_run_definitions(
        &self,
        session: SessionKey,
    ) -> Result<BTreeMap<String, AppRunDefinition>, AppRunRefusal> {
        let (place, _) = self.app_run_workspace(session)?;
        self.app_run_definitions(place.source())
    }

    /// Resolves and checks a start. Nothing is started, and no place is taken. A folder that can't be recorded is refused: a
    /// run nobody can name would outlive a killed daemon unknown.
    pub fn plan_app_run(&self, session: SessionKey, start: &AppRunStart) -> Result<AppRunPlan, AppRunRefusal> {
        let (place, runtime) = self.app_run_workspace(session)?;
        let source = place.source().to_path_buf();
        let mut definitions = self.app_run_definitions(&source)?;
        let Some(definition) = definitions.remove(&start.name) else {
            return Err(AppRunRefusal::Unknown {
                name: start.name.clone(),
                known: definitions.into_keys().collect(),
            });
        };
        let seed = start
            .seed
            .as_deref()
            .map(|seed| app_runs::seed_file(seed, place.checkout(), &source))
            .transpose()
            .map_err(|e| AppRunRefusal::Seed { message: e.to_string() })?;
        let (host, asks_host) = match runtime {
            SessionRuntime::Host => (true, false),
            SessionRuntime::Sandbox if definition.needs_host || start.on_host => {
                let allowed = lock(&self.state)
                    .app_run_host_allowed(&source, &start.name, &definition)
                    .map_err(failed)?;
                (true, !allowed)
            }
            SessionRuntime::Sandbox => (false, false),
        };
        let folder = lock(&self.state).checkout_folder(&place).map_err(failed)?;
        let spec = Spec {
            id: app_runs::new_id(&start.name),
            session,
            name: start.name.clone(),
            folder,
            source,
            checkout: place.checkout().to_path_buf(),
            host,
            ports: self.app_runs.free_ports(&definition.ports).map_err(failed)?,
            definition,
            seed,
        };
        let holder = self.app_runs.holder(&spec);
        let own = holder.as_ref().is_some_and(|holder| holder.spec.session == session);
        let holder = holder.map(|holder| self.holder_of(&holder));
        let asks = match (&holder, start.replace, own) {
            (Some(_), false, true) => {
                return Err(AppRunRefusal::Yours {
                    name: start.name.clone(),
                });
            }
            (Some(holder), false, false) => {
                return Err(AppRunRefusal::Held {
                    name: start.name.clone(),
                    holder: holder.clone(),
                });
            }
            (Some(_), true, false) if asks_host => Some(Asks::HostAndReplace),
            (Some(_), true, false) => Some(Asks::Replace),
            (Some(_), true, true) | (None, _, _) => asks_host.then_some(Asks::Host),
        };
        Ok(AppRunPlan {
            spec,
            replaces: holder,
            asks,
        })
    }

    fn holder_of(&self, run: &AppRun) -> Holder {
        Holder {
            id: run.spec.id.clone(),
            session: run.spec.session,
            title: self.records.get(run.spec.session).and_then(|record| record.title),
            checkout: run.spec.checkout.clone(),
        }
    }

    /// Always allows this run on the host, for exactly this definition.
    pub fn always_allow_app_run_host(&self, spec: &Spec) {
        let kept = lock(&self.state).allow_app_run_host(&spec.source, &spec.name, &spec.definition);
        match kept {
            Ok(()) => crate::log!(
                "app run {}: always allowed on the host for {}",
                spec.name,
                spec.source.display()
            ),
            // The answer holds for this start whether or not it's kept.
            Err(e) => crate::log!("app run {}: couldn't keep the user's answer: {e}", spec.name),
        }
    }

    /// Starts a planned run, stopping the one it replaces. Returns as it begins.
    pub async fn begin_app_run(self: &Arc<Self>, plan: AppRunPlan) -> Result<Arc<AppRun>, AppRunRefusal> {
        let AppRunPlan { spec, replaces, .. } = plan;
        // Only the run the user was told of: another that took the place meanwhile is refused below.
        if let Some(replaced) = &replaces
            && let Some(holder) = self.app_runs.holder(&spec)
            && holder.spec.id == replaced.id
        {
            holder.stop().await;
        }
        let (session, name) = (spec.session, spec.name.clone());
        // The place first, then where it runs: a session that ends in between ends this run too, or answers neither.
        let (run, driven) = self.app_runs.claim(spec).map_err(|holder| AppRunRefusal::Held {
            name,
            holder: self.holder_of(&holder),
        })?;
        let job = match self.app_run_job(&run).await {
            Ok(job) => job,
            Err(refusal) => {
                self.app_runs.withdraw(&run.spec.id);
                return Err(refusal);
            }
        };
        crate::log!(
            "session {session}: app run {} starts {} in {}",
            run.spec.name,
            if run.spec.host { "on the host" } else { "in the sandbox" },
            run.spec.checkout.display()
        );
        // Kept before anything runs, so nothing it starts can be left behind unknown.
        self.keep_app_run(&run.spec, &[]);
        self.tell_app_runs(session);
        let Driven { now, asked } = driven;
        let mut changes = now.subscribe();
        tokio::spawn(app_runs::drive(job, asked, now));
        let (daemon, id) = (Arc::downgrade(self), run.spec.id.clone());
        tokio::spawn(async move {
            // Ends with the run's task.
            while changes.changed().await.is_ok() {
                let over = match changes.borrow_and_update().state.phase() {
                    Phase::Busy | Phase::Ready => false,
                    Phase::Over => true,
                };
                let Some(daemon) = daemon.upgrade() else { return };
                if over {
                    daemon.forget_kept_app_run(&id);
                }
                daemon.tell_app_runs(session);
            }
        });
        Ok(run)
    }

    async fn app_run_job(self: &Arc<Self>, run: &AppRun) -> Result<Job, AppRunRefusal> {
        let handle = self.session(run.spec.session).ok_or(AppRunRefusal::Ended)?;
        let (reply, place) = tokio::sync::oneshot::channel();
        let asked = SessionCmd::AppRunPlace {
            host: run.spec.host,
            logs: run.logs.clone(),
            reply,
        };
        handle.tx.send(asked).map_err(|_| AppRunRefusal::Ended)?;
        let place = place.await.map_err(|_| AppRunRefusal::Ended)?;
        self.job_in(run.spec.clone(), place, run.logs.clone()).map_err(failed)
    }

    fn job_in(self: &Arc<Self>, spec: Spec, place: Place, logs: Arc<Logs>) -> Result<Job, launch::LaunchError> {
        let daemon = Arc::downgrade(self);
        Ok(Job {
            session: spec.session,
            name: spec.name.clone(),
            definition: spec.definition.clone(),
            checkout: spec.checkout.clone(),
            place,
            variables: spec.variables(),
            address: spec.address(),
            helper: launch::helper()?,
            processes: self.processes.clone(),
            logs,
            keep: Box::new(move |processes| {
                if let Some(daemon) = daemon.upgrade() {
                    daemon.keep_app_run(&spec, processes);
                }
            }),
        })
    }

    fn keep_app_run(&self, spec: &Spec, processes: &[(i32, u64)]) {
        let run = KeptAppRun {
            spec: spec.clone(),
            processes: processes.to_vec(),
        };
        if let Err(e) = lock(&self.state).put_app_run(&run) {
            crate::log!("app run {}: can't keep it: {e}", spec.name);
        }
    }

    fn forget_kept_app_run(&self, id: &str) {
        if let Err(e) = lock(&self.state).delete_app_run(id) {
            crate::log!("app runs: can't forget one that ended: {e}");
        }
    }

    /// Hands `session` its runs as they are now.
    fn tell_app_runs(&self, session: SessionKey) {
        if let Some(handle) = self.session(session) {
            let _ = handle.tx.send(SessionCmd::AppRuns(self.session_app_runs(session)));
        }
    }

    /// `session`'s pi ended: its runs end, each by its `stop`.
    pub(super) async fn end_app_runs(&self, session: SessionKey) {
        let runs = self.app_runs.of_session(session);
        self.app_runs.end_session(session).await;
        // Here too: the daemon may exit before the runs' own tasks get to it.
        for run in runs {
            self.forget_kept_app_run(&run.spec.id);
        }
    }

    /// `session`'s run `name`, live or over.
    pub fn app_run(&self, session: SessionKey, name: &str) -> Result<Arc<AppRun>, AppRunRefusal> {
        self.app_runs
            .find(session, name)
            .ok_or_else(|| AppRunRefusal::NotRunning { name: name.to_string() })
    }

    /// `session`'s runs, as the apps show them.
    pub fn session_app_runs(&self, session: SessionKey) -> Vec<ShownAppRun> {
        self.app_runs
            .of_session(session)
            .iter()
            .map(|run| run.shown())
            .collect()
    }

    /// What the user does to a run in the apps. A reset returns as it begins; the context line says how it goes on.
    pub async fn act_on_app_run(
        &self,
        session: SessionKey,
        name: &str,
        action: AppRunAction,
    ) -> Result<(), AppRunRefusal> {
        match action {
            AppRunAction::Stop => {
                self.app_run(session, name)?.stop().await;
                Ok(())
            }
            AppRunAction::Reset => Ok(self.app_run(session, name)?.reset().await?),
            AppRunAction::Open => self.open_app_run(session, name).await,
        }
    }

    /// Opens a ready run for the user, on this Mac: its address in their browser, or its app.
    async fn open_app_run(&self, session: SessionKey, name: &str) -> Result<(), AppRunRefusal> {
        let refused = |message: String| AppRunRefusal::Refused { message };
        let run = self.app_run(session, name)?;
        match run.phase() {
            Phase::Ready => {}
            Phase::Busy | Phase::Over => return Err(refused(format!("{name} isn't ready"))),
        }
        let target: std::ffi::OsString = match run.spec.opens() {
            None => return Err(refused(format!("{name} has nothing to open"))),
            Some(Opens::Running) => return Ok(run.bring_to_front()?),
            Some(Opens::Address(url)) => url.into(),
            Some(Opens::App(app)) => {
                // The real bundle, which must be the checkout's: the agent can put a link there.
                let real = std::fs::canonicalize(&app).map_err(|e| refused(format!("{}: {e}", app.display())))?;
                let checkout = std::fs::canonicalize(&run.spec.checkout).map_err(failed)?;
                match real.starts_with(&checkout) {
                    true => real.into(),
                    false => return Err(refused(format!("{} leads out of the checkout", app.display()))),
                }
            }
        };
        let opened = tokio::process::Command::from(crate::processes::command("/usr/bin/open"))
            .arg("--")
            .arg(target)
            .output()
            .await
            .map_err(|e| failed(crate::processes::open_files::explain(&e)))?;
        match opened.status.success() {
            true => Ok(()),
            false => Err(failed(String::from_utf8_lossy(&opened.stderr).trim())),
        }
    }

    /// Ends the runs a daemon before this one was killed with: what still runs of each, then its `stop`, where and with
    /// what the run had. Before any session resumes.
    pub(super) async fn end_left_app_runs(self: &Arc<Self>) {
        let left = match lock(&self.state).app_runs() {
            Ok(left) => left,
            Err(e) => {
                crate::log!("app runs: can't read the ones left behind: {e}");
                return;
            }
        };
        let ends = left.into_iter().map(|KeptAppRun { spec, processes }| async move {
            crate::log!("app run {}: ending what a stopped daemon left of it", spec.name);
            self.processes
                .end_left(spec.session, spec.definition.launch.to_string(), &processes)
                .await;
            let id = spec.id.clone();
            if spec.definition.stop.is_some() {
                let logs = Arc::<Logs>::default();
                match self.left_job(spec, logs).await {
                    Ok(job) => app_runs::stop_left(job).await,
                    Err(e) => crate::log!("app run {id}: its `stop` didn't run: {e}"),
                }
            }
            self.forget_kept_app_run(&id);
        });
        futures_util::future::join_all(ends).await;
    }

    /// Where a left run's `stop` runs: resolved again as for a session in its checkout. A sandboxed run's is only ever a
    /// sandbox.
    async fn left_job(self: &Arc<Self>, spec: Spec, logs: Arc<Logs>) -> Result<Job, launch::LaunchError> {
        let runtime = match spec.host {
            true => SessionRuntime::Host,
            false => SessionRuntime::Sandbox,
        };
        let checkout = self.left_run_place(&spec.source, &spec.checkout)?;
        let launch = self.prepare_session(&checkout, runtime).await?;
        let (runtime, env) = match launch.prepared {
            launch::Prepared::Host { env, .. } => (Runtime::Host { by: Why::Approval }, env),
            launch::Prepared::Sandbox(sandboxed) => (Runtime::Session(sandboxed.commands.session), sandboxed.env),
        };
        let place = Place {
            runtime,
            shell: PiShell::read(&env, &launch.config.paths.home, &spec.checkout),
            env: host_env(&env),
            holds: Holds::default(),
        };
        self.job_in(spec, place, logs)
    }
}
