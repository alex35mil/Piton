//! Project apps: a project's app running from one checkout, as `[apps.<name>]` describes it
//! (`config/model/tables/project_apps.rs`). The daemon owns each run; it belongs to the session that started it and ends
//! with it. It knows nothing about how an app is shown.
//!
//! - [`state`]: where a run is, and what can happen to it.
//! - [`driver`]: a run's task: its commands, whether it's ready, what's asked of it, and ending what it started.
//! - [`logs`]: what its commands printed.
//! - [`ready`]: whether its address answers.
//! - [`xcode`]: the reloader of an app Piton builds and keeps up to date (`crate::xcode_app`).
//!
//! This file has the runs there are ([`ProjectApps`]) and what makes one take another's place.

mod driver;
mod logs;
mod ready;
mod state;
mod xcode;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use serde::Serialize;
use tokio::sync::{mpsc, oneshot, watch};

#[cfg(test)]
pub use self::state::Step;
pub use self::{
    driver::{Ask, Job, Now, Place, Refused, Reloaded, drive, stop_left},
    logs::Logs,
    state::{Phase, State},
    xcode::ShownUpdate,
};
use crate::{
    config::tables::project_apps::{Launch, OncePer, ProjectAppDefinition},
    launch::Env,
    project::identity::FolderId,
    session::{SessionKey, lock},
    state::FoundSource,
};

/// How many of the last lines a failed run shows the user.
const SHOWN_LINES: usize = 12;

/// Everything a run was started with but its environment, which may hold secrets: what the daemon keeps on disk to end
/// it after a crash (`state/project_apps.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    /// Unique among all runs, in letters, digits, and `_`: `PITON_APP`.
    pub id: String,
    pub session: SessionKey,
    pub name: String,
    /// The project folder it runs in. The database keeps this, and reads the two paths from it.
    pub folder: FolderId,
    /// The project's source checkout, whose configuration has the definition.
    pub source: PathBuf,
    pub checkout: PathBuf,
    /// Whether it runs on the host, with no sandbox.
    pub host: bool,
    pub definition: ProjectAppDefinition,
    pub ports: BTreeMap<String, u16>,
    pub seed: Option<PathBuf>,
}

impl Spec {
    /// What its commands get beside the session's environment.
    pub fn variables(&self) -> Env {
        let mut variables: Env = [("PITON_APP".to_string(), self.id.clone())].into();
        if let Some(seed) = &self.seed {
            variables.insert("PITON_SEED".into(), seed.to_string_lossy().into_owned());
        }
        variables.extend(self.ports.iter().map(|(name, port)| (name.clone(), port.to_string())));
        variables
    }

    /// The app's address, once it's ready.
    pub fn address(&self) -> Option<String> {
        self.definition.address(&self.ports)
    }

    /// Whether only one of the two can run at a time: the same run of a project, in one checkout, or anywhere on the Mac
    /// when either says so.
    fn excludes(&self, other: &Spec) -> bool {
        let anywhere = [self, other].iter().any(|spec| match spec.definition.once_per {
            OncePer::Mac => true,
            OncePer::Checkout => false,
        });
        self.source == other.source && self.name == other.name && (anywhere || self.checkout == other.checkout)
    }

    /// What Open opens.
    pub fn opens(&self) -> Option<Opens> {
        match (&self.definition.launch, self.host) {
            // An app the agent built runs outside every sandbox once it's opened: only when the user allowed the host.
            (Launch::Command { app: Some(app), .. }, true) => Some(Opens::App(self.checkout.join(app))),
            (Launch::Command { .. }, _) => self.address().map(Opens::Address),
            (Launch::Xcode(_), true) => Some(Opens::Running),
            (Launch::Xcode(_), false) => None,
        }
    }
}

/// What opens for the user on the Mac.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opens {
    /// In their browser.
    Address(String),
    /// A Mac app's bundle.
    App(PathBuf),
    /// The app the run's reloader opened: it comes to the front.
    Running,
}

/// What lets a run start where its `Spec::host` says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    /// It's in its session's sandbox, or its session is on the host itself.
    NotNeeded,
    /// The user's yes to this run.
    Once,
    /// What they always allow on the host in this repository. The run ends with that answer.
    Always(FoundSource),
}

/// Whether a run may start another of its commands.
#[derive(Debug, Default)]
pub struct Starts(Mutex<Starting>);

#[derive(Debug, Default, PartialEq, Eq)]
pub enum Starting {
    #[default]
    Allowed,
    /// Only its `stop`, which ends it.
    Ended,
}

impl Starts {
    /// None once it's ended. Held while a command starts: what ends it waits for that, so nothing starts afterwards.
    pub fn allowed(&self) -> Option<MutexGuard<'_, Starting>> {
        let starting = lock(&self.0);
        match *starting {
            Starting::Allowed => Some(starting),
            Starting::Ended => None,
        }
    }

    fn end(&self) {
        *lock(&self.0) = Starting::Ended;
    }
}

/// One run, live or over.
pub struct ProjectApp {
    pub spec: Spec,
    pub permission: Permission,
    pub starts: Arc<Starts>,
    pub logs: Arc<Logs>,
    now: watch::Receiver<Now>,
    asks: mpsc::UnboundedSender<Ask>,
}

/// What the task of a claimed run works with.
pub struct Driven {
    pub now: watch::Sender<Now>,
    pub asked: mpsc::UnboundedReceiver<Ask>,
}

impl ProjectApp {
    pub fn now(&self) -> Now {
        self.now.borrow().clone()
    }

    pub fn phase(&self) -> Phase {
        self.now.borrow().state.phase()
    }

    /// Resolves once it's ready or over.
    pub async fn settled(&self) {
        self.until(|phase| match phase {
            Phase::Busy => false,
            Phase::Ready | Phase::Over => true,
        })
        .await;
    }

    /// Its task ended, or never began.
    async fn over(&self) {
        self.until(|phase| match phase {
            Phase::Busy | Phase::Ready => false,
            Phase::Over => true,
        })
        .await;
    }

    async fn until(&self, wanted: impl Fn(Phase) -> bool) {
        let mut now = self.now.clone();
        // An error: its task is gone, and what it last said stands.
        let _ = now.wait_for(|now| wanted(now.state.phase())).await;
    }

    /// Stops it, and waits until nothing of it runs.
    pub async fn stop(&self) {
        let _ = self.asks.send(Ask::Stop);
        self.over().await;
    }

    /// The user took back what lets it run on the host: none of its commands but `stop` starts from now on, and it ends.
    pub fn no_longer_allowed(&self) {
        self.starts.end();
        self.logs.note("stopping: it isn't always allowed on the host any more");
        let _ = self.asks.send(Ask::Stop);
    }

    /// Puts it back to its seed: returns as it begins.
    pub async fn reset(&self) -> Result<(), Refused> {
        let (taken, answer) = oneshot::channel();
        self.ask(Ask::Reset { taken })?;
        answer.await.unwrap_or(Err(Refused::Over))
    }

    /// Brings the app Piton opened to the front.
    pub fn bring_to_front(&self) -> Result<(), Refused> {
        self.ask(Ask::Front)
    }

    /// Reloads it, and returns how that ended; the app keeps running whichever it is.
    pub async fn reload(&self) -> Result<Reloaded, Refused> {
        let (taken, answer) = oneshot::channel();
        let (done, ended) = oneshot::channel();
        self.ask(Ask::Reload { taken, done })?;
        answer.await.unwrap_or(Err(Refused::Over))?;
        ended.await.map_err(|_| Refused::Over)
    }

    fn ask(&self, ask: Ask) -> Result<(), Refused> {
        self.asks.send(ask).map_err(|_| Refused::Over)
    }

    /// The run as the apps show it.
    pub fn shown(&self) -> ShownProjectApp {
        let Now { state, since, update } = self.now();
        let failed = match &state {
            State::Failed { .. } => true,
            State::Preparing
            | State::Seeding
            | State::Starting
            | State::Ready
            | State::Reloading
            | State::Resetting
            | State::Stopping
            | State::Stopped => false,
        };
        ShownProjectApp {
            name: self.spec.name.clone(),
            host: self.spec.host,
            address: self.spec.address(),
            opens: self.spec.opens().is_some(),
            output: failed
                .then(|| self.logs.tail(SHOWN_LINES))
                .filter(|tail| !tail.is_empty()),
            state,
            since,
            update,
        }
    }
}

/// A run in the session's context line.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ShownProjectApp {
    pub name: String,
    pub state: State,
    /// When it got to its state (Unix ms).
    pub since: u64,
    pub host: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Whether the user can open it on the Mac.
    pub opens: bool,
    /// The last lines a failed run printed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// What last became of changed code, for an app Piton keeps up to date.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update: Option<ShownUpdate>,
}

/// The runs there are, oldest first: every live one, and each session's last one of a name once it's over.
#[derive(Default)]
pub struct ProjectApps(Mutex<Vec<Arc<ProjectApp>>>);

impl ProjectApps {
    /// The live run that `spec` can't run beside.
    pub fn holder(&self, spec: &Spec) -> Option<Arc<ProjectApp>> {
        holder(&lock(&self.0), spec)
    }

    /// Takes `spec`'s place, unless a live run holds it. The run is preparing from now on.
    pub fn claim(&self, spec: Spec, permission: Permission) -> Result<(Arc<ProjectApp>, Driven), Arc<ProjectApp>> {
        let mut runs = lock(&self.0);
        if let Some(holder) = holder(&runs, &spec) {
            return Err(holder);
        }
        runs.retain(|run| run.spec.session != spec.session || run.spec.name != spec.name);
        let (sender, now) = watch::channel(Now::new(State::Preparing));
        let (asks, asked) = mpsc::unbounded_channel();
        let run = Arc::new(ProjectApp {
            spec,
            permission,
            starts: Arc::default(),
            logs: Arc::default(),
            now,
            asks,
        });
        runs.push(run.clone());
        Ok((run, Driven { now: sender, asked }))
    }

    /// Forgets a run that never began.
    pub fn withdraw(&self, id: &str) {
        lock(&self.0).retain(|run| run.spec.id != id);
    }

    /// The live runs the user always allows on the host, each with the repository that's for.
    pub fn always_allowed(&self) -> Vec<(Arc<ProjectApp>, FoundSource)> {
        let runs = lock(&self.0);
        runs.iter()
            .filter(|run| live(run))
            .filter_map(|run| match run.permission {
                Permission::Always(source) => Some((run.clone(), source)),
                Permission::NotNeeded | Permission::Once => None,
            })
            .collect()
    }

    pub fn of_session(&self, session: SessionKey) -> Vec<Arc<ProjectApp>> {
        let runs = lock(&self.0);
        runs.iter().filter(|run| run.spec.session == session).cloned().collect()
    }

    /// `session`'s run `name`.
    pub fn find(&self, session: SessionKey, name: &str) -> Option<Arc<ProjectApp>> {
        self.of_session(session).into_iter().find(|run| run.spec.name == name)
    }

    /// Stops every run of `session` and forgets them, once nothing of them runs.
    pub async fn end_session(&self, session: SessionKey) {
        let runs = self.of_session(session);
        futures_util::future::join_all(runs.iter().map(|run| run.stop())).await;
        lock(&self.0).retain(|run| run.spec.session != session);
    }

    /// A free port for each of `names`, none of them another live run's.
    pub fn free_ports(&self, names: &[String]) -> std::io::Result<BTreeMap<String, u16>> {
        let taken: Vec<u16> = lock(&self.0)
            .iter()
            .filter(|run| live(run))
            .flat_map(|run| run.spec.ports.values().copied().collect::<Vec<_>>())
            .collect();
        // Each is held until all are chosen, so no two are the same.
        let mut held = Vec::new();
        let mut ports = BTreeMap::new();
        for name in names {
            let port = loop {
                let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
                let port = listener.local_addr()?.port();
                held.push(listener);
                if !taken.contains(&port) {
                    break port;
                }
            };
            ports.insert(name.clone(), port);
        }
        Ok(ports)
    }
}

fn live(run: &ProjectApp) -> bool {
    match run.phase() {
        Phase::Busy | Phase::Ready => true,
        Phase::Over => false,
    }
}

fn holder(runs: &[Arc<ProjectApp>], spec: &Spec) -> Option<Arc<ProjectApp>> {
    runs.iter().find(|run| live(run) && run.spec.excludes(spec)).cloned()
}

/// A new run's id: `name` in letters, digits, and `_`, so a database can be named after it, and a random part.
pub fn new_id(name: &str) -> String {
    format!("{}_{}", name.replace('-', "_"), crate::agent::random_hex(4))
}

/// Why a seed can't be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SeedError {
    #[error("no seed file at {}", .0.display())]
    Missing(PathBuf),
    #[error("{} is outside this checkout and the project's .piton/.local/", .0.display())]
    Outside(PathBuf),
}

/// The seed file `seed` names, from the checkout's top folder. Its real path must be in the checkout or in the
/// project's `.piton/.local/`: a run on the host reads it, which the agent's sandbox might not.
pub fn seed_file(seed: &str, checkout: &Path, source: &Path) -> Result<PathBuf, SeedError> {
    let path = checkout.join(seed);
    let real = std::fs::canonicalize(&path)
        .ok()
        .filter(|real| real.is_file())
        .ok_or_else(|| SeedError::Missing(path.clone()))?;
    let inside = [checkout.to_path_buf(), source.join(crate::project::SHARED_PATH)]
        .iter()
        .filter_map(|root| std::fs::canonicalize(root).ok())
        .any(|root| real.starts_with(root));
    match inside {
        true => Ok(real),
        false => Err(SeedError::Outside(path)),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::config::tables::project_apps::tests::definition;

    pub fn spec(session: SessionKey, checkout: &str, more: &str) -> Spec {
        Spec {
            id: new_id("web"),
            session,
            name: "web".into(),
            folder: FolderId(1),
            source: "/p/app".into(),
            checkout: checkout.into(),
            host: false,
            definition: definition(&format!("[web]\nstart = 'x'\nstop = 'y'\n{more}")).unwrap(),
            ports: BTreeMap::new(),
            seed: None,
        }
    }

    /// One per checkout, or one per Mac when either says so; another project's run of the same name never counts.
    #[test]
    fn a_place_is_held_by_one_run() {
        let runs = ProjectApps::default();
        let claim = |spec| runs.claim(spec, Permission::NotNeeded);
        let (first, driven) = claim(spec(1, "/w/a", "")).unwrap_or_else(|_| panic!("free"));
        assert!(claim(spec(2, "/w/b", "")).is_ok(), "another checkout");
        let held = claim(spec(3, "/w/a", "")).err().unwrap();
        assert_eq!(held.spec.id, first.spec.id);
        assert!(runs.holder(&spec(3, "/w/c", "once_per = 'mac'\n")).is_some());
        let other = Spec {
            source: "/p/other".into(),
            ..spec(3, "/w/a", "once_per = 'mac'\n")
        };
        assert!(runs.holder(&other).is_none());
        driven.now.send_replace(Now::new(State::Stopped));
        assert!(claim(spec(3, "/w/a", "")).is_ok(), "it's over");
        assert_eq!(runs.of_session(1).len(), 1, "still shown to its session");
        assert!(claim(spec(1, "/w/d", "")).is_ok());
        assert_eq!(runs.of_session(1).len(), 1, "the new one replaces the old");
    }

    #[test]
    fn ports_are_free_and_apart() {
        let runs = ProjectApps::default();
        let names = ["A".to_string(), "B".to_string()];
        let ports = runs.free_ports(&names).unwrap();
        assert_ne!(ports["A"], ports["B"]);
    }

    #[test]
    fn a_seed_is_the_checkout_s_or_the_project_s() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (source, checkout) = (root.join("app"), root.join("app.workers/w"));
        let shared = source.join(crate::project::SHARED_PATH);
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::create_dir_all(checkout.join("seeds")).unwrap();
        for file in [
            checkout.join("seeds/a.toml"),
            shared.join("b.toml"),
            source.join("c.toml"),
            root.join("secret"),
        ] {
            std::fs::write(file, "").unwrap();
        }
        std::os::unix::fs::symlink(root.join("secret"), checkout.join("link")).unwrap();
        let seed = |name: &str| seed_file(name, &checkout, &source);
        assert_eq!(seed("seeds/a.toml"), Ok(checkout.join("seeds/a.toml")));
        assert_eq!(
            seed(&shared.join("b.toml").to_string_lossy()),
            Ok(shared.join("b.toml"))
        );
        for outside in ["../../app/c.toml", "../../secret", "link"] {
            assert_eq!(seed(outside), Err(SeedError::Outside(checkout.join(outside))));
        }
        assert_eq!(seed("seeds"), Err(SeedError::Missing(checkout.join("seeds"))));
    }

    /// An app the agent built opens only while its run is on the host, where the user allowed it.
    #[test]
    fn a_mac_app_opens_only_from_the_host() {
        let mut run = spec(1, "/w/a", "app = 'build/X.app'\n");
        assert_eq!(run.opens(), None);
        run.host = true;
        assert_eq!(run.opens(), Some(Opens::App("/w/a/build/X.app".into())));
    }
}
