//! Project apps as every caller uses them (`crate::project_apps`): planning a start from the project's configuration,
//! starting it once what the user must decide is decided, ending a session's, opening one for the user, and ending what a killed
//! daemon left. Asking the user is the agent channel's (`agent/project_apps.rs`).

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::{Deserialize, Serialize};

use super::Daemon;
use crate::{
    agent::{PiShell, Runtime, Why, host_env},
    config::tables::project_apps::ProjectAppDefinition,
    launch::{self, SessionRuntime, basis::Basis},
    project::place::{CheckoutPlace, PlaceRefusal},
    project_apps::{
        self, Driven, Job, Logs, Opens, Permission, Phase, Place, ProjectApp, Refused, ShownProjectApp, Spec, Starts,
    },
    session::{Holds, SessionCmd, SessionKey, lock},
    state::{Decision, FoundSource, KeptProjectApp, State, TrustRow},
    trust::{NotCovered, TrustState},
};

/// What a start is asked with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectAppStart {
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
pub enum ProjectAppAction {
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

/// Why a project app isn't started, or doesn't do what's asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProjectAppRefusal {
    #[error("the session ended")]
    Ended,
    #[error("the project's configuration can't be used: {message}")]
    Configuration { message: String },
    #[error("the project has no app {name:?}; it has {}", listed(known))]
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
        true => "none (they're described in `[apps.<name>]` of .piton/config.toml)".into(),
        false => known.join(", "),
    }
}

impl From<Refused> for ProjectAppRefusal {
    fn from(refused: Refused) -> Self {
        ProjectAppRefusal::Refused {
            message: refused.to_string(),
        }
    }
}

fn failed(e: impl std::fmt::Display) -> ProjectAppRefusal {
    ProjectAppRefusal::Failed { message: e.to_string() }
}

/// Keeps that the user always allows `spec` on the host in the repository `found`, unless trust changed after `since`, and
/// says what the run goes by.
fn keep_always(state: &State, spec: &Spec, found: FoundSource, since: u64) -> Result<Permission, ProjectAppRefusal> {
    let Spec { name, definition, .. } = spec;
    match state.allow_project_app_host(found, name, definition, since) {
        Ok(true) => {
            crate::log!(
                "project app {name}: always allowed on the host for {}",
                spec.source.display()
            );
            Ok(Permission::Always(found))
        }
        Ok(false) => Err(ProjectAppRefusal::Refused {
            message: format!("the user's answer about trust changed meanwhile: start {name} again"),
        }),
        // The answer holds for this start whether or not it's kept.
        Err(e) => {
            crate::log!("project app {name}: couldn't keep the user's answer: {e}");
            Ok(Permission::Once)
        }
    }
}

/// A start that can be made, and what the user decides first.
#[derive(Debug, Clone)]
pub struct ProjectAppPlan {
    pub spec: Spec,
    /// The checkout it was planned for, with the repositories there.
    pub place: CheckoutPlace,
    /// What lets it run where it runs, once the user said yes to what's asked.
    pub permission: Permission,
    /// The live run it replaces.
    pub replaces: Option<Holder>,
    pub asks: Option<Asks>,
}

/// Why the user is asked before a start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asks {
    /// It would run on the host.
    Host(AlwaysOffer),
    /// It would stop another session's run.
    Replace,
    HostAndReplace(AlwaysOffer),
}

/// Whether the user can always allow an app on the host: only where its project's own files count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlwaysOffer {
    Offered,
    /// They don't trust the repository, or weren't asked yet about what's in it now.
    NotTrusted,
    /// Piton didn't make the worker, so it shares no answer of its project's.
    UnknownClone,
}

/// What a start on the host goes by, in a sandboxed session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HostAnswer {
    /// The user always allows it, and that counts here.
    Always,
    /// They're asked.
    Ask(AlwaysOffer),
}

impl Daemon {
    /// The project's apps, by name, as `session`'s project describes them.
    pub fn project_app_definitions(
        &self,
        source: &Path,
    ) -> Result<BTreeMap<String, ProjectAppDefinition>, ProjectAppRefusal> {
        let configuration = |message: String| ProjectAppRefusal::Configuration { message };
        let table = self
            .project_config(source)
            .map_err(configuration)?
            .apps
            .map_err(|e| configuration(e.to_string()))?;
        table
            .definitions()
            .map_err(|issue| configuration(format!("{}: {}", issue.key, issue.reason)))
    }

    /// `session`'s checkout as it is now, or that the session ended.
    fn project_app_workspace(&self, session: SessionKey) -> Result<(CheckoutPlace, SessionRuntime), ProjectAppRefusal> {
        let handle = self.session(session).ok_or(ProjectAppRefusal::Ended)?;
        let shared = handle.snapshot();
        let record = self.records.get(session).ok_or(ProjectAppRefusal::Ended)?;
        let place = self.record_place(&record).map_err(failed)?;
        Ok((place, shared.runtime))
    }

    /// What `session`'s project describes.
    pub fn session_project_app_definitions(
        &self,
        session: SessionKey,
    ) -> Result<BTreeMap<String, ProjectAppDefinition>, ProjectAppRefusal> {
        let (place, _) = self.project_app_workspace(session)?;
        self.project_app_definitions(place.source())
    }

    /// That what was planned before a wait is still what its session's project describes, in the very repositories it was
    /// planned for: what the user saw, or allowed earlier, was that.
    fn confirm_project_app(&self, plan: &ProjectAppPlan) -> Result<SessionRuntime, ProjectAppRefusal> {
        let ProjectAppPlan { spec, place: then, .. } = plan;
        let (place, runtime) = self.project_app_workspace(spec.session)?;
        if self.project_app_definitions(place.source())?.get(&spec.name) != Some(&spec.definition) {
            return Err(ProjectAppRefusal::Refused {
                message: format!("{}'s definition changed meanwhile: start it again", spec.name),
            });
        }
        if place.checkout() != then.checkout() {
            return Err(failed(PlaceRefusal::Replaced {
                path: spec.checkout.clone(),
            }));
        }
        // Last: what was read above was read by these paths.
        then.confirm().map_err(failed)?;
        Ok(runtime)
    }

    /// Whether what the user always allows counts in `place`, as its project's own files do.
    fn always_offer(&self, place: &CheckoutPlace) -> Result<AlwaysOffer, ProjectAppRefusal> {
        let trust = self.place_files_trust(place).map_err(failed)?;
        Ok(match (trust.pi_trusts(), &trust.repository.state) {
            (true, _) => AlwaysOffer::Offered,
            (
                false,
                TrustState::NotCovered {
                    why: NotCovered::UnknownClone,
                    ..
                },
            ) => AlwaysOffer::UnknownClone,
            (
                false,
                TrustState::NotCovered {
                    why: NotCovered::UnclearSettings { .. },
                    ..
                }
                | TrustState::NothingToTrust
                | TrustState::Trusted { .. }
                | TrustState::Declined { .. }
                | TrustState::Needed { .. },
            ) => AlwaysOffer::NotTrusted,
        })
    }

    /// What lets a sandboxed session run `definition` as the app `name` on the host, for the repository `found` at `place`'s
    /// source.
    fn host_answer(
        &self,
        place: &CheckoutPlace,
        found: FoundSource,
        name: &str,
        definition: &ProjectAppDefinition,
    ) -> Result<HostAnswer, ProjectAppRefusal> {
        let offer = self.always_offer(place)?;
        let kept = lock(&self.state)
            .project_app_host_allowed(found, name, definition)
            .map_err(failed)?;
        Ok(match (kept, offer) {
            (true, AlwaysOffer::Offered) => HostAnswer::Always,
            (false, AlwaysOffer::Offered) | (_, AlwaysOffer::NotTrusted | AlwaysOffer::UnknownClone) => {
                HostAnswer::Ask(offer)
            }
        })
    }

    /// Resolves and checks a start. Nothing is started, and no place is taken. A folder that can't be recorded is refused: a
    /// run nobody can name would outlive a killed daemon unknown.
    pub fn plan_project_app(
        &self,
        session: SessionKey,
        start: &ProjectAppStart,
    ) -> Result<ProjectAppPlan, ProjectAppRefusal> {
        let (place, runtime) = self.project_app_workspace(session)?;
        let source = place.source().to_path_buf();
        let mut definitions = self.project_app_definitions(&source)?;
        let Some(definition) = definitions.remove(&start.name) else {
            return Err(ProjectAppRefusal::Unknown {
                name: start.name.clone(),
                known: definitions.into_keys().collect(),
            });
        };
        let seed = start
            .seed
            .as_deref()
            .map(|seed| project_apps::seed_file(seed, place.checkout(), &source))
            .transpose()
            .map_err(|e| ProjectAppRefusal::Seed { message: e.to_string() })?;
        let found = self.project_of(&place).map_err(failed)?;
        let (host, permission, asks_host) = match runtime {
            SessionRuntime::Host => (true, Permission::NotNeeded, None),
            SessionRuntime::Sandbox if definition.needs_host || start.on_host => {
                match self.host_answer(&place, found, &start.name, &definition)? {
                    HostAnswer::Always => (true, Permission::Always(found), None),
                    HostAnswer::Ask(offer) => (true, Permission::Once, Some(offer)),
                }
            }
            SessionRuntime::Sandbox => (false, Permission::NotNeeded, None),
        };
        let folder = lock(&self.state).checkout_folder(&place, found).map_err(failed)?;
        let spec = Spec {
            id: project_apps::new_id(&start.name),
            session,
            name: start.name.clone(),
            folder,
            source,
            checkout: place.checkout().to_path_buf(),
            host,
            ports: self.project_apps.free_ports(&definition.ports).map_err(failed)?,
            definition,
            seed,
        };
        let holder = self.project_apps.holder(&spec);
        let own = holder.as_ref().is_some_and(|holder| holder.spec.session == session);
        let holder = holder.map(|holder| self.holder_of(&holder));
        let asks = match (&holder, start.replace, own) {
            (Some(_), false, true) => {
                return Err(ProjectAppRefusal::Yours {
                    name: start.name.clone(),
                });
            }
            (Some(holder), false, false) => {
                return Err(ProjectAppRefusal::Held {
                    name: start.name.clone(),
                    holder: holder.clone(),
                });
            }
            (Some(_), true, false) => Some(asks_host.map_or(Asks::Replace, Asks::HostAndReplace)),
            (Some(_), true, true) | (None, _, _) => asks_host.map(Asks::Host),
        };
        Ok(ProjectAppPlan {
            spec,
            place,
            permission,
            replaces: holder,
            asks,
        })
    }

    fn holder_of(&self, run: &ProjectApp) -> Holder {
        Holder {
            id: run.spec.id.clone(),
            session: run.spec.session,
            title: self.records.get(run.spec.session).and_then(|record| record.title),
            checkout: run.spec.checkout.clone(),
        }
    }

    /// The user always allows this run on the host, for exactly this definition in this repository: keeps that, and says
    /// what the run goes by now.
    pub fn always_allow_project_app(&self, plan: &ProjectAppPlan) -> Result<Permission, ProjectAppRefusal> {
        let ProjectAppPlan { spec, place, .. } = plan;
        // An answer about trust that comes from here on is newer than this one.
        let since = lock(&self.state).trust_changes();
        let found = self.project_of(place).map_err(failed)?;
        match self.always_offer(place)? {
            AlwaysOffer::Offered => {}
            AlwaysOffer::NotTrusted | AlwaysOffer::UnknownClone => {
                return Err(ProjectAppRefusal::Refused {
                    message: format!("the project isn't trusted any more: start {} again", spec.name),
                });
            }
        }
        self.confirm_project_app(plan)?;
        keep_always(&lock(&self.state), spec, found, since)
    }

    /// That `plan` still holds, and may still run where it's to run.
    fn confirm_start(&self, plan: &ProjectAppPlan) -> Result<(), ProjectAppRefusal> {
        let runtime = self.confirm_project_app(plan)?;
        let ProjectAppPlan {
            spec,
            place,
            permission,
            ..
        } = plan;
        let allowed = match (permission, runtime) {
            (Permission::NotNeeded, SessionRuntime::Host) | (Permission::Once, _) => true,
            (Permission::NotNeeded, SessionRuntime::Sandbox) => !spec.host,
            (Permission::Always(found), _) => match self.host_answer(place, *found, &spec.name, &spec.definition)? {
                HostAnswer::Always => true,
                HostAnswer::Ask(_) => false,
            },
        };
        match allowed {
            // Again: the answer was read by these paths.
            true => place.confirm().map_err(failed),
            false => Err(ProjectAppRefusal::Refused {
                message: format!("{} isn't allowed on the host any more: start it again", spec.name),
            }),
        }
    }

    /// Ends the runs the user always allowed on the host, where that ended with the trust that `row` keeps: with a reset
    /// (no `decision`) and a no the project's, with a yes those of its other repositories (`State::set_trust`). To be
    /// called once that's recorded: a run that's about to begin is among them, since it's claimed before its answer is read.
    pub(super) fn end_always_allowed(&self, row: TrustRow, decision: Option<Decision>) {
        let changed = match row {
            TrustRow::Source(changed) => changed,
            TrustRow::Folder(_) | TrustRow::Fnox(_) => return,
        };
        for (run, source) in self.project_apps.always_allowed() {
            let same = source.folder == changed.folder;
            let ends = match decision {
                None | Some(Decision::Declined) => same || source.project == changed.project,
                Some(Decision::Trusted) => !same && source.project == changed.project,
            };
            if ends {
                crate::log!(
                    "project app {}: not allowed on the host any more, so it ends",
                    run.spec.name
                );
                run.no_longer_allowed();
            }
        }
    }

    /// Starts a planned run the user said yes to, when they were asked, stopping the one it replaces. Returns as it begins.
    pub async fn begin_project_app(
        self: &Arc<Self>,
        plan: ProjectAppPlan,
    ) -> Result<Arc<ProjectApp>, ProjectAppRefusal> {
        let spec = &plan.spec;
        // Only the run the user was told of: another that took the place meanwhile is refused below.
        if let Some(replaced) = &plan.replaces
            && let Some(holder) = self.project_apps.holder(spec)
            && holder.spec.id == replaced.id
        {
            holder.stop().await;
        }
        self.confirm_start(&plan)?;
        let (session, name) = (spec.session, spec.name.clone());
        // The place first, then where it runs: a session that ends in between ends this run too, or answers neither.
        let (run, driven) = self
            .project_apps
            .claim(spec.clone(), plan.permission)
            .map_err(|holder| ProjectAppRefusal::Held {
                name,
                holder: self.holder_of(&holder),
            })?;
        // After the last wait: what was planned still holds, and so does what lets it run there.
        let job = self.project_app_job(&run).await;
        let job = job.and_then(|job| self.confirm_start(&plan).map(|()| job));
        let job = match job {
            Ok(job) => job,
            Err(refusal) => {
                self.project_apps.withdraw(&run.spec.id);
                return Err(refusal);
            }
        };
        crate::log!(
            "session {session}: project app {} starts {} in {}",
            run.spec.name,
            if run.spec.host { "on the host" } else { "in the sandbox" },
            run.spec.checkout.display()
        );
        // Kept before anything runs, so nothing it starts can be left behind unknown.
        self.keep_project_app(&run.spec, &[]);
        self.tell_project_apps(session);
        let Driven { now, asked } = driven;
        let mut changes = now.subscribe();
        tokio::spawn(project_apps::drive(job, asked, now));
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
                    daemon.forget_kept_project_app(&id);
                }
                daemon.tell_project_apps(session);
            }
        });
        Ok(run)
    }

    async fn project_app_job(self: &Arc<Self>, run: &ProjectApp) -> Result<Job, ProjectAppRefusal> {
        let handle = self.session(run.spec.session).ok_or(ProjectAppRefusal::Ended)?;
        let (reply, place) = tokio::sync::oneshot::channel();
        let asked = SessionCmd::ProjectAppPlace {
            host: run.spec.host,
            logs: run.logs.clone(),
            reply,
        };
        handle.tx.send(asked).map_err(|_| ProjectAppRefusal::Ended)?;
        let place = place.await.map_err(|_| ProjectAppRefusal::Ended)?;
        let (logs, starts) = (run.logs.clone(), run.starts.clone());
        self.job_in(run.spec.clone(), place, handle.basis.clone(), logs, starts)
            .map_err(failed)
    }

    fn job_in(
        self: &Arc<Self>,
        spec: Spec,
        place: Place,
        basis: Arc<Basis>,
        logs: Arc<Logs>,
        starts: Arc<Starts>,
    ) -> Result<Job, launch::LaunchError> {
        let daemon = Arc::downgrade(self);
        Ok(Job {
            session: spec.session,
            name: spec.name.clone(),
            definition: spec.definition.clone(),
            checkout: spec.checkout.clone(),
            basis,
            starts,
            place,
            variables: spec.variables(),
            address: spec.address(),
            helper: launch::helper()?,
            processes: self.processes.clone(),
            logs,
            keep: Box::new(move |processes| {
                if let Some(daemon) = daemon.upgrade() {
                    daemon.keep_project_app(&spec, processes);
                }
            }),
        })
    }

    fn keep_project_app(&self, spec: &Spec, processes: &[(i32, u64)]) {
        let run = KeptProjectApp {
            spec: spec.clone(),
            processes: processes.to_vec(),
        };
        if let Err(e) = lock(&self.state).put_project_app(&run) {
            crate::log!("project app {}: can't keep it: {e}", spec.name);
        }
    }

    fn forget_kept_project_app(&self, id: &str) {
        if let Err(e) = lock(&self.state).delete_project_app(id) {
            crate::log!("project apps: can't forget one that ended: {e}");
        }
    }

    /// Hands `session` its runs as they are now.
    fn tell_project_apps(&self, session: SessionKey) {
        if let Some(handle) = self.session(session) {
            let _ = handle
                .tx
                .send(SessionCmd::ProjectApps(self.session_project_apps(session)));
        }
    }

    /// `session`'s pi ended: its runs end, each by its `stop`.
    pub(super) async fn end_project_apps(&self, session: SessionKey) {
        let runs = self.project_apps.of_session(session);
        self.project_apps.end_session(session).await;
        // Here too: the daemon may exit before the runs' own tasks get to it.
        for run in runs {
            self.forget_kept_project_app(&run.spec.id);
        }
    }

    /// `session`'s run `name`, live or over.
    pub fn project_app(&self, session: SessionKey, name: &str) -> Result<Arc<ProjectApp>, ProjectAppRefusal> {
        self.project_apps
            .find(session, name)
            .ok_or_else(|| ProjectAppRefusal::NotRunning { name: name.to_string() })
    }

    /// `session`'s runs, as the apps show them.
    pub fn session_project_apps(&self, session: SessionKey) -> Vec<ShownProjectApp> {
        self.project_apps
            .of_session(session)
            .iter()
            .map(|run| run.shown())
            .collect()
    }

    /// What the user does to a run in the apps. A reset returns as it begins; the context line says how it goes on.
    pub async fn act_on_project_app(
        &self,
        session: SessionKey,
        name: &str,
        action: ProjectAppAction,
    ) -> Result<(), ProjectAppRefusal> {
        match action {
            ProjectAppAction::Stop => {
                self.project_app(session, name)?.stop().await;
                Ok(())
            }
            ProjectAppAction::Reset => Ok(self.project_app(session, name)?.reset().await?),
            ProjectAppAction::Open => self.open_project_app(session, name).await,
        }
    }

    /// Opens a ready run for the user, on this Mac: its address in their browser, or its app.
    async fn open_project_app(&self, session: SessionKey, name: &str) -> Result<(), ProjectAppRefusal> {
        let refused = |message: String| ProjectAppRefusal::Refused { message };
        let run = self.project_app(session, name)?;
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
    pub(super) async fn end_left_project_apps(self: &Arc<Self>) {
        let left = match lock(&self.state).project_apps() {
            Ok(left) => left,
            Err(e) => {
                crate::log!("project apps: can't read the ones left behind: {e}");
                return;
            }
        };
        let ends = left.into_iter().map(|KeptProjectApp { spec, processes }| async move {
            crate::log!("project app {}: ending what a stopped daemon left of it", spec.name);
            self.processes
                .end_left(spec.session, spec.definition.launch.to_string(), &processes)
                .await;
            let id = spec.id.clone();
            if spec.definition.stop.is_some() {
                let logs = Arc::<Logs>::default();
                match self.left_job(spec, logs).await {
                    Ok(job) => project_apps::stop_left(job).await,
                    Err(e) => crate::log!("project app {id}: its `stop` didn't run: {e}"),
                }
            }
            self.forget_kept_project_app(&id);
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
        let checkout = self.left_run_place(spec.folder, &spec.source, &spec.checkout)?;
        let launch = self.prepare_session(&checkout, runtime).await?;
        let basis = Basis::before_fnox(&checkout, &launch.trust, &launch.config.paths.home)?;
        basis.stands()?;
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
        self.job_in(spec, place, basis, logs, Arc::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{project::place::tests::Disk, project_apps::tests::spec};

    /// Kept, the run goes by it. Not kept since trust changed, nothing starts. One that can't be written is for this start.
    #[test]
    fn what_a_run_goes_by_once_the_user_always_allows_it() {
        let disk = Disk::new();
        let path = disk.root.join("piton.db");
        let state = State::open(&path).unwrap();
        let app = CheckoutPlace::at(&disk.repository("app")).unwrap();
        let found = state.source_found(app.repository()).unwrap();
        let spec = spec(1, "/w/a", "");
        let kept = |state: &State| state.project_app_host_allowed(found, "web", &spec.definition).unwrap();
        let since = state.trust_changes();
        assert_eq!(keep_always(&state, &spec, found, since), Ok(Permission::Always(found)));
        assert!(kept(&state));
        state.reset_trust(TrustRow::Source(found)).unwrap();
        let refused = keep_always(&state, &spec, found, since);
        assert!(matches!(refused, Err(ProjectAppRefusal::Refused { .. })), "{refused:?}");
        assert!(!kept(&state));
        // Another program holds the database.
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let since = state.trust_changes();
        assert_eq!(keep_always(&state, &spec, found, since), Ok(Permission::Once));
        drop(other);
        assert!(!kept(&state), "the next start asks");
    }
}
