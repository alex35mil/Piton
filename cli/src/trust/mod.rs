//! Whether the grants of files that aren't the user's own apply: the user's decision, asked before anything is launched
//! there, once per source checkout and once per folder above projects whose settings are in a Git repository.
//!
//! A repository's committed `.piton/config.toml` always restricts; what it grants (`config::GrantEntry`) applies only
//! once the user trusts the repository. The same decision tells pi whether to load the checkout's `.pi/` resources,
//! skills, and the repository's MCP servers (`--approve` / `--no-approve`), so pi's own `trust.json` is never used or
//! written. The decision is kept in the state database, keyed on the canonical source checkout, so workers share it.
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
        Paths, Reach, Reconfirm, TrustAbout, TrustInputs, TrustSubject, WorkspaceInputs,
    },
    launch::fnox_files::Question,
    project::Workspace,
    state::{Decision, StateError, TrustKey, TrustRecord},
};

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
    /// The user must decide before a launch: never asked, or (`"on-change"`) the grants gained some they didn't trust.
    Needed {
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
    pub fn decide(inputs: &TrustInputs, record: Option<&TrustRecord>) -> Self {
        let grants = inputs.grants.clone();
        let resources = Resources::of(inputs);
        // What applies only once it was shown, and the answer didn't.
        let unseen: Grants = match record {
            Some(record) => inputs.shown_first.difference(&record.grants).cloned().collect(),
            None => Grants::new(),
        };
        match record {
            None if grants.is_empty() && resources.is_empty() => TrustState::NothingToTrust,
            None => TrustState::Needed {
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

    /// Which grants apply now: for a launch that doesn't ask (a restart), and for every reader outside one.
    pub fn filter(&self) -> GrantFilter {
        match self {
            TrustState::NothingToTrust => GrantFilter::Only(Grants::new()),
            TrustState::Trusted { filter, .. } => filter.clone(),
            TrustState::Declined { .. } => GrantFilter::None,
            TrustState::Needed { until_answered, .. } => until_answered.clone(),
        }
    }

    /// Whether pi loads the project's own resources: `--approve` or `--no-approve`.
    pub fn pi_trusts(&self) -> bool {
        match self {
            TrustState::NothingToTrust | TrustState::Trusted { .. } => true,
            TrustState::Declined { .. } => false,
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
    fn new(inputs: TrustInputs, record: Option<&TrustRecord>) -> Self {
        Self {
            state: TrustState::decide(&inputs, record),
            inputs,
        }
    }

    pub fn needed(&self) -> Option<TrustNeeded> {
        match &self.state {
            TrustState::Needed {
                grants,
                resources,
                added,
                ..
            } => Some(TrustNeeded {
                about: self.inputs.about.subject(),
                source: self.inputs.source.clone(),
                grants: grants.clone(),
                resources: resources.clone(),
                added: added.clone(),
            }),
            TrustState::NothingToTrust | TrustState::Trusted { .. } | TrustState::Declined { .. } => None,
        }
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

/// Every decision a workspace depends on: the folders above it that need one, farthest first, then its repository, then
/// the fnox files in one.
#[derive(Debug, Clone)]
pub struct WorkspaceTrust {
    pub folders: Vec<Decided>,
    pub repository: Decided,
    /// Whether fnox may use a repository's files for the workspace; `None` when none need an answer.
    pub fnox: Option<Decided>,
    kept: KeptGrants,
    /// Local files seen in the repository now and not before: the daemon keeps them ([`TrustKey::CameWithGit`]).
    pub sighted: Vec<PathBuf>,
}

impl WorkspaceTrust {
    /// From the workspace's files and what `recorded` holds.
    pub fn read(
        workspace: &Workspace,
        paths: &Paths,
        recorded: &dyn Fn(TrustKey<'_>) -> Result<Option<TrustRecord>, StateError>,
    ) -> Result<Self, ReadError> {
        let failed = std::cell::RefCell::new(None);
        let before = |file: &Path| match recorded(TrustKey::CameWithGit(file)) {
            Ok(record) => known(record.as_ref()),
            Err(e) => {
                failed.replace(Some(e));
                Known::CameWithGit
            }
        };
        let inputs = crate::config::trust_inputs(workspace, paths, &before)?;
        let sighted = inputs
            .locals
            .iter()
            .filter(|(file, origin)| *origin == LocalOrigin::Repository && before(file) != Known::CameWithGit)
            .map(|(file, _)| file.clone())
            .collect();
        if let Some(e) = failed.take() {
            return Err(e.into());
        }

        // Until its decision is known, each file grants nothing: neither may loosen how the next one is asked about.
        let mut owners = undecided(&inputs);
        let mut folders = Vec::new();
        for folder in &inputs.folders {
            let mut folder = folder.clone();
            folder.trust = inputs.trust_table(&KeptGrants::checked(GrantFilter::None, owners.clone()))?;
            let record = recorded(TrustKey::Folder(&folder.source))?;
            let decided = Decided::new(folder, record.as_ref());
            // Nobody was asked about a folder with nothing to ask about: what it gains later isn't the user's.
            let filter = match &decided.state {
                TrustState::NothingToTrust => GrantFilter::None,
                state @ (TrustState::Trusted { .. } | TrustState::Declined { .. } | TrustState::Needed { .. }) => {
                    state.filter()
                }
            };
            owners.insert(decided.inputs.source.clone(), Owner::Folder(filter));
            folders.push(decided);
        }
        let mut repository = inputs.repository.clone();
        repository.trust = inputs.trust_table(&KeptGrants::checked(GrantFilter::None, owners.clone()))?;
        let record = recorded(TrustKey::Repository(&repository.source))?;
        let repository = Decided::new(repository, record.as_ref());
        // A local file that came with the repository follows the answer that showed it.
        for (file, owner) in &mut owners {
            let shown = || {
                let name = file.file_name()?.to_str()?;
                record
                    .as_ref()?
                    .grants
                    .contains(&GrantEntry::local_file(name))
                    .then_some(())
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
            sighted,
        })
    }

    /// With the `question` about the fnox files of `workspace`, and what `recorded` holds for it.
    pub fn with_fnox(
        mut self,
        workspace: &Workspace,
        question: Question,
        recorded: &dyn Fn(TrustKey<'_>) -> Result<Option<TrustRecord>, StateError>,
    ) -> Result<Self, StateError> {
        let Question { contents, lines } = question;
        let inputs = TrustInputs {
            about: TrustAbout::Fnox {
                project: workspace.source().to_path_buf(),
                contents: contents.hash.clone(),
            },
            source: workspace.path.clone(),
            checkout: workspace.checkout.clone(),
            shown_first: lines.clone(),
            grants: lines,
            trust: Default::default(),
            mcp_servers: Vec::new(),
        };
        let record = recorded(key(&inputs))?;
        let decided = Decided::new(inputs, record.as_ref());
        self.kept.fnox = match &decided.state {
            TrustState::Trusted { .. } => Approval::Approved {
                contents: contents.hash,
            },
            TrustState::NothingToTrust | TrustState::Declined { .. } | TrustState::Needed { .. } => Approval::Own,
        };
        self.fnox = Some(decided);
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

    /// The next question the user must answer before a launch.
    pub fn needed(&self) -> Option<TrustNeeded> {
        self.decisions().find_map(Decided::needed)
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
        };
        Self {
            folders: Vec::new(),
            kept: GrantFilter::Only(Grants::new()).into(),
            repository: Decided {
                inputs,
                state: TrustState::NothingToTrust,
            },
            fnox: None,
            sighted: Vec::new(),
        }
    }
}

/// The workspace whose settings are those of the folders from `folder` up: for a decision about `folder` without a
/// project below it.
pub fn below(folder: &Path) -> Workspace {
    let inside = folder.join(crate::config::PITON_DIR);
    Workspace {
        path: inside.clone(),
        checkout: inside,
        relation: crate::project::Relation::Source,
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

/// What's kept about a local file (`TrustKey::CameWithGit`): declined when it was seen in the repository, trusted when the
/// user said it's theirs.
fn about_local(decision: Decision) -> TrustRecord {
    TrustRecord {
        decision,
        grants: Grants::new(),
        decided_at: now(),
    }
}

/// A local file was seen in the repository: no answer of the user's.
pub fn sighting() -> TrustRecord {
    about_local(Decision::Declined)
}

/// The user said a local file is theirs, whatever its history.
pub fn claim() -> TrustRecord {
    about_local(Decision::Trusted)
}

/// The user saying that a project's local files are theirs, read whole before any of it is kept.
#[derive(Debug)]
pub struct LocalClaim {
    /// The local files, each with what's to be kept about it; `None` keeps nothing.
    pub records: Vec<(PathBuf, Option<TrustRecord>)>,
    /// The project's trust once they're kept.
    pub trust: WorkspaceTrust,
}

/// Why the user can't say it.
#[derive(Debug, thiserror::Error)]
pub enum ClaimRefused {
    #[error("{} is in Git, or leads into a repository: take it out first", .0.display())]
    InGit(PathBuf),
    #[error(transparent)]
    GitNotRun(#[from] GitNotRun),
    #[error(transparent)]
    Read(#[from] ReadError),
}

impl LocalClaim {
    /// For `workspace`'s project, over what `recorded` holds. Keeps nothing.
    pub fn read(
        workspace: &Workspace,
        paths: &Paths,
        recorded: &dyn Fn(TrustKey<'_>) -> Result<Option<TrustRecord>, StateError>,
    ) -> Result<Self, ClaimRefused> {
        let (source, home) = (workspace.source(), &paths.home);
        let files = crate::config::LOCAL_FILES.map(|name| (name, source.join(crate::config::PITON_DIR).join(name)));
        for (name, file) in &files {
            match crate::config::local_file(source, name, home, Reach::Now)? {
                Some(LocalOrigin::Repository | LocalOrigin::Unknown) => return Err(ClaimRefused::InGit(file.clone())),
                None | Some(LocalOrigin::User | LocalOrigin::Unverified) => {}
            }
        }
        let mut records = Vec::new();
        for (name, file) in files {
            // One that isn't there, and never was in Git, is looked at when it comes.
            let nothing_known = !file.exists()
                && crate::config::new_local_file(source, name, home, Reach::History)? != LocalOrigin::Repository;
            records.push((file, (!nothing_known).then(claim)));
        }
        let claimed = |key: TrustKey<'_>| match key {
            TrustKey::CameWithGit(file) => match records.iter().find(|(claimed, _)| claimed == file) {
                Some((_, record)) => Ok(record.clone()),
                None => recorded(key),
            },
            TrustKey::Repository(_) | TrustKey::Folder(_) | TrustKey::Fnox { .. } => recorded(key),
        };
        let trust = WorkspaceTrust::read(workspace, paths, &claimed)?;
        // Git got it since the look above.
        match trust.sighted.first() {
            Some(file) => Err(ClaimRefused::InGit(file.clone())),
            None => Ok(Self { records, trust }),
        }
    }
}

/// What a local file's record says.
pub fn known(record: Option<&TrustRecord>) -> Known {
    match record.map(|record| record.decision) {
        None => Known::Nothing,
        Some(Decision::Declined) => Known::CameWithGit,
        Some(Decision::Trusted) => Known::Claimed,
    }
}

fn repository() -> TrustSubject {
    TrustSubject::Repository
}

/// What a launch was refused with: the user must decide first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustNeeded {
    /// Failed starts are kept with their question, and ones from before folders were asked about don't say.
    #[serde(default = "repository")]
    pub about: TrustSubject,
    /// The source checkout, the folder above the project, or the workspace fnox's files are for.
    pub source: PathBuf,
    pub grants: Grants,
    pub resources: Resources,
    pub added: Grants,
}

impl std::fmt::Display for TrustNeeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let source = self.source.display();
        let what = describe(&self.grants, &self.resources, &self.added);
        match self.about {
            TrustSubject::Repository => write!(
                f,
                "{source} needs your trust before a launch: {what}; answer with `piton trust allow {source}` or `piton \
                 trust deny {source}`"
            ),
            TrustSubject::Folder => write!(
                f,
                "the settings of {source} are in a Git repository, so Piton can't tell whether they're yours: they need \
                 your trust before a launch: {what}; answer with `piton trust allow --folder {source}` or `piton trust \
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
    /// The grants changed after the user was shown them: they never trust what they didn't see.
    #[error("the grants of {} changed since they were shown; ask again", .checkout.display())]
    Changed { checkout: PathBuf, state: Box<TrustState> },
    #[error(transparent)]
    State(#[from] crate::state::StateError),
}

/// Where the decision about `inputs` is kept.
pub fn key(inputs: &TrustInputs) -> TrustKey<'_> {
    match &inputs.about {
        TrustAbout::Repository => TrustKey::Repository(&inputs.source),
        TrustAbout::Folder => TrustKey::Folder(&inputs.source),
        TrustAbout::Fnox { project, contents } => TrustKey::Fnox { project, contents },
    }
}

/// A decision to record, checked against what the user was shown: `shown` must be the repository's grants now.
pub fn record(
    state: &crate::state::State,
    inputs: &TrustInputs,
    decision: Decision,
    shown: &Grants,
) -> Result<TrustState, DecideError> {
    if *shown != inputs.grants {
        let current = state.trust(key(inputs))?;
        return Err(DecideError::Changed {
            checkout: inputs.source.clone(),
            state: Box::new(TrustState::decide(inputs, current.as_ref())),
        });
    }
    let record = TrustRecord {
        decision,
        grants: inputs.grants.clone(),
        decided_at: now(),
    };
    state.set_trust(key(inputs), &record)?;
    crate::log!(
        "trust: {} {} ({} grant(s))",
        inputs.source.display(),
        match decision {
            Decision::Trusted => "trusted",
            Decision::Declined => "declined",
        },
        inputs.grants.len()
    );
    Ok(TrustState::decide(inputs, Some(&record)))
}

/// The current UTC time as RFC 3339, to the second.
fn now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = secs / 86_400;
    let (h, m, s) = ((secs / 3600) % 24, (secs / 60) % 60, secs % 60);
    // Civil date from days since the epoch (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}Z")
}

/// A workspace's trust from the state database at `db`, read-only: for `piton config` and `piton sandbox` outside the
/// daemon. No database means nothing decided.
pub fn read_state(db: &Path, workspace: &Workspace, paths: &Paths) -> Result<WorkspaceTrust, ReadError> {
    WorkspaceTrust::read(workspace, paths, &|key| crate::state::read_trust(db, key))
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
                let before = |file: &Path| {
                    crate::state::read_trust(db, TrustKey::CameWithGit(file))
                        .map_or(Known::CameWithGit, |record| known(record.as_ref()))
                };
                crate::config::trust_inputs(workspace, paths, &before).map_or_else(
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
            crate::state::read_trust(&db, TrustKey::CameWithGit(&file)).map_or(LocalOrigin::Unknown, |record| {
                local_origin(known(record.as_ref()), source, LOCAL_CONFIG, &paths.home)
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
mod tests {
    use super::*;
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
        }
    }

    fn trusted(grants: &[&str]) -> TrustRecord {
        TrustRecord {
            decision: Decision::Trusted,
            grants: grants.iter().map(|g| grant(g)).collect(),
            decided_at: "t".into(),
        }
    }

    #[test]
    fn nothing_to_trust_keeps_later_grants_out() {
        let dir = tempfile::tempdir().unwrap();
        let state = TrustState::decide(&inputs(dir.path(), &[], Reconfirm::Never), None);
        assert_eq!(state, TrustState::NothingToTrust);
        assert!(state.pi_trusts());
        assert!(!state.filter().keeps(&grant("rust")), "a grant committed after launch");
    }

    /// A failed start kept by a Piton that only asked about repositories.
    #[test]
    fn a_kept_question_without_its_subject_is_a_repositorys() {
        let kept = r#"{"source":"/r","grants":[],"added":[],
            "resources":{"pi":[".pi/extensions"],"mcp_servers":[]}}"#;
        let needed: TrustNeeded = serde_json::from_str(kept).unwrap();
        assert_eq!(needed.about, TrustSubject::Repository);
    }

    #[test]
    fn pi_resources_alone_need_a_decision() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".pi/extensions")).unwrap();
        let state = TrustState::decide(&inputs(dir.path(), &[], Reconfirm::Never), None);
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
            Some(&trusted(&["rust"])),
        );
        assert!(matches!(state, TrustState::Trusted { .. }));
        assert_eq!(state.filter(), GrantFilter::All);
    }

    #[test]
    fn on_change_asks_about_added_grants_only() {
        let dir = tempfile::tempdir().unwrap();
        let record = trusted(&["rust", "swift"]);
        // Removing one: still trusted, only what was trusted applies.
        let state = TrustState::decide(&inputs(dir.path(), &["rust"], Reconfirm::OnChange), Some(&record));
        assert!(matches!(state, TrustState::Trusted { .. }), "{state:?}");
        assert!(state.filter().keeps(&grant("rust")));
        // Adding one: asked, with what was trusted applying meanwhile.
        let state = TrustState::decide(
            &inputs(dir.path(), &["rust", "node"], Reconfirm::OnChange),
            Some(&record),
        );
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
        let record = TrustRecord {
            decision: Decision::Declined,
            grants: Grants::new(),
            decided_at: "t".into(),
        };
        let state = TrustState::decide(&inputs(dir.path(), &["rust"], Reconfirm::OnChange), Some(&record));
        assert!(matches!(state, TrustState::Declined { .. }));
        assert_eq!(state.filter(), GrantFilter::None);
        assert!(!state.pi_trusts());
    }

    #[test]
    fn a_decision_is_for_the_grants_shown() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::state::State::open(&dir.path().join("piton.db")).unwrap();
        let now = inputs(dir.path(), &["rust", "swift"], Reconfirm::Never);
        let shown: Grants = [grant("rust")].into();
        assert!(matches!(
            record(&db, &now, Decision::Trusted, &shown),
            Err(DecideError::Changed { .. })
        ));
        assert_eq!(db.trust(TrustKey::Repository(dir.path())).unwrap(), None);
        let state = record(&db, &now, Decision::Trusted, &now.grants).unwrap();
        assert!(matches!(state, TrustState::Trusted { .. }));
        let kept = crate::state::read_trust(&dir.path().join("piton.db"), TrustKey::Repository(dir.path())).unwrap();
        assert_eq!(TrustState::decide(&now, kept.as_ref()), state);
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
            let trust = WorkspaceTrust::read(&self.workspace(), &self.paths, &|key| self.db.trust(key)).unwrap();
            for file in &trust.sighted {
                self.db.set_trust(TrustKey::CameWithGit(file), &sighting()).unwrap();
            }
            trust
        }

        fn answer(&self, decision: Decision) {
            let trust = self.trust();
            let needed = trust.needed().expect("a question");
            let asked = trust.decisions().find(|d| d.inputs.source == needed.source).unwrap();
            record(&self.db, &asked.inputs, decision, &needed.grants).unwrap();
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

    #[test]
    fn a_folder_above_in_no_repository_is_the_users() {
        let p = Place::new();
        p.write(p.work.join(".piton/config.toml"), &format!("{HOST}{READ}"));
        p.write(p.work.join(".piton/mcp.json"), SERVER);
        assert!(p.trust().needed().is_none());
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

        let needed = p.trust().needed().unwrap();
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
        let needed = p.trust().needed().unwrap();
        assert_eq!(
            (needed.about, &needed.source),
            (TrustSubject::Repository, &p.app),
            "then the project"
        );
        p.answer(Decision::Declined);
        assert!(p.trust().needed().is_none());

        p.db.reset_trust(TrustKey::Folder(&p.work)).unwrap();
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
        assert!(trust.needed().is_none());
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
        let needed = p.trust().needed().unwrap();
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
        assert_eq!(p.trust().needed().unwrap().added.len(), 1);
    }

    #[test]
    fn a_local_file_git_does_not_have_is_the_users() {
        let p = Place::new();
        p.write(p.app.join(LOCAL), &format!("{HOST}{READ}"));
        p.write(p.app.join(".piton/mcp.local.json"), SERVER);
        assert!(p.trust().needed().is_none());
        assert_eq!(p.applies(), (true, true, true));
    }

    #[test]
    fn a_local_file_git_has_follows_the_projects_answer() {
        let p = Place::new();
        p.write(p.app.join(LOCAL), READ);
        p.write(p.app.join(".piton/mcp.local.json"), SERVER);
        p.commit(&p.app);
        let needed = p.trust().needed().unwrap();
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
            assert!(
                p.trust().needed().is_some(),
                "{earlier:?}: asked, whatever the answer was"
            );
            assert_eq!(p.applies(), (false, false, false), "{earlier:?}");
            p.git(&p.app, &["rm", "-q", "--cached", LOCAL]);
            p.git(&p.app, &["commit", "-qm", "y"]);
            assert_eq!(p.applies(), (false, false, false), "{earlier:?}: Git let go of it");
            p.answer(Decision::Declined);
            assert_eq!(p.applies(), (false, false, false), "{earlier:?}: declined");
            // Forgetting both finds it in the history; only the user can say it's theirs.
            let file = p.app.join(LOCAL);
            p.db.reset_trust(TrustKey::CameWithGit(&file)).unwrap();
            p.db.reset_trust(TrustKey::Repository(&p.app)).unwrap();
            assert_eq!(p.applies(), (false, false, false), "{earlier:?}: its history");
            p.db.set_trust(TrustKey::CameWithGit(&file), &claim()).unwrap();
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
            if p.trust().needed().is_some() {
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
        p.db.set_trust(TrustKey::CameWithGit(&local), &claim()).unwrap();
        assert_eq!(sync(&p), (theirs, vec![]), "claimed");
        p.commit(&p.app);
        assert_eq!(sync(&p), (nothing, came), "in Git again");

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
        let read = || LocalClaim::read(&p.workspace(), &p.paths, &|key| p.db.trust(key));
        assert!(matches!(read(), Err(ClaimRefused::InGit(refused)) if refused == file));
        p.git(&p.app, &["rm", "-q", "--cached", LOCAL]);
        p.git(&p.app, &["commit", "-qm", "y"]);
        p.db.set_trust(TrustKey::CameWithGit(&file), &sighting()).unwrap();
        let claimed = read().unwrap();
        assert_eq!(claimed.trust.filter().local(&file), Owner::User);
        assert_eq!(
            claimed
                .records
                .iter()
                .map(|(_, record)| known(record.as_ref()))
                .collect::<Vec<_>>(),
            [Known::Claimed, Known::Nothing]
        );
        assert_eq!(
            known(p.db.trust(TrustKey::CameWithGit(&file)).unwrap().as_ref()),
            Known::CameWithGit
        );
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
        assert!(WorkspaceTrust::read(&p.workspace(), &p.paths, &|key| p.db.trust(key)).is_err());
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
        p.trust();
        p.git(&p.app, &["rm", "-q", "--cached", LOCAL]);
        p.git(&p.app, &["commit", "-qm", "y"]);
        assert_eq!(origin(), LocalOrigin::Repository, "seen before");
        std::fs::remove_file(p.app.join(LOCAL)).unwrap();
        p.db.reset_trust(TrustKey::CameWithGit(&p.app.join(LOCAL))).unwrap();
        assert_eq!(
            origin(),
            LocalOrigin::Repository,
            "its history, before it's written again"
        );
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
        let broken = |_: TrustKey<'_>| {
            Err(StateError::Encoding {
                path: PathBuf::new(),
                reason: "x".into(),
            })
        };
        assert!(matches!(
            WorkspaceTrust::read(&p.workspace(), &p.paths, &broken),
            Err(ReadError::State(_))
        ));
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
        let recorded = |key: TrustKey<'_>| p.db.trust(key);
        p.trust().with_fnox(&p.workspace(), question, &recorded).unwrap()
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
        let needed = asked.needed().unwrap();
        assert_eq!((needed.about, &needed.source), (TrustSubject::Fnox, &p.app));
        assert_eq!(asked.filter().fnox, Approval::Own);
        let answer = |trust: &WorkspaceTrust, decision| {
            let inputs = &trust.fnox.as_ref().unwrap().inputs;
            record(&p.db, inputs, decision, &inputs.grants).unwrap();
        };
        answer(&asked, Decision::Trusted);
        let trusted = about_fnox(&p, "one", &["A goes to b"]);
        assert!(trusted.needed().is_none());
        let kept = trusted.filter();
        assert_eq!(kept.fnox, approved("one"));
        let round = serde_json::from_str::<KeptGrants>(&serde_json::to_string(&kept).unwrap()).unwrap();
        assert_eq!(round, kept, "as a session gets it");

        let changed = about_fnox(&p, "two", &["A goes to b"]);
        assert!(changed.needed().is_some());
        assert_eq!(changed.filter().fnox, Approval::Own);
        answer(&changed, Decision::Declined);
        let declined = about_fnox(&p, "two", &["A goes to b"]);
        assert!(declined.needed().is_none());
        assert_eq!(declined.filter().fnox, Approval::Own);
        assert_eq!(
            about_fnox(&p, "one", &["A goes to b"]).filter().fnox,
            approved("one"),
            "kept beside it"
        );

        // The user's own rules changed what the same files do.
        for contents in ["one", "two"] {
            let trust = about_fnox(&p, contents, &["A goes to b", "C goes to b"]);
            assert!(trust.needed().is_some(), "{contents}");
            assert_eq!(trust.filter().fnox, Approval::Own);
        }
        assert_eq!(KeptGrants::none().fnox, Approval::Own);
    }

    #[test]
    fn timestamps_are_rfc3339() {
        let t = now();
        assert_eq!(t.len(), 20, "{t}");
        assert!(t.ends_with('Z') && t.as_bytes()[10] == b'T', "{t}");
    }
}
