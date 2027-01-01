//! Whether the grants of files that aren't the user's own apply: the user's decision, asked before anything is launched
//! there, once per source checkout and once per folder above projects whose settings are in a Git repository.
//!
//! A repository's committed `.piton/config.toml` always restricts; what it grants (`config::GrantEntry`) applies only
//! once the user trusts the repository. The same decision tells pi whether to load the checkout's `.pi/` resources,
//! skills, and the repository's MCP servers (`--approve` / `--no-approve`), so pi's own `trust.json` is never used or
//! written. The decision is kept in the state database, by project, so workers share it.
//!
//! An answer holds for the very repository it was given for (`project::repository`), or the ones a folder's settings come
//! from, never for a path: another one there, a copy or a fresh clone included, is asked about again, and so is the same one
//! anywhere else. It counts only for what was shown, which it names by its number. A worker shares its source's only when
//! it's the clone Piton made ([`NotCovered`]).
//!
//! A project's local files are the user's own unless they came with its repository (`config::LocalOrigin`): then they're
//! read as its committed file, and one seen there once stays so, whatever Git has later. [`WorkspaceTrust`] holds a
//! workspace's decisions, and makes the [`KeptGrants`] every resolution follows.
//!
//! With `[trust] reconfirm = "never"` (the default) a trusted repository stays trusted whatever its grants become; with
//! `"on-change"` only the grants the user trusted apply, and a launch that finds new ones asks again.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    config::{
        Approval, ConfigError, GitNotRun, GrantEntry, GrantFilter, Grants, KeptGrants, Known, LocalOrigin, Owner,
        Paths, Reach, ReadFrom, Reconfirm, TrustAbout, TrustInputs, TrustRead, TrustSubject, WorkspaceInputs,
    },
    launch::fnox_files::Question,
    project::{Workspace, repository::Repository},
    state::{Decision, State, StateError, TrustAnswer, TrustKey, TrustRecord, TrustRow},
};

/// What's recorded about whose settings count: the state database, open in the daemon or read-only.
pub trait Recorded {
    fn answer(&self, key: TrustKey<'_>) -> Result<TrustAnswer, StateError>;
    /// What's known about the local file `file` of the repository `source`.
    fn local_file(&self, file: &Path, source: &Repository) -> Result<Known, StateError>;
}

impl Recorded for State {
    fn answer(&self, key: TrustKey<'_>) -> Result<TrustAnswer, StateError> {
        self.trust(key)
    }

    fn local_file(&self, file: &Path, source: &Repository) -> Result<Known, StateError> {
        State::local_file(self, file, source)
    }
}

/// The daemon's: each lookup holds the database by itself, since what's read in between may take a while.
impl Recorded for std::sync::Mutex<State> {
    fn answer(&self, key: TrustKey<'_>) -> Result<TrustAnswer, StateError> {
        crate::session::lock(self).trust(key)
    }

    fn local_file(&self, file: &Path, source: &Repository) -> Result<Known, StateError> {
        State::local_file(&crate::session::lock(self), file, source)
    }
}

/// The state database at a path, read-only.
pub struct ReadOnly<'a>(pub &'a Path);

impl Recorded for ReadOnly<'_> {
    fn answer(&self, key: TrustKey<'_>) -> Result<TrustAnswer, StateError> {
        crate::state::read_trust(self.0, key)
    }

    fn local_file(&self, file: &Path, source: &Repository) -> Result<Known, StateError> {
        crate::state::read_local_file(self.0, file, source)
    }
}

/// What pi loads from a checkout only when the project is trusted, relative to the checkout (pi's docs, "Resources
/// protected by project trust").
const PI_RESOURCES: &[&str] = &[
    ".pi/settings.json",
    ".pi/mcp.json",
    ".pi/extensions",
    ".pi/skills",
    ".pi/prompts",
    ".pi/themes",
    ".pi/SYSTEM.md",
    ".pi/APPEND_SYSTEM.md",
    ".agents/skills",
];

/// What a folder above a project adds to pi beyond its settings.
const FOLDER_RESOURCES: &[&str] = &[".agents/skills"];

/// What trusting a repository lets in, beyond its grants: shown in the question, never fingerprinted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resources {
    /// pi's resources present in the checkout, by path relative to it.
    pub pi: Vec<String>,
    /// The servers of the repository's `.piton/mcp.json`.
    pub mcp_servers: Vec<String>,
}

impl Resources {
    pub fn of(inputs: &TrustInputs) -> Self {
        let resources = match inputs.about {
            TrustAbout::Repository => PI_RESOURCES,
            TrustAbout::Folder => FOLDER_RESOURCES,
            TrustAbout::Fnox { .. } => &[],
        };
        Self {
            pi: resources
                .iter()
                .filter(|path| inputs.checkout.join(path).symlink_metadata().is_ok())
                .map(|path| (*path).to_string())
                .collect(),
            mcp_servers: inputs.mcp_servers.clone(),
        }
    }

    fn is_empty(&self) -> bool {
        self.pi.is_empty() && self.mcp_servers.is_empty()
    }
}

/// Why the user is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Asked {
    /// They never answered.
    FirstTime,
    /// There are grants they weren't shown.
    NewGrants,
    /// They answered for another repository that was there.
    AnotherRepository,
}

/// Why no answer of the user's can cover something, so nobody is asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NotCovered {
    /// It calls itself the source's worker, but Piton didn't make it.
    UnknownClone,
    /// Nobody can tell which repository the settings are in.
    UnclearSettings { reason: String },
}

/// A repository's trust, decided from its grants, what pi would load, the user's record, and `reconfirm`.
/// Serialized for clients without the filters (what applies is the daemon's business): read back, a filter is
/// `GrantFilter::None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TrustState {
    /// No grants and nothing pi gates, and no decision: nothing to ask. Grants committed later stay out until a launch
    /// asks about them.
    NothingToTrust,
    /// The user trusted it.
    Trusted {
        #[serde(skip, default = "no_grants")]
        filter: GrantFilter,
        grants: Grants,
        resources: Resources,
    },
    /// The user declined: restrictions only, and pi loads nothing of the project's.
    Declined { grants: Grants, resources: Resources },
    /// As if declined, whatever the user answered.
    NotCovered {
        why: NotCovered,
        grants: Grants,
        resources: Resources,
    },
    /// The user must decide before a launch.
    Needed {
        asked: Asked,
        grants: Grants,
        resources: Resources,
        /// The grants beyond what the user trusted (every grant when never asked).
        added: Grants,
        /// What applies until they answer: what they trusted earlier, else nothing.
        #[serde(skip, default = "no_grants")]
        until_answered: GrantFilter,
    },
}

impl TrustState {
    /// By what's in the checkout now.
    pub fn decide(inputs: &TrustInputs, answer: &TrustAnswer) -> Self {
        Self::with(inputs, Resources::of(inputs), answer)
    }

    fn with(inputs: &TrustInputs, resources: Resources, answer: &TrustAnswer) -> Self {
        let grants = inputs.grants.clone();
        let not_covered = match (&inputs.read_from, answer) {
            (ReadFrom::Settings(Err(unclear)), _) => Some(NotCovered::UnclearSettings {
                reason: unclear.to_string(),
            }),
            // Nothing is there to be loaded.
            (ReadFrom::NoProject, _) => return TrustState::NothingToTrust,
            (_, TrustAnswer::UnknownClone) => Some(NotCovered::UnknownClone),
            (_, TrustAnswer::Never | TrustAnswer::ForAnother | TrustAnswer::Given(_)) => None,
        };
        if let Some(why) = not_covered {
            return TrustState::NotCovered { why, grants, resources };
        }
        let (record, first) = match answer {
            TrustAnswer::Given(record) => (Some(record), Asked::FirstTime),
            TrustAnswer::ForAnother => (None, Asked::AnotherRepository),
            TrustAnswer::Never | TrustAnswer::UnknownClone => (None, Asked::FirstTime),
        };
        // What applies only once it was shown, and the answer didn't.
        let unseen: Grants = match record {
            Some(record) => inputs.shown_first.difference(&record.grants).cloned().collect(),
            None => Grants::new(),
        };
        match record {
            None if grants.is_empty() && resources.is_empty() => TrustState::NothingToTrust,
            None => TrustState::Needed {
                asked: first,
                added: grants.clone(),
                grants,
                resources,
                until_answered: GrantFilter::None,
            },
            Some(TrustRecord {
                decision: Decision::Declined,
                ..
            }) => match (&inputs.about, unseen.is_empty()) {
                (TrustAbout::Repository | TrustAbout::Fnox { .. }, false) => TrustState::Needed {
                    asked: Asked::NewGrants,
                    grants,
                    resources,
                    added: unseen,
                    until_answered: GrantFilter::None,
                },
                (TrustAbout::Repository | TrustAbout::Fnox { .. }, true) | (TrustAbout::Folder, _) => {
                    TrustState::Declined { grants, resources }
                }
            },
            Some(TrustRecord {
                decision: Decision::Trusted,
                grants: trusted,
                ..
            }) => match inputs.trust.reconfirm() {
                Reconfirm::Never => match unseen.is_empty() {
                    true => TrustState::Trusted {
                        filter: GrantFilter::All,
                        grants,
                        resources,
                    },
                    false => TrustState::Needed {
                        asked: Asked::NewGrants,
                        until_answered: GrantFilter::Only(grants.difference(&unseen).cloned().collect()),
                        grants,
                        resources,
                        added: unseen,
                    },
                },
                Reconfirm::OnChange => {
                    let added: Grants = grants.difference(trusted).cloned().collect();
                    let filter = GrantFilter::Only(trusted.clone());
                    match added.is_empty() {
                        true => TrustState::Trusted {
                            filter,
                            grants,
                            resources,
                        },
                        false => TrustState::Needed {
                            asked: Asked::NewGrants,
                            grants,
                            resources,
                            added,
                            until_answered: filter,
                        },
                    }
                }
            },
        }
    }

    /// What trusting it lets in, as it was when this was decided.
    fn resources(&self) -> Resources {
        match self {
            TrustState::NothingToTrust => Resources::default(),
            TrustState::Trusted { resources, .. }
            | TrustState::Declined { resources, .. }
            | TrustState::NotCovered { resources, .. }
            | TrustState::Needed { resources, .. } => resources.clone(),
        }
    }

    /// Which grants apply now: for a launch that doesn't ask (a restart), and for every reader outside one.
    pub fn filter(&self) -> GrantFilter {
        match self {
            TrustState::NothingToTrust => GrantFilter::Only(Grants::new()),
            TrustState::Trusted { filter, .. } => filter.clone(),
            TrustState::Declined { .. } | TrustState::NotCovered { .. } => GrantFilter::None,
            TrustState::Needed { until_answered, .. } => until_answered.clone(),
        }
    }

    /// Whether pi loads the project's own resources: `--approve` or `--no-approve`.
    pub fn pi_trusts(&self) -> bool {
        match self {
            TrustState::NothingToTrust | TrustState::Trusted { .. } => true,
            TrustState::Declined { .. } | TrustState::NotCovered { .. } => false,
            TrustState::Needed { until_answered, .. } => match until_answered {
                GrantFilter::All | GrantFilter::Only(_) => true,
                GrantFilter::None => false,
            },
        }
    }
}

fn no_grants() -> GrantFilter {
    GrantFilter::None
}

/// What one decision is about, and where it stands.
#[derive(Debug, Clone)]
pub struct Decided {
    pub inputs: TrustInputs,
    pub state: TrustState,
}

impl Decided {
    /// With what's recorded about it, and the answer that was found.
    fn read(inputs: TrustInputs, recorded: &dyn Recorded) -> Result<(Self, TrustAnswer), StateError> {
        let answer = recorded_for(&inputs, recorded)?;
        let state = TrustState::decide(&inputs, &answer);
        Ok((Self { inputs, state }, answer))
    }

    /// Whether what's recorded now decides the same about what was read then.
    fn stands(&self, recorded: &dyn Recorded) -> Result<bool, StateError> {
        let answer = recorded_for(&self.inputs, recorded)?;
        Ok(TrustState::with(&self.inputs, self.state.resources(), &answer) == self.state)
    }

    /// Whether there was nothing to ask about, and now there is.
    fn gained(&self) -> bool {
        match &self.state {
            TrustState::NothingToTrust => match &self.inputs.read_from {
                ReadFrom::NoProject => false,
                ReadFrom::Checkout { .. } | ReadFrom::Settings(_) => !Resources::of(&self.inputs).is_empty(),
            },
            TrustState::Trusted { .. }
            | TrustState::Declined { .. }
            | TrustState::NotCovered { .. }
            | TrustState::Needed { .. } => false,
        }
    }

    /// Whether the user has to answer about it before a launch.
    pub fn is_open(&self) -> bool {
        match &self.state {
            TrustState::Needed { .. } => true,
            TrustState::NothingToTrust
            | TrustState::Trusted { .. }
            | TrustState::Declined { .. }
            | TrustState::NotCovered { .. } => false,
        }
    }

    /// The question to the user, if there's one. `row` is what an answer names; the daemon makes it before it asks.
    pub fn needed(&self, row: TrustRow) -> Option<TrustNeeded> {
        match &self.state {
            TrustState::Needed {
                asked,
                grants,
                resources,
                added,
                ..
            } => Some(TrustNeeded {
                about: self.inputs.about.subject(),
                source: self.inputs.source.clone(),
                repository: row.number(),
                asked: *asked,
                grants: grants.clone(),
                resources: resources.clone(),
                added: added.clone(),
            }),
            TrustState::NothingToTrust
            | TrustState::Trusted { .. }
            | TrustState::Declined { .. }
            | TrustState::NotCovered { .. } => None,
        }
    }
}

fn recorded_for(inputs: &TrustInputs, recorded: &dyn Recorded) -> Result<TrustAnswer, StateError> {
    match key(inputs) {
        Some(key) => recorded.answer(key),
        None => Ok(TrustAnswer::Never),
    }
}

/// Why a workspace's trust can't be read: nothing is launched then.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    State(#[from] StateError),
}

/// The files and folders that aren't known to be the user's own, before any decision: none of them grants anything.
fn undecided(inputs: &WorkspaceInputs) -> BTreeMap<PathBuf, Owner> {
    let folders = inputs
        .folders
        .iter()
        .map(|folder| (folder.source.clone(), Owner::Folder(GrantFilter::None)));
    let locals = inputs.locals.iter().map(|(file, origin)| {
        let owner = match origin {
            LocalOrigin::User => Owner::User,
            LocalOrigin::Unverified => Owner::Unverified,
            LocalOrigin::Repository | LocalOrigin::Unknown => Owner::Repository(GrantFilter::None),
        };
        (file.clone(), owner)
    });
    folders.chain(locals).collect()
}

/// Who is asked again whether the answers a decision was made from still stand.
#[derive(Clone)]
pub struct Answers(pub std::sync::Arc<dyn Recorded + Send + Sync>);

impl std::fmt::Debug for Answers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Answers")
    }
}

/// Every decision a workspace depends on: the folders above it that need one, farthest first, then its repository, then
/// the fnox files in one.
#[derive(Debug, Clone)]
pub struct WorkspaceTrust {
    pub folders: Vec<Decided>,
    pub repository: Decided,
    /// Whether fnox may use a repository's files for the workspace; `None` when none need an answer.
    pub fnox: Option<Decided>,
    kept: KeptGrants,
    /// The daemon's. None outside it, where nothing is launched.
    answers: Option<Answers>,
    /// Local files seen in the repository now and not before: the daemon keeps them (`State::saw_local_file`).
    pub sighted: Vec<PathBuf>,
    /// The repositories the fnox files were read in: the workspace's, and those around it.
    pub fnox_from: Vec<Repository>,
    /// Where the settings of each folder above came from, those in no repository too.
    pub above: Vec<(PathBuf, Option<crate::project::repository::SettingsSource>)>,
}

impl WorkspaceTrust {
    /// From the workspace's files and what `recorded` holds.
    pub fn read(workspace: &Workspace, paths: &Paths, recorded: &dyn Recorded) -> Result<Self, ReadError> {
        Self::of(&TrustRead::Workspace(workspace), paths, recorded)
    }

    /// The decision about the settings of `folder` alone, with no project below it. None when they're in no repository.
    pub fn folder(folder: &Path, paths: &Paths, recorded: &dyn Recorded) -> Result<Option<Decided>, ReadError> {
        let trust = Self::of(&TrustRead::Folder(folder), paths, recorded)?;
        Ok(trust
            .folders
            .into_iter()
            .find(|decided| decided.inputs.source == folder))
    }

    fn of(read: &TrustRead<'_>, paths: &Paths, recorded: &dyn Recorded) -> Result<Self, ReadError> {
        let failed = std::cell::RefCell::new(None);
        let before = |file: &Path, source: &Repository| match recorded.local_file(file, source) {
            Ok(known) => known,
            Err(e) => {
                failed.replace(Some(e));
                Known::CameWithGit
            }
        };
        let inputs = crate::config::trust_inputs(read, paths, &before)?;
        let sighted = match &inputs.repository.read_from {
            ReadFrom::Checkout { source, .. } => inputs
                .locals
                .iter()
                .filter(|(file, origin)| {
                    *origin == LocalOrigin::Repository && before(file, source) != Known::CameWithGit
                })
                .map(|(file, _)| file.clone())
                .collect(),
            ReadFrom::Settings(_) | ReadFrom::NoProject => Vec::new(),
        };
        if let Some(e) = failed.take() {
            return Err(e.into());
        }

        // Until its decision is known, each file grants nothing: neither may loosen how the next one is asked about.
        let mut owners = undecided(&inputs);
        let mut folders = Vec::new();
        for folder in &inputs.folders {
            let mut folder = folder.clone();
            folder.trust = inputs.trust_table(&KeptGrants::checked(GrantFilter::None, owners.clone()))?;
            let (decided, _) = Decided::read(folder, recorded)?;
            // Nobody was asked about a folder with nothing to ask about: what it gains later isn't the user's.
            let filter = match &decided.state {
                TrustState::NothingToTrust => GrantFilter::None,
                state @ (TrustState::Trusted { .. }
                | TrustState::Declined { .. }
                | TrustState::NotCovered { .. }
                | TrustState::Needed { .. }) => state.filter(),
            };
            owners.insert(decided.inputs.source.clone(), Owner::Folder(filter));
            folders.push(decided);
        }
        let mut repository = inputs.repository.clone();
        repository.trust = inputs.trust_table(&KeptGrants::checked(GrantFilter::None, owners.clone()))?;
        let (repository, answer) = Decided::read(repository, recorded)?;
        let record = match &answer {
            TrustAnswer::Given(record) => Some(record),
            TrustAnswer::Never | TrustAnswer::ForAnother | TrustAnswer::UnknownClone => None,
        };
        // A local file that came with the repository follows the answer that showed it.
        for (file, owner) in &mut owners {
            let shown = || {
                let name = file.file_name()?.to_str()?;
                record?.grants.contains(&GrantEntry::local_file(name)).then_some(())
            };
            if matches!(owner, Owner::Repository(_)) && shown().is_some() {
                *owner = Owner::Repository(repository.state.filter());
            }
        }
        Ok(Self {
            kept: KeptGrants::checked(repository.state.filter(), owners),
            folders,
            repository,
            fnox: None,
            fnox_from: Vec::new(),
            answers: None,
            sighted,
            above: inputs.above,
        })
    }

    /// For what will be launched: with who says later whether it still stands.
    pub fn asked_of(mut self, answers: Answers) -> Self {
        self.answers = Some(answers);
        self
    }

    /// Whether the user's answers still decide the same about what was read then: the repositories, the grants, and what
    /// pi would load. Reads no file of the project, so what an update changes there isn't taken for another answer.
    pub fn stands(&self) -> Result<bool, StateError> {
        let Some(Answers(answers)) = &self.answers else {
            return Ok(false);
        };
        for decided in self.decisions() {
            if !decided.stands(&**answers)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether it decides the same as `earlier`, which was read for the same checkout before: the user's answers, whose
    /// files count, and which repositories they come from.
    pub fn decides_as(&self, earlier: &Self) -> bool {
        let same = |now: &Decided, then: &Decided| {
            now.inputs.about == then.inputs.about && now.inputs.source == then.inputs.source && now.state == then.state
        };
        let above = |(folder, now): &(PathBuf, Option<_>), (before, then): &(PathBuf, Option<_>)| {
            let goes_on = match (now, then) {
                (Some(now), Some(then)) => crate::project::repository::SettingsSource::continues(now, then),
                (None, None) => true,
                (Some(_), None) | (None, Some(_)) => false,
            };
            folder == before && goes_on
        };
        self.kept == earlier.kept
            && self.decisions().count() == earlier.decisions().count()
            && self
                .decisions()
                .zip(earlier.decisions())
                .all(|(now, then)| same(now, then))
            && self.above.len() == earlier.above.len()
            && self
                .above
                .iter()
                .zip(&earlier.above)
                .all(|(now, then)| above(now, then))
            && self.fnox_from.len() == earlier.fnox_from.len()
            && self
                .fnox_from
                .iter()
                .zip(&earlier.fnox_from)
                .all(|(now, then)| now.continues(then))
    }

    /// Whether something pi would load came to where there was nothing to ask about. Only a start asks: pi loads the
    /// project's own files there, and nobody was asked about these.
    pub fn gained(&self) -> bool {
        self.decisions().any(Decided::gained)
    }

    /// With the `question` about the fnox files of `workspace`, and what `recorded` holds for it. `around` is what
    /// `workspace` was in when they were read.
    pub fn with_fnox(
        mut self,
        workspace: &Workspace,
        question: Question,
        around: Vec<Repository>,
        recorded: &dyn Recorded,
    ) -> Result<Self, StateError> {
        let Question { contents, lines } = question;
        let inputs = TrustInputs {
            about: TrustAbout::Fnox {
                contents: contents.hash.clone(),
            },
            source: workspace.path.clone(),
            checkout: workspace.checkout.clone(),
            shown_first: lines.clone(),
            grants: lines,
            trust: Default::default(),
            mcp_servers: Vec::new(),
            read_from: self.repository.inputs.read_from.clone(),
        };
        let (decided, _) = Decided::read(inputs, recorded)?;
        self.kept.fnox = match &decided.state {
            TrustState::Trusted { .. } => Approval::Approved {
                contents: contents.hash,
            },
            TrustState::NothingToTrust
            | TrustState::Declined { .. }
            | TrustState::NotCovered { .. }
            | TrustState::Needed { .. } => Approval::Own,
        };
        self.fnox = Some(decided);
        self.fnox_from = around;
        Ok(self)
    }

    /// Which grants apply now, of every file.
    pub fn filter(&self) -> KeptGrants {
        self.kept.clone()
    }

    /// Whether pi loads the project's own resources: `--approve` or `--no-approve`.
    pub fn pi_trusts(&self) -> bool {
        self.repository.state.pi_trusts()
    }

    /// What the user must answer about next before a launch.
    pub fn open(&self) -> Option<&Decided> {
        self.decisions().find(|decided| decided.is_open())
    }

    /// Every decision, in the order they're asked.
    pub fn decisions(&self) -> impl Iterator<Item = &Decided> {
        self.folders.iter().chain([&self.repository]).chain(&self.fnox)
    }

    /// A workspace with nothing to decide.
    #[cfg(test)]
    pub fn nothing() -> Self {
        let inputs = TrustInputs {
            about: TrustAbout::Repository,
            source: PathBuf::new(),
            checkout: PathBuf::new(),
            grants: Grants::new(),
            shown_first: Grants::new(),
            trust: Default::default(),
            mcp_servers: Vec::new(),
            read_from: ReadFrom::NoProject,
        };
        Self {
            answers: Some(Answers(std::sync::Arc::new(tests::OneAnswer::default()))),
            above: Vec::new(),
            folders: Vec::new(),
            kept: GrantFilter::Only(Grants::new()).into(),
            repository: Decided {
                inputs,
                state: TrustState::NothingToTrust,
            },
            fnox: None,
            fnox_from: Vec::new(),
            sighted: Vec::new(),
        }
    }
}

/// The local files whose whole history was searched, each as it was then. One that changed is searched again, and one whose
/// search isn't done counts as not searched, so a look meanwhile searches too.
#[derive(Debug, Default)]
pub struct Searched(std::sync::Mutex<BTreeMap<PathBuf, FileState>>);

/// A file's inode, size, and modification time.
type FileState = (u64, u64, i64, i64);

/// A history search to do, of a file as it is now.
#[derive(Debug)]
pub struct Search {
    pub file: PathBuf,
    state: FileState,
}

impl Searched {
    /// The search `file` still needs; `None` when it was done, or there's no such file.
    pub fn search(&self, file: &Path) -> Option<Search> {
        use std::os::unix::fs::MetadataExt;
        let entry = file.symlink_metadata().ok()?;
        let state = (entry.ino(), entry.size(), entry.mtime(), entry.mtime_nsec());
        (crate::session::lock(&self.0).get(file) != Some(&state)).then(|| Search {
            file: file.to_path_buf(),
            state,
        })
    }

    /// `search` came to an answer.
    pub fn done(&self, search: Search) {
        crate::session::lock(&self.0).insert(search.file, search.state);
    }
}

/// What a look at a running session's local files found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Looked {
    /// Seen in the repository, now or before.
    pub sighted: Vec<PathBuf>,
    /// Git couldn't say: these count as the repository's for this answer only.
    pub unsure: Vec<PathBuf>,
}

/// Looks at the local files of `source` again, and takes from `kept`, what a running session keeps, the ones that aren't the
/// user's any more. `reach` says how far back Git is asked about a file: its whole history once, when it came or changed.
pub fn look_again(
    kept: &mut KeptGrants,
    source: &Path,
    home: &Path,
    sighted: &dyn Fn(&Path) -> bool,
    reach: &dyn Fn(&Path) -> Reach,
) -> Looked {
    let mut looked = Looked::default();
    for name in crate::config::LOCAL_FILES {
        let file = source.join(crate::config::PITON_DIR).join(name);
        let origin = match sighted(&file) {
            true => Some(LocalOrigin::Repository),
            // Git that couldn't run couldn't say either.
            false => crate::config::local_file(source, name, home, reach(&file)).unwrap_or(Some(LocalOrigin::Unknown)),
        };
        let owner = match origin {
            None | Some(LocalOrigin::User) => continue,
            Some(LocalOrigin::Unverified) => Owner::Unverified,
            Some(LocalOrigin::Repository) => {
                looked.sighted.push(file.clone());
                Owner::Repository(GrantFilter::None)
            }
            Some(LocalOrigin::Unknown) => {
                looked.unsure.push(file.clone());
                Owner::Repository(GrantFilter::None)
            }
        };
        kept.narrow(file, owner);
    }
    looked
}

/// The user saying that a project's local files are theirs, read whole before any of it is kept.
#[derive(Debug)]
pub struct LocalClaim {
    /// The local files, each with whether there's something to claim: one that isn't there, and never was in Git, is looked
    /// at when it comes.
    pub files: Vec<(PathBuf, bool)>,
    /// The repository they're claimed for.
    pub source: Repository,
    /// The project's trust once they're kept.
    pub trust: WorkspaceTrust,
}

/// Why the user can't say it.
#[derive(Debug, thiserror::Error)]
pub enum ClaimRefused {
    #[error("{} is in Git, or leads into a repository: take it out first", .0.display())]
    InGit(PathBuf),
    /// What says so isn't the project's own: it can't speak for it.
    #[error("{} isn't a worker Piton made: say it in the project's own checkout", .0.display())]
    UnknownClone(PathBuf),
    #[error(transparent)]
    GitNotRun(#[from] GitNotRun),
    #[error(transparent)]
    Read(#[from] ReadError),
}

/// What's recorded, as it will be once the claim is kept.
struct Claimed<'a> {
    files: &'a [(PathBuf, bool)],
    recorded: &'a dyn Recorded,
}

impl Recorded for Claimed<'_> {
    fn answer(&self, key: TrustKey<'_>) -> Result<TrustAnswer, StateError> {
        self.recorded.answer(key)
    }

    fn local_file(&self, file: &Path, source: &Repository) -> Result<Known, StateError> {
        match self.files.iter().find(|(claimed, _)| claimed == file) {
            Some((_, true)) => Ok(Known::Claimed),
            Some((_, false)) => Ok(Known::Nothing),
            None => self.recorded.local_file(file, source),
        }
    }
}

impl LocalClaim {
    /// For `workspace`'s project, over what `recorded` holds. Keeps nothing.
    pub fn read(workspace: &Workspace, paths: &Paths, recorded: &dyn Recorded) -> Result<Self, ClaimRefused> {
        let (source, home) = (workspace.source(), &paths.home);
        let looked = Repository::at(source).map_err(|e| {
            ReadError::from(ConfigError::Read {
                path: source.to_path_buf(),
                source: e,
            })
        })?;
        let files = crate::config::LOCAL_FILES.map(|name| (name, source.join(crate::config::PITON_DIR).join(name)));
        for (name, file) in &files {
            match crate::config::local_file(source, name, home, Reach::Now)? {
                Some(LocalOrigin::Repository | LocalOrigin::Unknown) => return Err(ClaimRefused::InGit(file.clone())),
                None | Some(LocalOrigin::User | LocalOrigin::Unverified) => {}
            }
        }
        let mut claimed = Vec::new();
        for (name, file) in files {
            let nothing_known = !file.exists()
                && crate::config::new_local_file(source, name, home, Reach::History)? != LocalOrigin::Repository;
            claimed.push((file, !nothing_known));
        }
        let files = claimed;
        let trust = WorkspaceTrust::read(
            workspace,
            paths,
            &Claimed {
                files: &files,
                recorded,
            },
        )?;
        match &trust.repository.state {
            TrustState::NotCovered {
                why: NotCovered::UnknownClone,
                ..
            } => return Err(ClaimRefused::UnknownClone(workspace.checkout.clone())),
            TrustState::NothingToTrust
            | TrustState::Trusted { .. }
            | TrustState::Declined { .. }
            | TrustState::Needed { .. }
            | TrustState::NotCovered {
                why: NotCovered::UnclearSettings { .. },
                ..
            } => {}
        }
        // Read from the repository it was all looked up in.
        match &trust.repository.inputs.read_from {
            ReadFrom::Checkout { source: read, .. } if read.continues(&looked) => {}
            ReadFrom::Checkout { .. } | ReadFrom::Settings(_) | ReadFrom::NoProject => {
                return Err(ReadError::from(ConfigError::replaced(source)).into());
            }
        }
        // Git got it since the look above.
        match trust.sighted.first() {
            Some(file) => Err(ClaimRefused::InGit(file.clone())),
            None => Ok(Self {
                files,
                source: looked,
                trust,
            }),
        }
    }
}

/// What a launch was refused with: the user must decide first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustNeeded {
    pub about: TrustSubject,
    /// The source checkout, the folder above the project, or the workspace fnox's files are for.
    pub source: PathBuf,
    /// The number of the repository it's about, or of the ones the folder's settings come from: what the answer names.
    pub repository: u64,
    pub asked: Asked,
    pub grants: Grants,
    pub resources: Resources,
    pub added: Grants,
}

impl std::fmt::Display for TrustNeeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let source = self.source.display();
        let what = describe(&self.grants, &self.resources, &self.added);
        let another = match self.asked {
            Asked::FirstTime | Asked::NewGrants => "",
            Asked::AnotherRepository => " (it isn't the repository you answered for before)",
        };
        match self.about {
            TrustSubject::Repository => write!(
                f,
                "{source} needs your trust before a launch{another}: {what}; answer with `piton trust allow {source}` or `piton \
                 trust deny {source}`"
            ),
            TrustSubject::Folder => write!(
                f,
                "the settings of {source} are in a Git repository, so Piton can't tell whether they're yours: they need \
                 your trust before a launch{another}: {what}; answer with `piton trust allow --folder {source}` or `piton trust \
                 deny --folder {source}`"
            ),
            TrustSubject::Fnox => write!(
                f,
                "fnox files for {source} are in a Git repository, and say where your secrets go and what fnox runs: they \
                 need your trust before a launch. See them with `piton trust status --fnox {source}`; answer with `piton \
                 trust allow --fnox {source}` or `piton trust deny --fnox {source}`"
            ),
        }
    }
}

/// One line for a message: how many grants (and which are new) and what pi would load.
fn describe(grants: &Grants, resources: &Resources, added: &Grants) -> String {
    let mut parts = Vec::new();
    match (grants.len(), added.len()) {
        (0, _) => {}
        (all, new) if new == all => parts.push(format!("{all} committed grant(s)")),
        (all, new) => parts.push(format!("{new} new of {all} committed grant(s)")),
    }
    if !resources.pi.is_empty() {
        parts.push(format!("pi's project files ({})", resources.pi.join(", ")));
    }
    if !resources.mcp_servers.is_empty() {
        parts.push(format!("MCP servers ({})", resources.mcp_servers.join(", ")));
    }
    parts.join(", ")
}

/// Why a decision can't be recorded.
#[derive(Debug, thiserror::Error)]
pub enum DecideError {
    /// The repository, or its grants, changed after the user was shown them: they never trust what they didn't see.
    /// `repository` is the number of the one there now.
    #[error("{} or its grants changed since you were asked; ask again", .checkout.display())]
    Changed {
        checkout: PathBuf,
        repository: u64,
        state: Box<TrustState>,
    },
    #[error(transparent)]
    State(#[from] crate::state::StateError),
}

/// Where the decision about `inputs` is kept. None when no answer can be about them.
fn key(inputs: &TrustInputs) -> Option<TrustKey<'_>> {
    match (&inputs.about, &inputs.read_from) {
        (TrustAbout::Fnox { contents }, ReadFrom::Checkout { source, clone }) => Some(TrustKey::Fnox {
            source,
            clone: clone.as_ref(),
            contents,
        }),
        (TrustAbout::Repository | TrustAbout::Folder, ReadFrom::Checkout { source, clone }) => {
            Some(TrustKey::Repository {
                source,
                clone: clone.as_ref(),
            })
        }
        (_, ReadFrom::Settings(Ok(settings))) => Some(TrustKey::Folder {
            path: &inputs.source,
            settings,
        }),
        (_, ReadFrom::Settings(Err(_)) | ReadFrom::NoProject) => None,
    }
}

/// What the user was shown when they answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub repository: u64,
    pub grants: Grants,
}

/// A decision to record, checked against what the user was shown: it must be what's there now, `row` with `inputs`.
pub fn record(
    state: &crate::state::State,
    inputs: &TrustInputs,
    row: TrustRow,
    decision: Decision,
    shown: &Shown,
) -> Result<TrustState, DecideError> {
    let now = || Decided::read(inputs.clone(), state).map(|(decided, _)| decided.state);
    if shown.grants != inputs.grants || shown.repository != row.number() {
        return Err(DecideError::Changed {
            checkout: inputs.source.clone(),
            repository: row.number(),
            state: Box::new(now()?),
        });
    }
    let record = TrustRecord {
        decision,
        grants: inputs.grants.clone(),
        decided_at: crate::session::now_ms(),
    };
    state.set_trust(row, &record)?;
    crate::log!(
        "trust: {} {} ({} grant(s))",
        inputs.source.display(),
        match decision {
            Decision::Trusted => "trusted",
            Decision::Declined => "declined",
        },
        inputs.grants.len()
    );
    Ok(now()?)
}

/// A workspace's trust from the state database at `db`, read-only: for `piton config` and `piton sandbox` outside the
/// daemon. No database means nothing decided.
pub fn read_state(db: &Path, workspace: &Workspace, paths: &Paths) -> Result<WorkspaceTrust, ReadError> {
    WorkspaceTrust::read(workspace, paths, &ReadOnly(db))
}

/// What `piton config` and `piton sandbox` keep: the session's (`facts`), when they run in one, so a session keeps no more
/// than its launch did; otherwise as the state database at `db` says. Where the user's answers can't be read or judged (a
/// broken file may hold `[trust]`), only their own files grant anything, and stderr says why: the callers' own output
/// doesn't.
pub fn current_filter(view: &crate::agent::facts::View, db: &Path, workspace: &Workspace, paths: &Paths) -> KeptGrants {
    match view.grants() {
        Some(kept) => kept.clone(),
        None => read_state(db, workspace, paths).map_or_else(
            |e| {
                eprintln!("piton: can't read your trust decisions, so no repository's grants apply: {e}");
                // A record that can't be read takes the file.
                let before = |file: &Path, source: &Repository| {
                    ReadOnly(db).local_file(file, source).unwrap_or(Known::CameWithGit)
                };
                crate::config::trust_inputs(&TrustRead::Workspace(workspace), paths, &before).map_or_else(
                    |_| KeptGrants::none(),
                    |inputs| KeptGrants::checked(GrantFilter::None, undecided(&inputs)),
                )
            },
            |trust| trust.filter(),
        ),
    }
}

/// [`current_filter`] with the state database the host file names.
pub fn workspace_filter(view: &crate::agent::facts::View, workspace: &Workspace, paths: &Paths) -> KeptGrants {
    current_filter(view, &state_db(paths), workspace, paths)
}

/// The level `piton config set` and saved approvals write for the project at `source`, with where its local file came from.
/// In a session of that project the daemon says, since a session can't read the state.
pub fn repository_level(view: &crate::agent::facts::View, source: &Path, paths: &Paths) -> crate::config::WriteLevel {
    let local = match view {
        crate::agent::facts::View::Session(facts) if facts.workspace.source() == source => {
            crate::agent::facts::local_origin(&crate::agent::facts::Context::current()).unwrap_or(LocalOrigin::Unknown)
        }
        crate::agent::facts::View::Session(_) | crate::agent::facts::View::NoSession => {
            let db = state_db(paths);
            let file = source.join(crate::config::PITON_DIR).join(LOCAL_CONFIG);
            let known = Repository::at(source)
                .ok()
                .and_then(|looked| ReadOnly(&db).local_file(&file, &looked).ok());
            known.map_or(LocalOrigin::Unknown, |known| {
                local_origin(known, source, LOCAL_CONFIG, &paths.home)
            })
        }
    };
    crate::config::WriteLevel::Repository {
        source: source.to_path_buf(),
        local,
    }
}

/// The local file settings are written to.
pub const LOCAL_CONFIG: &str = "config.local.toml";

/// Where `source`'s local file `name` came from, or will have once it's written, as its readers will find.
pub fn local_origin(known: Known, source: &Path, name: &str, home: &Path) -> LocalOrigin {
    let reach = match known {
        Known::CameWithGit => return LocalOrigin::Repository,
        Known::Claimed => Reach::Now,
        Known::Nothing => Reach::History,
    };
    let found = match crate::config::local_file(source, name, home, reach) {
        Ok(None) => crate::config::new_local_file(source, name, home, reach),
        Ok(Some(origin)) => Ok(origin),
        Err(e) => Err(e),
    };
    found.unwrap_or(LocalOrigin::Unknown)
}

/// The state database, from the host file's socket (the daemon's state folder), as the daemon finds it.
pub fn state_db(paths: &crate::config::Paths) -> std::path::PathBuf {
    let host = crate::config::host(paths).unwrap_or_default();
    crate::config::DaemonConfig::new(&host, paths.clone()).state_db()
}

/// The grants, newest first in display order, as lines: the question's list.
pub fn lines(grants: &Grants, added: &Grants) -> Vec<String> {
    grants
        .iter()
        .map(
            |grant: &GrantEntry| match added.contains(grant) && added.len() != grants.len() {
                true => format!("{grant}  (new)"),
                false => grant.to_string(),
            },
        )
        .collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The same answer to everything, until a test sets another.
    pub struct OneAnswer(std::sync::Mutex<TrustAnswer>);

    impl Default for OneAnswer {
        fn default() -> Self {
            Self(std::sync::Mutex::new(TrustAnswer::Never))
        }
    }

    impl OneAnswer {
        pub fn set(&self, answer: TrustAnswer) {
            *crate::session::lock(&self.0) = answer;
        }

        /// The trust read for the checkout at `app` under this answer.
        pub fn trust(self: &std::sync::Arc<Self>, app: &Path) -> WorkspaceTrust {
            let paths = Paths {
                home: "/h".into(),
                global: "/h/global".into(),
            };
            let workspace = Workspace {
                path: app.into(),
                checkout: app.into(),
                relation: crate::project::Relation::Source,
            };
            let trust = WorkspaceTrust::read(&workspace, &paths, &**self).unwrap();
            trust.asked_of(Answers(self.clone()))
        }
    }

    impl Recorded for OneAnswer {
        fn answer(&self, _: TrustKey<'_>) -> Result<TrustAnswer, StateError> {
            Ok(crate::session::lock(&self.0).clone())
        }

        fn local_file(&self, _: &Path, _: &Repository) -> Result<Known, StateError> {
            Ok(Known::Nothing)
        }
    }
    use crate::config::TrustInputs;

    fn grant(name: &str) -> GrantEntry {
        GrantEntry::item("sandbox.presets", name)
    }

    fn inputs(dir: &Path, grants: &[&str], reconfirm: Reconfirm) -> TrustInputs {
        TrustInputs {
            about: TrustAbout::Repository,
            shown_first: Grants::new(),
            source: dir.to_path_buf(),
            checkout: dir.to_path_buf(),
            grants: grants.iter().map(|g| grant(g)).collect(),
            trust: crate::config::TrustTable {
                reconfirm: Some(reconfirm),
            },
            mcp_servers: Vec::new(),
            read_from: ReadFrom::Checkout {
                source: Repository::at(dir).unwrap(),
                clone: None,
            },
        }
    }

    fn answered(decision: Decision, grants: &[&str]) -> TrustAnswer {
        TrustAnswer::Given(TrustRecord {
            decision,
            grants: grants.iter().map(|g| grant(g)).collect(),
            decided_at: 1,
        })
    }

    fn trusted(grants: &[&str]) -> TrustAnswer {
        answered(Decision::Trusted, grants)
    }

    #[test]
    fn nothing_to_trust_keeps_later_grants_out() {
        let dir = tempfile::tempdir().unwrap();
        let state = TrustState::decide(&inputs(dir.path(), &[], Reconfirm::Never), &TrustAnswer::Never);
        assert_eq!(state, TrustState::NothingToTrust);
        assert!(state.pi_trusts());
        assert!(!state.filter().keeps(&grant("rust")), "a grant committed after launch");
    }

    #[test]
    fn what_no_answer_covers_is_declined_and_not_asked_about() {
        let dir = tempfile::tempdir().unwrap();
        let mut inputs = inputs(dir.path(), &["rust"], Reconfirm::Never);
        let check = |state: TrustState, why| {
            assert!(
                matches!(&state, TrustState::NotCovered { why: found, .. } if *found == why),
                "{state:?}"
            );
            assert_eq!((state.filter(), state.pi_trusts()), (GrantFilter::None, false));
        };
        check(
            TrustState::decide(&inputs, &TrustAnswer::UnknownClone),
            NotCovered::UnknownClone,
        );
        let home = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".git"), "gitdir: nowhere\n").unwrap();
        let unclear = crate::config::settings_source(dir.path(), home.path()).unwrap();
        let reason = unclear.as_ref().unwrap_err().to_string();
        inputs.read_from = ReadFrom::Settings(unclear);
        for answer in [TrustAnswer::Never, trusted(&["rust"])] {
            check(
                TrustState::decide(&inputs, &answer),
                NotCovered::UnclearSettings { reason: reason.clone() },
            );
        }
    }

    #[test]
    fn pi_resources_alone_need_a_decision() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".pi/extensions")).unwrap();
        let state = TrustState::decide(&inputs(dir.path(), &[], Reconfirm::Never), &TrustAnswer::Never);
        let TrustState::Needed { resources, added, .. } = &state else {
            panic!("{state:?}")
        };
        assert_eq!(resources.pi, [".pi/extensions"]);
        assert!(added.is_empty());
        assert!(!state.pi_trusts());
    }

    #[test]
    fn never_keeps_trust_whatever_the_grants_become() {
        let dir = tempfile::tempdir().unwrap();
        let state = TrustState::decide(
            &inputs(dir.path(), &["rust", "swift"], Reconfirm::Never),
            &trusted(&["rust"]),
        );
        assert!(matches!(state, TrustState::Trusted { .. }));
        assert_eq!(state.filter(), GrantFilter::All);
    }

    #[test]
    fn on_change_asks_about_added_grants_only() {
        let dir = tempfile::tempdir().unwrap();
        let record = trusted(&["rust", "swift"]);
        // Removing one: still trusted, only what was trusted applies.
        let state = TrustState::decide(&inputs(dir.path(), &["rust"], Reconfirm::OnChange), &record);
        assert!(matches!(state, TrustState::Trusted { .. }), "{state:?}");
        assert!(state.filter().keeps(&grant("rust")));
        // Adding one: asked, with what was trusted applying meanwhile.
        let state = TrustState::decide(&inputs(dir.path(), &["rust", "node"], Reconfirm::OnChange), &record);
        let TrustState::Needed { added, .. } = &state else {
            panic!("{state:?}")
        };
        assert_eq!(added, &[grant("node")].into());
        assert!(state.filter().keeps(&grant("rust")));
        assert!(!state.filter().keeps(&grant("node")));
        assert!(state.pi_trusts());
    }

    #[test]
    fn declined_keeps_every_grant_out() {
        let dir = tempfile::tempdir().unwrap();
        let record = answered(Decision::Declined, &[]);
        let state = TrustState::decide(&inputs(dir.path(), &["rust"], Reconfirm::OnChange), &record);
        assert!(matches!(state, TrustState::Declined { .. }));
        assert_eq!(state.filter(), GrantFilter::None);
        assert!(!state.pi_trusts());
    }

    #[test]
    fn a_decision_is_for_what_was_shown() {
        let dir = tempfile::tempdir().unwrap();
        let db = State::open(&dir.path().join("piton.db")).unwrap();
        let now = inputs(dir.path(), &["rust", "swift"], Reconfirm::Never);
        let row = TrustRow::Source(db.source_found(&Repository::at(dir.path()).unwrap()).unwrap());
        let key = key(&now).unwrap();
        let shown = |repository, grants: &[&str]| Shown {
            repository,
            grants: grants.iter().map(|g| grant(g)).collect(),
        };
        for other in [
            shown(row.number(), &["rust"]),
            shown(row.number() + 1, &["rust", "swift"]),
        ] {
            let refused = record(&db, &now, row, Decision::Trusted, &other);
            assert!(matches!(refused, Err(DecideError::Changed { repository, .. }) if repository == row.number()));
        }
        assert_eq!(db.trust(key).unwrap(), TrustAnswer::Never);
        let state = record(
            &db,
            &now,
            row,
            Decision::Trusted,
            &shown(row.number(), &["rust", "swift"]),
        )
        .unwrap();
        assert!(matches!(state, TrustState::Trusted { .. }));
        let kept = crate::state::read_trust(&dir.path().join("piton.db"), key).unwrap();
        assert_eq!(TrustState::decide(&now, &kept), state);
    }

    /// A home folder with `work/app`, a checkout, and a state of its own.
    struct Place {
        _dir: tempfile::TempDir,
        db: crate::state::State,
        paths: Paths,
        work: PathBuf,
        app: PathBuf,
    }

    const LOCAL: &str = ".piton/config.local.toml";
    const HOST: &str = "[sessions.defaults]\nruntime = \"host\"\n";
    const READ: &str = "[sandbox.filesystem]\n\"/data\" = \"read\"\n\"/closed\" = \"deny\"\n";
    const SERVER: &str = r#"{"mcpServers":{"theirs":{"command":"x"}}}"#;

    impl Place {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let home = std::fs::canonicalize(dir.path()).unwrap();
            let app = home.join("work/app");
            std::fs::create_dir_all(&app).unwrap();
            let place = Place {
                db: crate::state::State::open(&home.join("state/piton.db")).unwrap(),
                paths: Paths {
                    global: home.join(".config/piton"),
                    home: home.clone(),
                },
                work: home.join("work"),
                app,
                _dir: dir,
            };
            place.git(&place.app, &["init", "-q"]);
            place.git(&place.app, &["commit", "-qm", "x", "--allow-empty"]);
            place
        }

        fn git(&self, dir: &Path, args: &[&str]) {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["-c", "user.name=T", "-c", "user.email=t@example.org"])
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }

        fn write(&self, path: PathBuf, text: &str) {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn commit(&self, dir: &Path) {
            self.git(dir, &["add", "-f", ".piton"]);
            self.git(dir, &["commit", "-qm", "x"]);
        }

        fn workspace(&self) -> Workspace {
            Workspace {
                path: self.app.clone(),
                checkout: self.app.clone(),
                relation: crate::project::Relation::Source,
            }
        }

        /// As the daemon reads it: what's seen in the repository is kept.
        fn trust(&self) -> WorkspaceTrust {
            let trust = WorkspaceTrust::read(&self.workspace(), &self.paths, &self.db).unwrap();
            for file in &trust.sighted {
                self.db.saw_local_file(file).unwrap();
            }
            trust
        }

        /// The row of a question, as the daemon makes it.
        fn row(&self, inputs: &TrustInputs) -> TrustRow {
            match &inputs.read_from {
                ReadFrom::Checkout { source, .. } => {
                    let found = self.db.source_found(source).unwrap();
                    match &inputs.about {
                        TrustAbout::Fnox { contents } => self.db.ask_fnox(found, contents).unwrap(),
                        TrustAbout::Repository | TrustAbout::Folder => TrustRow::Source(found),
                    }
                }
                ReadFrom::Settings(settings) => self.db.ask_folder(&inputs.source, settings.as_ref().unwrap()).unwrap(),
                ReadFrom::NoProject => panic!("no project"),
            }
        }

        fn asked(&self) -> Option<TrustNeeded> {
            let trust = self.trust();
            let open = trust.open()?;
            open.needed(self.row(&open.inputs))
        }

        fn answer(&self, decision: Decision) {
            let trust = self.trust();
            let open = trust.open().expect("a question");
            let row = self.row(&open.inputs);
            let needed = open.needed(row).unwrap();
            let shown = Shown {
                repository: needed.repository,
                grants: needed.grants,
            };
            record(&self.db, &open.inputs, row, decision, &shown).unwrap();
        }

        fn claim(&self) -> Result<LocalClaim, ClaimRefused> {
            LocalClaim::read(&self.workspace(), &self.paths, &self.db)
        }

        fn resolved(&self) -> crate::config::Resolved {
            let runtime = crate::config::SessionRuntime::Sandbox;
            crate::config::resolve(&self.workspace(), &self.paths, runtime, &self.trust().filter()).unwrap()
        }

        /// Whether `/data` may be read, whether the default is the host, and whether the server is there. `/closed` is
        /// closed whatever was decided.
        fn applies(&self) -> (bool, bool, bool) {
            let resolved = self.resolved();
            let files = resolved.sandbox.unwrap().filesystem;
            let access = |key: &str| files.get(&crate::config::PathKey::new(key).unwrap()).copied();
            assert_eq!(access("/closed"), Some(crate::config::FileAccess::Deny));
            (
                access("/data").is_some(),
                resolved
                    .sessions
                    .is_ok_and(|s| s.defaults.runtime == Some(crate::config::SessionRuntime::Host)),
                resolved.mcp.unwrap().servers.iter().any(|s| s.name == "theirs"),
            )
        }
    }

    /// What was read counts while the user's answer is what it was: a reset or a no ends it, and the same yes again doesn't.
    #[test]
    fn a_decision_stands_while_its_answer_does() {
        let p = Place::new();
        p.write(p.app.join(".piton/config.toml"), READ);
        p.commit(&p.app);
        p.answer(Decision::Trusted);
        let key = |db: &State, trust: &WorkspaceTrust| db.trust(super::key(&trust.repository.inputs).unwrap()).unwrap();
        let answers = std::sync::Arc::new(OneAnswer::default());
        let trust = p.trust().asked_of(Answers(answers.clone()));
        let now = || answers.set(key(&p.db, &trust));
        now();
        assert!(trust.stands().unwrap());
        assert!(!p.trust().stands().unwrap(), "nobody to ask: it can't be told");
        p.db.reset_trust(p.row(&trust.repository.inputs)).unwrap();
        now();
        assert!(!trust.stands().unwrap());
        p.answer(Decision::Declined);
        now();
        assert!(!trust.stands().unwrap());
        p.db.reset_trust(p.row(&trust.repository.inputs)).unwrap();
        p.answer(Decision::Trusted);
        now();
        assert!(trust.stands().unwrap());
    }

    #[test]
    fn a_folder_above_in_no_repository_is_the_users() {
        let p = Place::new();
        p.write(p.work.join(".piton/config.toml"), &format!("{HOST}{READ}"));
        p.write(p.work.join(".piton/mcp.json"), SERVER);
        assert!(p.asked().is_none());
        assert_eq!(p.applies(), (true, true, true));
    }

    #[test]
    fn a_folder_above_in_a_repository_has_an_answer_of_its_own() {
        let p = Place::new();
        p.write(
            p.work.join(".piton/config.toml"),
            &format!("{HOST}{READ}[trust]\nreconfirm = \"never\"\n"),
        );
        p.write(p.work.join(".piton/mcp.local.json"), SERVER);
        std::fs::create_dir_all(p.work.join(".agents/skills")).unwrap();
        p.git(&p.work, &["init", "-q"]);
        p.write(p.app.join(".piton/config.toml"), "[sandbox]\npresets = [\"rust\"]\n");

        let needed = p.asked().unwrap();
        assert_eq!((needed.about, &needed.source), (TrustSubject::Folder, &p.work));
        let shown: Vec<String> = needed.grants.iter().map(ToString::to_string).collect();
        assert_eq!(
            shown,
            [
                "sandbox.filesystem.\"/data\" = \"read\"",
                "sessions.defaults.runtime = \"host\"",
                "trust.reconfirm = \"never\"",
            ]
        );
        assert_eq!(needed.resources.pi, [".agents/skills"]);
        assert_eq!(needed.resources.mcp_servers, ["theirs"]);
        let skills = |p: &Place| {
            let skills = p.resolved().instructions.unwrap().skills;
            skills.contains(&p.work.join(".agents/skills"))
        };
        assert_eq!((p.applies(), skills(&p)), ((false, false, false), false), "undecided");
        assert!(!p.resolved().left_out[&p.work.join(".piton/config.toml")].is_empty());

        p.answer(Decision::Declined);
        assert_eq!((p.applies(), skills(&p)), ((false, false, false), false), "declined");
        let needed = p.asked().unwrap();
        assert_eq!(
            (needed.about, &needed.source),
            (TrustSubject::Repository, &p.app),
            "then the project"
        );
        p.answer(Decision::Declined);
        assert!(p.asked().is_none());

        let row = p.row(&p.trust().folders[0].inputs);
        p.db.reset_trust(row).unwrap();
        p.answer(Decision::Trusted);
        assert_eq!(
            (p.applies(), skills(&p)),
            ((true, true, true), true),
            "trusted, the project declined"
        );
    }

    /// A folder in a repository with nothing to ask about isn't trusted: what it gains, or hides in a file that can't be
    /// read, is never the user's own.
    #[test]
    fn a_folder_nobody_was_asked_about_adds_nothing() {
        let p = Place::new();
        let file = p.work.join(".piton/mcp.local.json");
        p.write(
            file.clone(),
            r#"{"mcpServers":{"theirs":{"url":"https://x.example"}},"unknown":1}"#,
        );
        p.git(&p.work, &["init", "-q"]);
        let trust = p.trust();
        assert!(trust.open().is_none());
        let launch = crate::config::resolve_launch(&p.workspace(), &p.paths, &trust.filter()).unwrap();
        assert!(!launch.mcp_hosts.files.contains(&file));
        p.write(file, SERVER);
        std::fs::create_dir_all(p.work.join(".agents/skills")).unwrap();
        let runtime = crate::config::SessionRuntime::Sandbox;
        let later = crate::config::resolve(&p.workspace(), &p.paths, runtime, &trust.filter()).unwrap();
        assert!(later.mcp.unwrap().servers.iter().all(|s| s.name != "theirs"));
        let skills = later.instructions.unwrap().skills;
        assert!(!skills.contains(&p.work.join(".agents/skills")));
    }

    /// The host default is never taken from a file that gained it after the answer.
    #[test]
    fn a_trusted_folder_asks_again_before_it_starts_sessions_on_the_host() {
        let p = Place::new();
        p.write(p.work.join(".piton/config.toml"), READ);
        p.git(&p.work, &["init", "-q"]);
        p.answer(Decision::Trusted);
        p.write(p.work.join(".piton/config.toml"), &format!("{HOST}{READ}"));
        let needed = p.asked().unwrap();
        assert_eq!(needed.added, [GrantEntry::host_runtime()].into());
        assert_eq!(p.applies(), (true, false, false), "what was shown applies meanwhile");
        p.answer(Decision::Trusted);
        assert_eq!(p.applies(), (true, true, false));
    }

    /// A folder can't loosen how it's asked about.
    #[test]
    fn a_folder_does_not_say_when_it_is_asked_about() {
        let p = Place::new();
        p.write(
            p.paths.global.join("config.toml"),
            "[trust]\nreconfirm = \"on-change\"\n",
        );
        p.write(p.work.join(".piton/config.toml"), READ);
        p.git(&p.work, &["init", "-q"]);
        p.answer(Decision::Trusted);
        p.write(
            p.work.join(".piton/config.toml"),
            &format!("{READ}[trust]\nreconfirm = \"never\"\n"),
        );
        assert_eq!(p.asked().unwrap().added.len(), 1);
    }

    #[test]
    fn a_local_file_git_does_not_have_is_the_users() {
        let p = Place::new();
        p.write(p.app.join(LOCAL), &format!("{HOST}{READ}"));
        p.write(p.app.join(".piton/mcp.local.json"), SERVER);
        assert!(p.asked().is_none());
        assert_eq!(p.applies(), (true, true, true));
    }

    #[test]
    fn a_local_file_git_has_follows_the_projects_answer() {
        let p = Place::new();
        p.write(p.app.join(LOCAL), READ);
        p.write(p.app.join(".piton/mcp.local.json"), SERVER);
        p.commit(&p.app);
        let needed = p.asked().unwrap();
        assert_eq!(needed.about, TrustSubject::Repository);
        assert!(needed.grants.contains(&GrantEntry::local_file("config.local.toml")));
        assert!(needed.grants.contains(&GrantEntry::local_file("mcp.local.json")));
        assert_eq!(needed.resources.mcp_servers, ["theirs"]);
        assert_eq!(p.applies(), (false, false, false));
        p.answer(Decision::Trusted);
        assert_eq!(p.applies(), (true, false, true));
        // Never the host, trusted or not; what else the file sets still applies.
        p.write(p.app.join(LOCAL), &format!("{HOST}{READ}"));
        assert_eq!(p.applies(), (true, false, true));
        let error = p.resolved().sessions.unwrap_err().to_string();
        assert!(error.contains("sessions.defaults.runtime"), "{error}");
    }

    #[test]
    fn what_was_seen_in_the_repository_stays_the_repositorys() {
        for earlier in [None, Some(Decision::Declined), Some(Decision::Trusted)] {
            let p = Place::new();
            if let Some(decision) = earlier {
                // An answer from before the file came.
                p.write(p.app.join(".piton/config.toml"), "[sandbox]\npresets = [\"rust\"]\n");
                p.answer(decision);
            }
            p.write(p.app.join(LOCAL), &format!("{HOST}{READ}"));
            p.commit(&p.app);
            assert!(p.asked().is_some(), "{earlier:?}: asked, whatever the answer was");
            assert_eq!(p.applies(), (false, false, false), "{earlier:?}");
            p.git(&p.app, &["rm", "-q", "--cached", LOCAL]);
            p.git(&p.app, &["commit", "-qm", "y"]);
            assert_eq!(p.applies(), (false, false, false), "{earlier:?}: Git let go of it");
            p.answer(Decision::Declined);
            assert_eq!(p.applies(), (false, false, false), "{earlier:?}: declined");
            // Forgetting the answer changes nothing; only the user can say it's theirs.
            p.db.reset_trust(p.row(&p.trust().repository.inputs)).unwrap();
            assert_eq!(p.applies(), (false, false, false), "{earlier:?}: forgotten");
            let claim = p.claim().unwrap();
            p.db.claim_local_files(&claim.files, &claim.source).unwrap();
            assert_eq!(p.applies(), (true, true, false), "{earlier:?}: claimed");
            p.commit(&p.app);
            assert_eq!(p.applies(), (false, false, false), "{earlier:?}: in Git again");
        }
    }

    #[test]
    fn a_running_session_loses_a_file_that_comes_with_a_pull() {
        let p = Place::new();
        let launch = p.trust().filter();
        let file = p.app.join(LOCAL);
        let look = |seen: bool| {
            let mut kept = launch.clone();
            let new = look_again(&mut kept, &p.app, &p.paths.home, &|path| seen && path == file, &|_| {
                Reach::Now
            });
            (kept.local(&file), new.sighted)
        };
        assert_eq!(look(false), (Owner::User, vec![]), "none yet");
        p.write(file.clone(), READ);
        assert_eq!(look(false), (Owner::User, vec![]), "the user's");
        p.commit(&p.app);
        let gone = Owner::Repository(GrantFilter::None);
        assert_eq!(look(false), (gone.clone(), vec![file.clone()]));
        p.git(&p.app, &["rm", "-q", "--cached", LOCAL]);
        p.git(&p.app, &["commit", "-qm", "y"]);
        assert_eq!(look(true), (gone.clone(), vec![file.clone()]), "seen before");
        std::fs::write(p.app.join(".git/index"), "broken").unwrap();
        let mut kept = launch.clone();
        let looked = look_again(&mut kept, &p.app, &p.paths.home, &|_| false, &|_| Reach::Now);
        assert_eq!((kept.local(&file), looked.unsure), (gone, vec![file]), "Git can't say");
    }

    const SYNC: &str = "[sync]\nbring_in = \"everything\"\nshare_new_items = true\nothers_issues = \"backlog\"\n";

    /// What's shared is only the user's to say: a file a repository brings along is ignored whatever they trust, and named.
    #[test]
    fn only_the_users_own_files_say_whats_shared() {
        use crate::{
            config::tables::sync::{NotYours, OthersIssues},
            tracker::connection::{ComesIn, Exchange},
        };
        let sync = |p: &Place| {
            let sync = p.resolved().sync.unwrap();
            let ignored: Vec<_> = sync.ignored.into_iter().map(|file| (file.path, file.why)).collect();
            (sync.exchange, ignored)
        };
        let theirs = Exchange {
            comes_in: ComesIn::Everything {
                others_issues: OthersIssues::Backlog,
            },
            share_new_items: true,
        };
        let nothing = Exchange::NARROWEST;
        let trusted = |p: &Place| {
            if p.trust().open().is_some() {
                p.answer(Decision::Trusted);
            }
        };

        // The project's committed file, trusted: also when it's broken there, the user's own counts.
        let p = Place::new();
        let committed = p.app.join(".piton/config.toml");
        p.write(committed.clone(), &format!("{READ}{SYNC}"));
        p.commit(&p.app);
        trusted(&p);
        assert!(p.applies().0, "the rest of the file applies");
        assert_eq!(sync(&p), (nothing, vec![(committed.clone(), NotYours::Committed)]));
        p.write(
            committed.clone(),
            &format!("{READ}[sync]\nshare_new_items = \"everything\"\nnope = 1\n"),
        );
        p.write(p.app.join(LOCAL), "[sync]\nbring_in = \"assigned-to-me\"\n");
        let assigned = Exchange {
            comes_in: ComesIn::AssignedToMe,
            ..nothing
        };
        assert_eq!(sync(&p), (assigned, vec![(committed, NotYours::Committed)]));

        // A local file that came with the repository, in Git and after Git let go of it, until the user says it's theirs.
        let p = Place::new();
        let local = p.app.join(LOCAL);
        p.write(local.clone(), SYNC);
        assert_eq!(sync(&p), (theirs, vec![]), "the user's own");
        p.commit(&p.app);
        trusted(&p);
        let came = vec![(local.clone(), NotYours::CameWithRepository)];
        assert_eq!(sync(&p), (nothing, came.clone()));
        p.git(&p.app, &["rm", "-q", "--cached", LOCAL]);
        p.git(&p.app, &["commit", "-qm", "y"]);
        assert_eq!(sync(&p), (nothing, came.clone()), "its history");
        let claim = |p: &Place| {
            let claim = p.claim().unwrap();
            p.db.claim_local_files(&claim.files, &claim.source).unwrap();
        };
        claim(&p);
        assert_eq!(sync(&p), (theirs, vec![]), "claimed");
        p.commit(&p.app);
        assert_eq!(sync(&p), (nothing, came), "in Git again");

        // What the user said is theirs is so in that repository alone: seen in Git before, or claimed without that.
        for seen in [true, false] {
            let p = Place::new();
            let local = p.app.join(LOCAL);
            p.write(local.clone(), SYNC);
            if seen {
                p.commit(&p.app);
                trusted(&p);
                p.git(&p.app, &["rm", "-q", "--cached", LOCAL]);
                p.git(&p.app, &["commit", "-qm", "y"]);
            }
            claim(&p);
            assert_eq!(sync(&p), (theirs, vec![]), "seen {seen}: claimed");
            let away = p.work.join("away");
            std::fs::rename(&p.app, &away).unwrap();
            p.write(local.clone(), SYNC);
            p.git(&p.app, &["init", "-q"]);
            p.git(&p.app, &["commit", "-qm", "theirs", "--allow-empty"]);
            let came = vec![(local.clone(), NotYours::CameWithRepository)];
            assert_eq!(sync(&p), (nothing, came), "seen {seen}: another repository");
            std::fs::remove_dir_all(&p.app).unwrap();
            std::fs::rename(&away, &p.app).unwrap();
            assert_eq!(sync(&p), (theirs, vec![]), "seen {seen}: the first one is back");
        }

        // A link, wherever it leads, and a folder above the project: the user's own, until it's in a repository.
        let p = Place::new();
        let elsewhere = p.paths.home.join("elsewhere.toml");
        p.write(elsewhere.clone(), SYNC);
        std::fs::create_dir_all(p.app.join(".piton")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, p.app.join(LOCAL)).unwrap();
        assert_eq!(sync(&p), (nothing, vec![(p.app.join(LOCAL), NotYours::CantTell)]));
        for name in ["config.toml", "config.local.toml"] {
            let p = Place::new();
            let above = p.work.join(".piton").join(name);
            p.write(above.clone(), &format!("{READ}{SYNC}"));
            assert_eq!(sync(&p), (theirs, vec![]), "{name}");
            p.git(&p.work, &["init", "-q"]);
            p.answer(Decision::Trusted);
            assert!(p.applies().0, "{name}: the rest of the file applies");
            assert_eq!(sync(&p), (nothing, vec![(above, NotYours::InRepository)]), "{name}");
        }

        // The global files always count, also in a dotfiles repository of the user's own.
        let p = Place::new();
        p.write(p.paths.global.join("config.toml"), SYNC);
        p.git(&p.paths.global, &["init", "-q"]);
        p.git(&p.paths.global, &["add", "."]);
        p.git(&p.paths.global, &["commit", "-qm", "x"]);
        assert_eq!(sync(&p), (theirs, vec![]));
        // Nobody could look: no file but the global ones counts.
        p.write(p.app.join(LOCAL), "[sync]\nbring_in = \"picked\"\n");
        let runtime = crate::config::SessionRuntime::Host;
        let unlooked = crate::config::resolve(&p.workspace(), &p.paths, runtime, &KeptGrants::none()).unwrap();
        assert_eq!(unlooked.sync.unwrap().exchange, theirs);
    }

    /// Its answer is the one with the files claimed, and what's recorded stays until it's kept.
    #[test]
    fn a_claim_is_read_whole_before_it_is_kept() {
        let p = Place::new();
        let file = p.app.join(LOCAL);
        p.write(file.clone(), READ);
        p.commit(&p.app);
        let read = || p.claim();
        assert!(matches!(read(), Err(ClaimRefused::InGit(refused)) if refused == file));
        p.git(&p.app, &["rm", "-q", "--cached", LOCAL]);
        p.git(&p.app, &["commit", "-qm", "y"]);
        p.db.saw_local_file(&file).unwrap();
        let claimed = read().unwrap();
        assert_eq!(claimed.trust.filter().local(&file), Owner::User);
        assert_eq!(
            claimed.files.iter().map(|(_, known)| *known).collect::<Vec<_>>(),
            [true, false]
        );
        assert_eq!(p.db.local_file(&file, &claimed.source).unwrap(), Known::CameWithGit);
        // The last thing read fails: refused, with nothing to undo.
        p.write(p.app.join(".piton/config.toml"), "[broken\n");
        assert!(matches!(read(), Err(ClaimRefused::Read(_))));
    }

    /// A broken file may hold `[trust]`: nothing launches, and only the user's own files count for `piton config`.
    #[test]
    fn a_broken_file_leaves_the_users_own_files() {
        let p = Place::new();
        p.write(p.app.join(".piton/config.toml"), "[broken\n");
        p.write(p.app.join(".piton/mcp.local.json"), SERVER);
        assert!(WorkspaceTrust::read(&p.workspace(), &p.paths, &p.db).is_err());
        let db = p.paths.home.join("state/piton.db");
        let server = || {
            let kept = current_filter(&crate::agent::facts::View::NoSession, &db, &p.workspace(), &p.paths);
            kept.local(&p.app.join(".piton/mcp.local.json"))
        };
        assert_eq!(server(), Owner::User);
        p.commit(&p.app);
        assert_eq!(server(), Owner::Repository(GrantFilter::None));
    }

    /// Outside a session Git and the state say whether the local file may be written.
    #[test]
    fn a_local_file_that_came_with_the_repository_is_not_written() {
        let p = Place::new();
        // A state folder this test's paths name.
        let socket = p.paths.home.join("state/piton.sock");
        p.write(
            p.paths.global.join("config.host.toml"),
            &format!("[development]\nsocket = {:?}\n", socket.display().to_string()),
        );
        let origin = || {
            let level = repository_level(&crate::agent::facts::View::NoSession, &p.app, &p.paths);
            let crate::config::WriteLevel::Repository { local, .. } = level else {
                panic!("{level:?}")
            };
            local
        };
        assert_eq!(origin(), LocalOrigin::User, "none yet");
        p.write(p.app.join(LOCAL), READ);
        assert_eq!(origin(), LocalOrigin::User);
        p.commit(&p.app);
        assert_eq!(origin(), LocalOrigin::Repository);
        p.git(&p.app, &["rm", "-q", "--cached", LOCAL]);
        p.git(&p.app, &["commit", "-qm", "y"]);
        assert_eq!(origin(), LocalOrigin::Repository, "its history");
        std::fs::remove_file(p.app.join(LOCAL)).unwrap();
        assert_eq!(origin(), LocalOrigin::Repository, "before it's written again");
        p.db.saw_local_file(&p.app.join(LOCAL)).unwrap();
        assert_eq!(origin(), LocalOrigin::Repository, "seen before");
    }

    #[test]
    fn a_look_during_a_search_searches_too() {
        let p = Place::new();
        let file = p.app.join(LOCAL);
        let searched = Searched::default();
        assert!(searched.search(&file).is_none(), "nothing there");
        p.write(file.clone(), READ);
        let first = searched.search(&file).unwrap();
        assert!(searched.search(&file).is_some(), "the first isn't done");
        searched.done(first);
        assert!(searched.search(&file).is_none());
        p.write(file.clone(), HOST);
        assert!(searched.search(&file).is_some(), "it changed");
    }

    #[test]
    fn a_state_that_cannot_be_read_is_an_error() {
        let p = Place::new();
        p.write(p.app.join(LOCAL), READ);
        struct Broken;
        impl Recorded for Broken {
            fn answer(&self, _: TrustKey<'_>) -> Result<TrustAnswer, StateError> {
                Err(StateError::Encoding {
                    path: PathBuf::new(),
                    reason: "x".into(),
                })
            }

            fn local_file(&self, _: &Path, _: &Repository) -> Result<Known, StateError> {
                Ok(Known::Nothing)
            }
        }
        assert!(matches!(
            WorkspaceTrust::read(&p.workspace(), &p.paths, &Broken),
            Err(ReadError::State(_))
        ));
    }

    #[test]
    fn an_answer_holds_only_for_the_repository_it_was_given_for() {
        let p = Place::new();
        p.write(p.work.join(".piton/config.toml"), READ);
        p.git(&p.work, &["init", "-q"]);
        p.answer(Decision::Trusted);
        assert_eq!(p.applies(), (true, false, false));
        let git = p.work.join(".git");
        std::fs::rename(&git, p.work.join("first")).unwrap();
        for name in ["one", "two"] {
            std::fs::write(&git, format!("gitdir: {name}\n")).unwrap();
            let trust = p.trust();
            assert!(trust.open().is_none(), "nothing an answer could be kept for");
            assert!(matches!(
                trust.folders[0].state,
                TrustState::NotCovered {
                    why: NotCovered::UnclearSettings { .. },
                    ..
                }
            ));
            assert_eq!(p.applies(), (false, false, false), "its restrictions stay");
        }
        std::fs::remove_file(&git).unwrap();
        p.git(&p.work, &["init", "-q"]);
        let needed = p.asked().unwrap();
        assert_eq!(
            (needed.about, needed.asked),
            (TrustSubject::Folder, Asked::AnotherRepository)
        );
        std::fs::remove_dir_all(&git).unwrap();
        std::fs::rename(p.work.join("first"), &git).unwrap();
        assert_eq!(p.applies(), (true, false, false), "the first one is back");
    }

    #[test]
    fn a_folder_with_only_skills_is_read_without_a_project() {
        let p = Place::new();
        let folder = p.paths.home.join("skills");
        std::fs::create_dir_all(folder.join(".agents/skills")).unwrap();
        let read = || WorkspaceTrust::folder(&folder, &p.paths, &p.db).unwrap();
        assert!(read().is_none(), "in no repository");
        p.git(&folder, &["init", "-q"]);
        let decided = read().unwrap();
        let row = p.row(&decided.inputs);
        let needed = decided.needed(row).unwrap();
        assert_eq!(needed.resources.pi, [".agents/skills"]);
        let shown = Shown {
            repository: needed.repository,
            grants: needed.grants,
        };
        record(&p.db, &decided.inputs, row, Decision::Trusted, &shown).unwrap();
        assert!(matches!(read().unwrap().state, TrustState::Trusted { .. }));
    }

    /// Only files the user writes name hosts the network gate trusts: never one in `.agents`, in a checkout or a worker.
    #[test]
    fn hosts_come_from_the_users_own_files() {
        let p = Place::new();
        for dir in [&p.app, &p.work] {
            p.write(dir.join(".agents/mcp.local.json"), SERVER);
            p.write(dir.join(".piton/mcp.local.json"), SERVER);
        }
        let hosts = |workspace: &Workspace| {
            crate::config::resolve_launch(workspace, &p.paths, &p.trust().filter())
                .unwrap()
                .mcp_hosts
        };
        let global = [p.paths.global.join("mcp.json"), p.paths.global.join("mcp.local.json")];
        let above = p.work.join(".piton/mcp.local.json");
        let own = p.app.join(".piton/mcp.local.json");
        let all = [global.to_vec(), vec![above, own.clone()]].concat();
        assert_eq!(hosts(&p.workspace()).files, all);
        let worker = p.work.join("app.workers/w");
        p.write(worker.join(".agents/mcp.local.json"), SERVER);
        let worker = Workspace {
            path: worker.clone(),
            checkout: worker,
            relation: crate::project::Relation::Worker {
                source: p.app.clone(),
                name: "w".into(),
            },
        };
        assert_eq!(hosts(&worker).files, all);

        let launched = hosts(&p.workspace());
        assert_eq!(launched.local(), own);
        assert!(launched.local_is_own(&p.paths.home));
        p.commit(&p.app);
        assert!(!launched.local_is_own(&p.paths.home), "looked at again when it's read");
        p.git(&p.work, &["init", "-q"]);
        assert_eq!(hosts(&p.workspace()).files, global);
    }

    fn about_fnox(p: &Place, contents: &str, lines: &[&str]) -> WorkspaceTrust {
        let question = Question {
            contents: crate::launch::fnox_files::Contents::for_tests(contents),
            lines: lines.iter().map(|line| GrantEntry::fnox((*line).into())).collect(),
        };
        p.trust()
            .with_fnox(&p.workspace(), question, Vec::new(), &p.db)
            .unwrap()
    }

    /// The answer is for the contents asked about, whatever `[trust] reconfirm` says and whatever was said about the
    /// project.
    #[test]
    fn fnox_files_have_an_answer_for_their_contents() {
        let p = Place::new();
        p.write(p.app.join(".piton/config.toml"), "[sandbox]\npresets = [\"rust\"]\n");
        p.answer(Decision::Trusted);
        let approved = |contents: &str| Approval::Approved {
            contents: contents.into(),
        };
        let asked = about_fnox(&p, "one", &["A goes to b"]);
        let row = |trust: &WorkspaceTrust| p.row(&trust.fnox.as_ref().unwrap().inputs);
        let needed = asked.open().unwrap().needed(row(&asked)).unwrap();
        assert_eq!((needed.about, &needed.source), (TrustSubject::Fnox, &p.app));
        assert_eq!(asked.filter().fnox, Approval::Own);
        let answer = |trust: &WorkspaceTrust, decision| {
            let inputs = &trust.fnox.as_ref().unwrap().inputs;
            let shown = Shown {
                repository: row(trust).number(),
                grants: inputs.grants.clone(),
            };
            record(&p.db, inputs, row(trust), decision, &shown).unwrap();
        };
        answer(&asked, Decision::Trusted);
        let trusted = about_fnox(&p, "one", &["A goes to b"]);
        assert!(trusted.open().is_none());
        let kept = trusted.filter();
        assert_eq!(kept.fnox, approved("one"));
        let round = serde_json::from_str::<KeptGrants>(&serde_json::to_string(&kept).unwrap()).unwrap();
        assert_eq!(round, kept, "as a session gets it");

        let changed = about_fnox(&p, "two", &["A goes to b"]);
        assert!(changed.open().is_some());
        assert_eq!(changed.filter().fnox, Approval::Own);
        answer(&changed, Decision::Declined);
        let declined = about_fnox(&p, "two", &["A goes to b"]);
        assert!(declined.open().is_none());
        assert_eq!(declined.filter().fnox, Approval::Own);
        assert_eq!(
            about_fnox(&p, "one", &["A goes to b"]).filter().fnox,
            approved("one"),
            "kept beside it"
        );

        // The user's own rules changed what the same files do.
        for contents in ["one", "two"] {
            let trust = about_fnox(&p, contents, &["A goes to b", "C goes to b"]);
            assert!(trust.open().is_some(), "{contents}");
            assert_eq!(trust.filter().fnox, Approval::Own);
        }
        assert_eq!(KeptGrants::none().fnox, Approval::Own);
    }

    /// The same files in another repository at the path, or in a worker Piton didn't make, have no yes.
    #[test]
    fn a_yes_to_fnox_files_is_for_the_repository_they_were_shown_in() {
        let p = Place::new();
        let lines = ["A goes to b"];
        let asked = about_fnox(&p, "one", &lines);
        let row = p.row(&asked.fnox.as_ref().unwrap().inputs);
        let inputs = &asked.fnox.as_ref().unwrap().inputs;
        let shown = Shown {
            repository: row.number(),
            grants: inputs.grants.clone(),
        };
        record(&p.db, inputs, row, Decision::Trusted, &shown).unwrap();
        assert!(about_fnox(&p, "one", &lines).open().is_none());
        let away = p.work.join("away");
        std::fs::rename(&p.app, &away).unwrap();
        std::fs::create_dir_all(&p.app).unwrap();
        p.git(&p.app, &["init", "-q"]);
        let other = about_fnox(&p, "one", &lines);
        assert_eq!(other.filter().fnox, Approval::Own);
        let open = other.open().unwrap();
        let needed = open.needed(p.row(&open.inputs)).unwrap();
        assert_eq!(
            (needed.about, needed.asked),
            (TrustSubject::Fnox, Asked::AnotherRepository)
        );
        assert_ne!(needed.repository, row.number());
        std::fs::remove_dir_all(&p.app).unwrap();
        std::fs::rename(&away, &p.app).unwrap();
        assert!(about_fnox(&p, "one", &lines).open().is_none(), "the first one is back");

        let clone = p.work.join("app.workers/fix");
        std::fs::create_dir_all(&clone).unwrap();
        p.git(&clone, &["init", "-q"]);
        let worker = Workspace {
            path: clone.clone(),
            checkout: clone,
            relation: crate::project::Relation::Worker {
                source: p.app.clone(),
                name: "fix".into(),
            },
        };
        let question = Question {
            contents: crate::launch::fnox_files::Contents::for_tests("one"),
            lines: [GrantEntry::fnox(lines[0].into())].into(),
        };
        let trust = WorkspaceTrust::read(&worker, &p.paths, &p.db).unwrap();
        let trust = trust.with_fnox(&worker, question, Vec::new(), &p.db).unwrap();
        assert!(matches!(
            trust.fnox.as_ref().unwrap().state,
            TrustState::NotCovered {
                why: NotCovered::UnknownClone,
                ..
            }
        ));
        assert_eq!((trust.open().is_none(), trust.filter().fnox), (true, Approval::Own));
    }
}
