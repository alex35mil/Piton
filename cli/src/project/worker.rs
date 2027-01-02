//! Workers' clones: disposable APFS copy-on-write copies of a source checkout's working tree as it is, created next to it as
//! `<parent>/<repo>.workers/<name>`, where agents work in isolation, then brought to their base branch inside the clone
//! (`update::reset_worker`); the source isn't touched. The base is the branch the worker's work starts from, found in
//! the work relations (`State::work_base`, looked up by the caller), else the remote's default branch. The worker's
//! item and base are kept in the state database with its folder (`state/projects.rs`), which the reads here take as [`Recorded`]. The
//! `<repo>.workers` folder is created with the first worker and removed with the last. Everything is cloned except
//! `.piton/.local`, which is linked to the source's, the `[workers.clone] skipped_paths` of the source's configuration, and
//! Git's in-progress operation state. Deleting a worker leaves the source as it is. See "Workers" in docs/design.md.

use std::{
    ffi::CString,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    launch::Env,
    project::{
        self, ProjectError, Relation, SHARED_PATH,
        depot::{Depot, DepotRefusal},
        remote::{self, RemoteRetry},
        repository::Repository,
        update::{self, Blocked, GitRunner, ProtectedFilesAnswer, Site, UpdateError, UpdateTarget},
    },
    relations::{WorkBase, WorkerRow},
};

/// The workers the daemon recorded for a source (`State::workers`), by source checkout: where a worker's item and base
/// are read from. A worker with no row is one the relations never saw (made before they kept workers).
pub type Recorded<'a> = &'a dyn Fn(&Path) -> Vec<WorkerRow>;

/// How piton runs mise for workers: the resolved program, its leading arguments, and the environment it runs with (the
/// daemon's base environment, so mise sees the user's `MISE_*` settings).
#[derive(Debug, Clone)]
pub struct Mise {
    pub program: String,
    pub args: Vec<String>,
    pub env: Env,
}

impl Mise {
    fn run(&self, args: &[&std::ffi::OsStr]) -> std::result::Result<String, String> {
        let out = crate::processes::command(&self.program)
            .args(&self.args)
            .args(args)
            .env_clear()
            .envs(&self.env)
            .output()
            .map_err(|e| format!("can't run mise: {}", crate::processes::open_files::explain(&e)))?;
        match out.status.success() {
            true => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
            false => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
        }
    }

    /// Whether mise trusts the config files in `dir` itself. `false` when `dir` has none, or they're untrusted or
    /// ignored. Parses `mise trust --show`, which lists `<dir>: <status>` for each config folder from `dir` upward.
    pub(super) fn trusts(&self, dir: &Path) -> std::result::Result<bool, String> {
        let out = self.run(&["trust".as_ref(), "--show".as_ref(), "-C".as_ref(), dir.as_os_str()])?;
        Ok(out.lines().any(|line| {
            line.rsplit_once(": ").is_some_and(|(path, status)| {
                status == "trusted" && crate::config::expand_home(path, &crate::config::home()) == dir
            })
        }))
    }

    pub(super) fn trust(&self, dir: &Path) -> std::result::Result<(), String> {
        self.run(&["trust".as_ref(), "--quiet".as_ref(), dir.as_os_str()])
            .map(drop)
    }

    pub(super) fn untrust(&self, dir: &Path) -> std::result::Result<(), String> {
        self.run(&[
            "trust".as_ref(),
            "--quiet".as_ref(),
            "--untrust".as_ref(),
            dir.as_os_str(),
        ])
        .map(drop)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerInfo {
    pub path: PathBuf,
    pub source: PathBuf,
    pub label: String,
    /// The stable ID of the work item (a tracker issue or Project, an incoming pull request) the worker is for.
    pub item_id: Option<String>,
    /// The branch the worker was reset to.
    pub base: Base,
}

/// A worker's base branch and why piton chose it, so clients can show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Base {
    /// Chosen at creation: the branch the work item's workflow record says its work starts from.
    Work { branch: String, from: BaseRecord },
    /// The remote's default branch: no work item, none the relations know, or an existing worker they never recorded.
    Default { branch: String, why: NoRecord },
    /// An existing worker's, as its creation recorded it.
    Recorded { branch: String },
}

impl Base {
    pub fn branch(&self) -> &str {
        match self {
            Base::Work { branch, .. } | Base::Default { branch, .. } | Base::Recorded { branch } => branch,
        }
    }

    /// What the base is, in one line for logs and text output.
    pub fn describe(&self) -> String {
        match self {
            Base::Work { branch, from } => format!("{branch} ({})", from.describe()),
            Base::Default { branch, why } => format!("{branch} (the default branch: {})", why.describe()),
            Base::Recorded { branch } => branch.clone(),
        }
    }

    /// The base for a new worker of `source` for `item_id`, with `found`, what the relations say about the item.
    fn of(source: &Path, item_id: Option<&str>, found: Option<WorkBase>) -> Result<Self> {
        let found = item_id.map(|_| found);
        Ok(match found {
            Some(Some(WorkBase::Task { branch })) => Base::Work {
                branch,
                from: BaseRecord::Task,
            },
            Some(Some(WorkBase::PlannedTask { branch })) => Base::Work {
                branch,
                from: BaseRecord::PlannedTask,
            },
            Some(Some(WorkBase::Parent { branch })) => Base::Work {
                branch,
                from: BaseRecord::Parent,
            },
            Some(None) => Base::Default {
                branch: default_branch(source)?,
                why: NoRecord::Unknown,
            },
            None => Base::Default {
                branch: default_branch(source)?,
                why: NoRecord::NoItem,
            },
        })
    }
}

/// The workflow record a worker's base came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseRecord {
    /// A started Task's start.
    Task,
    /// A planned Task's parent's child base.
    PlannedTask,
    /// An Epic's or parent Task's own branch.
    Parent,
}

impl BaseRecord {
    fn describe(self) -> &'static str {
        match self {
            BaseRecord::Task => "the Task's start",
            BaseRecord::PlannedTask => "its parent's branch for its Tasks",
            BaseRecord::Parent => "its own branch",
        }
    }
}

/// Why a worker got the default branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoRecord {
    /// The request named no work item.
    NoItem,
    /// No relation in the source names the work item.
    Unknown,
    /// A worker the relations have no row for: its base and item are unknown.
    Unrecorded,
}

impl NoRecord {
    fn describe(self) -> &'static str {
        match self {
            NoRecord::NoItem => "no work item",
            NoRecord::Unknown => "no workflow record for the work item",
            NoRecord::Unrecorded => "piton has no record of the worker",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateRequest {
    /// The source checkout, or any worker of it.
    pub source: PathBuf,
    /// The worker's name; its folder is the name's slug (`project::name`).
    pub name: String,
    /// Shown name; defaults to `name`.
    #[serde(default)]
    pub label: Option<String>,
    /// The stable ID of the work item the worker is for.
    #[serde(default)]
    pub item_id: Option<String>,
    /// What the request says when the new worker's protected files differ from its base branch.
    #[serde(default)]
    pub update: ProtectedFilesAnswer,
}

/// Why a worker can't be created or deleted. Variants carry what a caller needs to explain it or decide to force.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkerRefusal {
    #[error("{path} is not a git checkout")]
    NotARepository { path: PathBuf },
    #[error("invalid worker name {name:?}")]
    InvalidName { name: String },
    #[error("{path} already exists")]
    Exists { path: PathBuf },
    /// The last worker of that name was deleted and its files are still being removed.
    #[error("{} is still being deleted; try again when its files are gone", path.display())]
    BeingDeleted { path: PathBuf },
    /// The last worker of that name was deleted, but some of its files couldn't be removed.
    #[error(
        "{path} was deleted, but not all of its files ({message}); `piton worker delete {path}` removes what's left",
        path = path.display()
    )]
    NotCleared { path: PathBuf, message: String },
    /// The folder the source's workers go in (`<repo>.workers`) exists but isn't a plain folder Piton can put them in.
    #[error("{} can't hold workers: it's {}; move it aside", path.display(), what.describe())]
    BadWorkersDir { path: PathBuf, what: NotAWorkersDir },
    #[error("can't tell the default branch of {checkout} (run `git remote set-head origin --auto`)")]
    UnknownDefault { checkout: PathBuf },
    #[error("{path} is not a worker")]
    NotAWorker { path: PathBuf },
    /// The deletion would take something the caller has to know about first: work that's nowhere else (`lines`), and
    /// sessions the user flagged to come back to (`flagged`). Both at once, so forcing it answers for all of it.
    #[error("{} {}", path.display(), leftover(lines, flagged))]
    Leftovers {
        path: PathBuf,
        lines: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        flagged: Vec<String>,
        /// What this is about (`deletion::DeleteSeen`, encoded): sent back with a yes, so it covers that and no more.
        seen: String,
    },
    /// A parent's worker (an Epic's, a parent Task's) whose children have workers: they're deleted with it, so the
    /// caller asks first and sends the deletion again saying so. Each line names one child's worker.
    #[error("{} is a parent's worker: its children's workers are deleted with it", path.display())]
    HasChildren {
        path: PathBuf,
        children: Vec<String>,
        /// As in `Leftovers`.
        seen: String,
    },
    /// The worker, or one that goes with it, isn't as the user saw it (a session, a child's worker, or work came or went):
    /// check again.
    #[error("{} changed since the deletion was confirmed; check again", path.display())]
    Changed { path: PathBuf },
    /// A session asked about a checkout outside its own project (its source and that source's workers).
    #[error("{} isn't in this session's project ({})", path.display(), project.display())]
    OutsideProject { path: PathBuf, project: PathBuf },
    /// The source's configuration is invalid: fix it, then retry.
    #[error("{message}")]
    InvalidConfiguration { message: String },
    /// The new worker can't fetch its base branch inside its sandbox, the remote didn't answer in time, or it has no such
    /// branch: its message says which.
    #[error("{message}")]
    Fetch { checkout: PathBuf, message: String },
    /// The new worker's protected files differ from the default branch: retry with the user's answer. The worker is
    /// removed.
    #[error(transparent)]
    ProtectedFilesUpdate(Blocked),
    /// Such an update, and `update_protected_files = "deny"` refuses it.
    #[error(
        "updating {into} changes protected files ({}), and `update_protected_files = \"deny\"` in \
         [workers.permissions] refuses it",
        files.join(", ")
    )]
    UpdateDenied { into: UpdateTarget, files: Vec<String> },
    /// An integration workers need (mise, for trust) is enabled but not installed. `message` names the setting, so a
    /// client shows it as is.
    #[error("{message}")]
    IntegrationUnavailable {
        integration: crate::integrations::Integration,
        program: String,
        message: String,
    },
    #[error("{message}")]
    Failed { message: String },
}

/// What a refused deletion would take, after the worker's path.
fn leftover(lines: &[String], flagged: &[String]) -> &'static str {
    match (lines.is_empty(), flagged.is_empty()) {
        (false, false) => "has uncommitted changes or unpushed commits, and flagged sessions",
        (true, false) => "has flagged sessions",
        (_, true) => "has uncommitted changes or unpushed commits",
    }
}

/// What a worker's creation is doing, as it reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerPhase {
    /// Waiting for the source's other worker operations.
    Waiting,
    /// Working on this Mac: cloning, checking out.
    Local,
    /// Reading the remote; `retry` once the connection failed and the read is tried again.
    Remote { retry: Option<RemoteRetry> },
}

/// Why an existing `<repo>.workers` can't hold workers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotAWorkersDir {
    /// A file, or anything else that isn't a folder.
    NotAFolder,
    /// A symbolic link: Piton never follows one to put a worker somewhere else.
    Symlink,
    /// A Git checkout of its own: a worker is never put inside another repository.
    Checkout,
}

impl NotAWorkersDir {
    fn describe(self) -> &'static str {
        match self {
            NotAWorkersDir::NotAFolder => "not a folder",
            NotAWorkersDir::Symlink => "a symbolic link",
            NotAWorkersDir::Checkout => "a Git checkout of its own",
        }
    }
}

/// The state of the folder a source's workers go in, before a worker is created in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkersDir {
    /// It isn't there yet: this creation makes it, and removes it again when the creation fails.
    Missing,
    /// A plain folder, holding the source's other workers (or nothing).
    Present,
}

impl WorkerRefusal {
    pub fn integration_unavailable(unavailable: crate::integrations::Unavailable) -> Self {
        Self::IntegrationUnavailable {
            message: unavailable.to_string(),
            integration: unavailable.integration,
            program: unavailable.program,
        }
    }
}

impl From<ProjectError> for WorkerRefusal {
    fn from(e: ProjectError) -> Self {
        Self::Failed { message: e.to_string() }
    }
}

impl From<project::place::PlaceRefusal> for WorkerRefusal {
    fn from(refusal: project::place::PlaceRefusal) -> Self {
        use project::place::PlaceRefusal;
        match refusal {
            PlaceRefusal::Gone { path } => Self::NotARepository { path },
            PlaceRefusal::Unreadable { .. }
            | PlaceRefusal::Inside { .. }
            | PlaceRefusal::Another { .. }
            | PlaceRefusal::NotItsWorker { .. }
            | PlaceRefusal::SourceGone { .. }
            | PlaceRefusal::NoWorkers { .. }
            | PlaceRefusal::Misplaced { .. }
            | PlaceRefusal::Replaced { .. }
            | PlaceRefusal::AnotherProject { .. }
            | PlaceRefusal::NotItsClone { .. }
            | PlaceRefusal::Shared { .. } => Self::Failed {
                message: refusal.to_string(),
            },
        }
    }
}

impl From<DepotRefusal> for WorkerRefusal {
    fn from(e: DepotRefusal) -> Self {
        Self::Failed { message: e.to_string() }
    }
}

impl From<UpdateError> for WorkerRefusal {
    fn from(e: UpdateError) -> Self {
        match e {
            UpdateError::Blocked(blocked) => Self::ProtectedFilesUpdate(*blocked),
            UpdateError::Denied { into, files } => Self::UpdateDenied { into, files },
            UpdateError::Connection { ref checkout, .. }
            | UpdateError::Authentication { ref checkout, .. }
            | UpdateError::Fetch { ref checkout, .. }
            | UpdateError::NoBranch { ref checkout, .. } => Self::Fetch {
                checkout: checkout.clone(),
                message: e.to_string(),
            },
            UpdateError::Private { .. }
            | UpdateError::Apply { .. }
            | UpdateError::Merge { .. }
            | UpdateError::Checkout { .. }
            | UpdateError::Ref { .. } => Self::Failed { message: e.to_string() },
        }
    }
}

type Result<T> = std::result::Result<T, WorkerRefusal>;

/// The source checkout's `[workers.permissions]`, from its configuration chain, the committed file's `"allow"`s kept as
/// `filter` says.
fn permissions(
    source: &Path,
    paths: &crate::config::Paths,
    filter: &crate::config::KeptGrants,
) -> Result<crate::config::WorkerPermissions> {
    let workspace = project::Workspace {
        path: source.to_path_buf(),
        checkout: source.to_path_buf(),
        relation: Relation::Source,
    };
    let resolved = crate::config::resolve(&workspace, paths, crate::config::SessionRuntime::Host, filter)
        .map_err(|e| WorkerRefusal::InvalidConfiguration { message: e.to_string() })?;
    let workers = resolved
        .workers
        .map_err(|e| WorkerRefusal::InvalidConfiguration { message: e.to_string() })?;
    Ok(workers.permissions)
}

/// What `[workers.permissions] update_protected_files` says about an update that changes protected files.
pub fn protected_files_rule(
    source: &Path,
    paths: &crate::config::Paths,
    filter: &crate::config::KeptGrants,
) -> Result<crate::config::PermissionMode> {
    Ok(permissions(source, paths, filter)?.update_protected_files())
}

fn failed(message: impl Into<String>) -> WorkerRefusal {
    WorkerRefusal::Failed {
        message: message.into(),
    }
}

/// `source` when it's still the source checkout the caller found, and a repository Git works with: never another one looked
/// up from it.
fn checked_source(source: &Path) -> Result<PathBuf> {
    let not_one = || WorkerRefusal::NotARepository { path: source.into() };
    let place = project::place::CheckoutPlace::kept_source(source)?;
    let root = git_ok(place.checkout(), &["rev-parse", "--show-toplevel"]).map_err(|_| not_one())?;
    match Path::new(&root) == place.checkout() {
        true => Ok(place.checkout().to_path_buf()),
        false => Err(not_one()),
    }
}

/// Clones the source's working tree as it is into a new worker, to be brought to the remote's default branch with
/// [`Cloned::reset`]. The source isn't changed. With `mise`, a worker of a mise-trusted source is trusted too: its
/// config files are the source's, cloned, so cloning never grants trust the user hasn't given. `paths` locates the
/// configuration chain the skip list and the update setting come from. `found` is what the relations say the request's
/// work item starts from (`State::work_base`), when it names one. All of it was decided for the repository `of`: another
/// one that's at the source by now is refused before anything is made.
pub fn clone(
    request: &CreateRequest,
    of: &Repository,
    found: Option<WorkBase>,
    mise: Option<&Mise>,
    paths: &crate::config::Paths,
    filter: &crate::config::KeptGrants,
) -> Result<Cloned> {
    let source = checked_source(&request.source)?;
    let look = |path: &Path| Repository::at(path).map_err(|e| failed(format!("can't read {}: {e}", path.display())));
    let from = look(&source)?;
    if !from.continues(of) {
        return Err(project::place::PlaceRefusal::Replaced { path: source }.into());
    }
    let slug = project::name::slug(&request.name).ok_or_else(|| WorkerRefusal::InvalidName {
        name: request.name.clone(),
    })?;
    let container = project::workers_dir(&source).ok_or_else(|| failed("source has no parent"))?;
    let container_state = workers_dir_state(&container)?;
    let path = path(&source, &slug);
    if path.symlink_metadata().is_ok() {
        return Err(WorkerRefusal::Exists { path });
    }
    let workspace = project::Workspace {
        path: source.clone(),
        checkout: source.clone(),
        relation: Relation::Source,
    };
    let workers = crate::config::resolve_launch(&workspace, paths, filter)
        .map_err(|e| WorkerRefusal::InvalidConfiguration { message: e.to_string() })?
        .workers;
    let skip_list = workers.clone.skipped_paths;
    let base = Base::of(&source, request.item_id.as_deref(), found)?;
    let rule = protected_files_rule(&source, paths, filter)?;
    no_linked_settings(&source)?;

    // Created outside the cleanup below, so a failure never removes a directory this call didn't create.
    match container_state {
        WorkersDir::Missing => mkdir_like(&source, &container)?,
        WorkersDir::Present => {}
    }
    if let Err(e) = mkdir_like(&source, &path) {
        match container_state {
            WorkersDir::Missing => remove_if_empty(&container),
            WorkersDir::Present => {}
        }
        return Err(e);
    }
    let mut made = Made::Copying(look(&path)?);
    let label = request.label.clone().unwrap_or_else(|| request.name.clone());
    let mut trusted = None;
    let result = (|| {
        let skip = skipped(&skip_list);
        clone_tree(&source, &path, &skip, Folder::Checkout, &mut |_| {})?;
        made = match made.is_at(&path) {
            true => Made::Whole(look(&path)?),
            false => return Err(replaced(&path)),
        };
        // A link made meanwhile.
        no_linked_settings(&source)?;
        link_shared(&source, &path)?;
        // The layout claim and the shown name; the item and base are in the state database.
        for (key, value) in [
            ("agent.source", source.to_string_lossy().into_owned()),
            ("agent.label", label.clone()),
        ] {
            git_ok(&path, &["config", "--local", key, &value]).map_err(failed)?;
        }
        if let Some(mise) = mise
            && mise.trusts(&source).map_err(failed)?
        {
            // mise may have taken a while: its trust is for the clone alone.
            if !made.is_at(&path) {
                return Err(replaced(&path));
            }
            mise.trust(&path)
                .map_err(|e| failed(format!("can't trust the mise config of {}: {e}", path.display())))?;
            trusted = Some(mise.clone());
        }
        match made.is_at(&path) {
            true => Ok(()),
            false => Err(replaced(&path)),
        }
    })();
    let cloned = Cloned {
        worker: WorkerInfo {
            path,
            source,
            label,
            item_id: request.item_id.clone(),
            base,
        },
        from,
        made,
        update: request.update.clone(),
        rule,
        container,
        container_state,
        trusted,
    };
    match result {
        Ok(()) => Ok(cloned),
        Err(e) => {
            cloned.discard();
            Err(e)
        }
    }
}

/// Git's state for an operation in progress in the source (a rebase, a merge, a cherry-pick, a revert), its linked
/// worktrees, and its index lock: none of them is the worker's, and a checkout leaves some in place.
const GIT_OPERATION_STATE: [&str; 8] = [
    ".git/rebase-merge",
    ".git/rebase-apply",
    ".git/sequencer",
    ".git/MERGE_HEAD",
    ".git/CHERRY_PICK_HEAD",
    ".git/REVERT_HEAD",
    ".git/worktrees",
    ".git/index.lock",
];

/// A worker cloned from its source's working tree as it is, not yet brought to its base branch: [`Cloned::reset`]
/// does that with Git in the worker's own sandbox, which the daemon builds once the clone exists. Whatever ends it
/// without a reset calls [`Cloned::discard`].
#[derive(Debug)]
pub struct Cloned {
    worker: WorkerInfo,
    /// The repository that was at the source when it began, and the clone it made.
    from: Repository,
    made: Made,
    update: ProtectedFilesAnswer,
    rule: crate::config::PermissionMode,
    container: PathBuf,
    container_state: WorkersDir,
    /// The mise this creation trusted the worker's config with, to drop that trust when it's discarded.
    trusted: Option<Mise>,
}

/// What a creation put at the worker's path: what tells it from what someone else put there since.
#[derive(Debug)]
enum Made {
    /// Its folder, as it was before the source's tree was copied into it: its Git folder may not be there yet.
    Copying(Repository),
    /// The whole copy, with its own Git folder.
    Whole(Repository),
}

impl Made {
    /// Whether it's still what is at `path`. Asked right before anything there is changed or removed, never remembered
    /// over a wait.
    fn is_at(&self, path: &Path) -> bool {
        match self {
            Made::Copying(folder) => folder.folder_is_at(path),
            Made::Whole(repository) => repository.is_at(path),
        }
    }

    fn repository(&self) -> &Repository {
        match self {
            Made::Copying(repository) | Made::Whole(repository) => repository,
        }
    }

    fn into_repository(self) -> Repository {
        match self {
            Made::Copying(repository) | Made::Whole(repository) => repository,
        }
    }
}

/// A worker that's ready, and which clone it is.
#[derive(Debug)]
pub struct MadeWorker {
    pub worker: WorkerInfo,
    pub repository: Repository,
}

fn replaced(path: &Path) -> WorkerRefusal {
    failed(format!(
        "another folder was put at {} while the worker was made: try again",
        path.display()
    ))
}

impl Cloned {
    pub fn worker(&self) -> &WorkerInfo {
        &self.worker
    }

    /// The repository it's a clone of.
    pub fn from(&self) -> &Repository {
        &self.from
    }

    /// Brings the clone to its base branch at the remote's commit (`remote::branch_tip`, `update::reset_worker`), telling
    /// `phase` what it does; a refusal or failure discards it. Refused too when it, or its source, was replaced meanwhile.
    pub fn reset(self, git: &dyn GitRunner, depot: &Depot, phase: &dyn Fn(WorkerPhase)) -> Result<MadeWorker> {
        let worker = &self.worker;
        let branch = worker.base.branch();
        let site = Site::new(git, self.made.repository()).beside(&self.from);
        phase(WorkerPhase::Remote { retry: None });
        let retrying = |retry| phase(WorkerPhase::Remote { retry: Some(retry) });
        let tip = remote::branch_tip(&site, depot, &worker.path, branch, &retrying).and_then(|tip| {
            remote::prepare_checkout(&site, depot, &worker.path, &tip, &retrying)?;
            Ok(tip)
        });
        phase(WorkerPhase::Local);
        let still = || match (self.made.is_at(&worker.path), self.from.is_at(&worker.source)) {
            (true, true) => Ok(()),
            (false, _) => Err(replaced(&worker.path)),
            (true, false) => Err(replaced(&worker.source)),
        };
        let reset = tip.map_err(WorkerRefusal::from).and_then(|tip| {
            update::reset_worker(&site, &worker.source, branch, &tip, &self.update, self.rule)?;
            still()
        });
        match reset {
            Ok(()) => {
                crate::log!(
                    "worker created: {} (from {}, on {})",
                    worker.path.display(),
                    worker.source.display(),
                    worker.base.describe()
                );
                Ok(MadeWorker {
                    worker: self.worker,
                    repository: self.made.into_repository(),
                })
            }
            Err(e) => {
                self.discard();
                Err(e)
            }
        }
    }

    /// Removes the clone, the mise trust this creation gave it, and the `<repo>.workers` folder when this creation made
    /// it and it's empty again. Another repository at its path, or in its folder, isn't its to remove.
    pub fn discard(self) {
        let path = &self.worker.path;
        if let Some(mise) = &self.trusted
            && let Err(e) = mise.untrust(path)
        {
            crate::log!("warning: can't drop mise trust for {}: {e}", path.display());
        }
        // mise may have taken a while.
        if !self.made.is_at(path) {
            crate::log!("worker {}: something else is there now, so it stays", path.display());
            return;
        }
        let _ = std::fs::remove_dir_all(path);
        match self.container_state {
            WorkersDir::Missing => remove_if_empty(&self.container),
            WorkersDir::Present => {}
        }
    }
}

/// Creates a worker in one call, with `git` for the clone's reset (tests; the daemon builds the worker's sandbox
/// between [`clone`] and [`Cloned::reset`]).
#[cfg(test)]
pub fn create(
    request: &CreateRequest,
    found: Option<WorkBase>,
    mise: Option<&Mise>,
    paths: &crate::config::Paths,
    filter: &crate::config::KeptGrants,
    git: &dyn GitRunner,
) -> Result<WorkerInfo> {
    let of = Repository::at(&checked_source(&request.source)?).map_err(|e| failed(e.to_string()))?;
    let cloned = clone(request, &of, found, mise, paths, filter)?;
    let depot = project::depot::tests::of(&cloned.worker.source);
    cloned.reset(git, &depot, &|_| {}).map(|made| made.worker)
}

/// Where a worker of `source` named `slug` lives: `<parent>/<repo>.workers/<slug>`. A source with no parent (the file
/// system root) can't have workers; its path is never created, since creation refuses first.
pub fn path(source: &Path, slug: &project::name::Slug) -> PathBuf {
    project::workers_dir(source)
        .unwrap_or_else(|| source.to_path_buf())
        .join(slug.as_str())
}

/// Whether `container` can hold a new worker, without following a symlink: missing, or a plain folder that isn't a
/// checkout of its own.
fn workers_dir_state(container: &Path) -> Result<WorkersDir> {
    let refuse = |what| WorkerRefusal::BadWorkersDir {
        path: container.to_path_buf(),
        what,
    };
    let meta = match container.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(WorkersDir::Missing),
        Err(e) => return Err(failed(format!("can't read {}: {e}", container.display()))),
    };
    let kind = meta.file_type();
    match (kind.is_symlink(), kind.is_dir()) {
        (true, _) => Err(refuse(NotAWorkersDir::Symlink)),
        (false, false) => Err(refuse(NotAWorkersDir::NotAFolder)),
        (false, true) if container.join(".git").symlink_metadata().is_ok() => Err(refuse(NotAWorkersDir::Checkout)),
        (false, true) => Ok(WorkersDir::Present),
    }
}

/// Finder's folder view settings, the one file a folder Piton made can gain without anyone putting it there.
const FINDER_STATE: &str = ".DS_Store";

/// Removes the folder a source's workers live in once it holds none: empty, or holding only Finder's `.DS_Store`. A
/// folder with anything else in it stays, and a failure is only logged: an empty folder left behind is harmless.
pub(super) fn remove_if_empty(container: &Path) {
    let entries = match std::fs::read_dir(container) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            crate::log!("warning: can't read {}: {e}", container.display());
            return;
        }
    };
    let mut finder_state = false;
    for entry in entries {
        match entry {
            Ok(entry) if entry.file_name() == FINDER_STATE => finder_state = true,
            Ok(_) => return,
            Err(e) => {
                crate::log!("warning: can't read {}: {e}", container.display());
                return;
            }
        }
    }
    if finder_state && let Err(e) = std::fs::remove_file(container.join(FINDER_STATE)) {
        crate::log!("warning: can't remove {}: {e}", container.join(FINDER_STATE).display());
        return;
    }
    if let Err(e) = std::fs::remove_dir(container) {
        crate::log!("warning: can't remove {}: {e}", container.display());
    }
}

/// The source's default branch, from `refs/remotes/origin/HEAD`.
pub fn default_branch(source: &Path) -> Result<String> {
    let default = git_ok(
        source,
        &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"],
    )
    .map_err(|_| WorkerRefusal::UnknownDefault {
        checkout: source.into(),
    })?;
    Ok(default.trim_start_matches("origin/").to_string())
}

fn segments(path: &str) -> Vec<String> {
    path.split('/').map(str::to_string).collect()
}

/// What a clone leaves out: the configured paths, the shared folder, and Git's operations in progress.
fn skipped(configured: &[String]) -> Vec<Vec<String>> {
    let own = std::iter::once(SHARED_PATH).chain(GIT_OPERATION_STATE);
    configured.iter().map(String::as_str).chain(own).map(segments).collect()
}

/// Refuses a worker of a `source` whose local settings lead to a file in the checkout: the clone would have a copy.
fn no_linked_settings(source: &Path) -> Result<()> {
    match project::private_files::linked_inside(source).map_err(|e| failed(e.to_string()))? {
        None => Ok(()),
        Some(led) => Err(failed(format!(
            "{} leads to {}, inside the checkout, and workers get no copy of local settings: move that file to the link's place, \
             or out of the checkout, and create the worker again",
            led.name.display(),
            led.target.display()
        ))),
    }
}

/// Which folder [`clone_tree`] is in.
#[derive(Clone, Copy)]
enum Folder {
    Checkout,
    /// The checkout's `.piton/`. The user's local settings in it aren't cloned: Piton reads the source's. One that Git tracks comes with the checkout.
    Piton,
    Other,
}

/// Clones `src` into the existing empty directory `dst`, entry by entry with clonefile(2) (which clones a whole tree in
/// one call), except the `skip` paths: each directory on the way to a skipped path is created and walked instead.
/// `visiting` hears of each folder before it's read, for tests that change it then.
fn clone_tree(
    src: &Path,
    dst: &Path,
    skip: &[Vec<String>],
    folder: Folder,
    visiting: &mut dyn FnMut(&Path),
) -> Result<()> {
    visiting(src);
    let entries = std::fs::read_dir(src).map_err(|e| failed(format!("can't read {}: {e}", src.display())))?;
    for entry in entries {
        let entry = entry.map_err(|e| failed(format!("can't read {}: {e}", src.display())))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let (from, to) = (entry.path(), dst.join(entry.file_name()));
        let inside = match folder {
            // In any case of the letters, as the disk finds it.
            Folder::Checkout if name.eq_ignore_ascii_case(crate::config::PITON_DIR) => Folder::Piton,
            Folder::Piton if project::private_files::is_private(&entry.file_name()) => continue,
            Folder::Checkout | Folder::Piton | Folder::Other => Folder::Other,
        };
        // Paths that start with this entry: either the entry itself (skip it) or something inside it (walk it).
        let below: Vec<Vec<String>> = skip
            .iter()
            .filter(|s| s.first() == Some(&name))
            .map(|s| s[1..].to_vec())
            .collect();
        if below.is_empty() && !matches!(inside, Folder::Piton) {
            clonefile(&from, &to)?;
        } else if below.iter().any(Vec::is_empty) {
            // Skipped.
        } else if entry
            .file_type()
            .map(|t| t.is_dir() && !t.is_symlink())
            .unwrap_or(false)
        {
            mkdir_like(&from, &to)?;
            clone_tree(&from, &to, &below, inside, visiting)?;
        } else {
            // Not a real directory (e.g. a symlink): nothing to skip inside it.
            clonefile(&from, &to)?;
        }
    }
    Ok(())
}

fn mkdir_like(src: &Path, dst: &Path) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let mode = std::fs::metadata(src)
        .map_err(|e| failed(format!("{}: {e}", src.display())))?
        .permissions()
        .mode();
    std::fs::DirBuilder::new()
        .mode(mode & 0o7777)
        .create(dst)
        .map_err(|e| failed(format!("can't create {}: {e}", dst.display())))
}

#[allow(unsafe_code)]
fn clonefile(src: &Path, dst: &Path) -> Result<()> {
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(|_| failed(format!("bad path {}", p.display())));
    let (s, d) = (c(src)?, c(dst)?);
    const CLONE_NOFOLLOW: u32 = 0x0001;
    // SAFETY: `s` and `d` are valid NUL-terminated strings that outlive the call; clonefile(2) only reads them.
    let rc = unsafe { libc::clonefile(s.as_ptr(), d.as_ptr(), CLONE_NOFOLLOW) };
    if rc != 0 {
        return Err(failed(format!(
            "can't clone {}: {}",
            src.display(),
            std::io::Error::last_os_error()
        )));
    }
    Ok(())
}

/// Links the worker's `.piton/.local` to the source's, when the source has one.
fn link_shared(source: &Path, worker: &Path) -> Result<()> {
    let shared = source.join(SHARED_PATH);
    if !shared.is_dir() {
        return Ok(());
    }
    let target = worker.join(SHARED_PATH);
    // Never touch anything reached through a symlinked ancestor.
    let parent = target.parent().ok_or_else(|| failed("bad shared path"))?;
    let real_parent = std::fs::canonicalize(parent).map_err(|e| failed(format!("{}: {e}", parent.display())))?;
    let real_worker = std::fs::canonicalize(worker).map_err(|e| failed(format!("{}: {e}", worker.display())))?;
    if !real_parent.starts_with(&real_worker) {
        return Err(failed(format!(
            "can't link {SHARED_PATH}: its parent isn't a directory inside the worker"
        )));
    }
    std::os::unix::fs::symlink(&shared, &target).map_err(|e| failed(format!("can't link {SHARED_PATH}: {e}")))
}

/// Has the worker at `path`, whose source was at `from`, name `to`: its layout claim, and its `.piton/.local` link when that
/// led to the old source's or isn't there. Anything else in the link's place is the worker's own, and stays. The link comes
/// first: whatever keeps it from being made leaves the claim as it was.
pub(super) fn rename_source(path: &Path, from: &Path, to: &Path) -> std::result::Result<(), String> {
    let link = path.join(SHARED_PATH);
    // Never through a folder that's a link: what's behind it isn't the worker's.
    let folder = link.parent().and_then(|folder| folder.symlink_metadata().ok());
    if folder.as_ref().is_some_and(|folder| folder.is_symlink()) {
        return Err(format!("{} has a link in the place of a folder", path.display()));
    }
    match std::fs::read_link(&link) {
        // Also when nothing is at `to`: it's undone that way.
        Ok(leads) if leads == from.join(SHARED_PATH) => std::fs::remove_file(&link)
            .and_then(|()| std::os::unix::fs::symlink(to.join(SHARED_PATH), &link))
            .map_err(|e| format!("can't change {}: {e}", link.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && folder.is_some() => {
            link_shared(to, path).map_err(|e| e.to_string())?;
        }
        Ok(_) | Err(_) => {}
    }
    git_ok(path, &["config", "--local", "agent.source", &to.to_string_lossy()]).map(drop)
}

/// The workers of the source checkout `source`: the folders in its `<repo>.workers` that resolve to it. No such folder, no
/// workers.
pub fn list(source: &Path, recorded: Recorded<'_>) -> Result<Vec<WorkerInfo>> {
    let source = checked_source(source)?;
    workers_of(&source, &recorded(&source))
}

/// The workers of the source checkout `source`, with its recorded rows.
fn workers_of(source: &Path, rows: &[WorkerRow]) -> Result<Vec<WorkerInfo>> {
    let source = source.to_path_buf();
    let container = project::workers_dir(&source).ok_or_else(|| failed("source has no parent"))?;
    let entries = match workers_dir_state(&container) {
        Ok(WorkersDir::Missing) => return Ok(Vec::new()),
        Ok(WorkersDir::Present) => {
            std::fs::read_dir(&container).map_err(|e| failed(format!("can't read {}: {e}", container.display())))?
        }
        // A file or link by that name holds no workers of this source.
        Err(WorkerRefusal::BadWorkersDir { .. }) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut workers = Vec::new();
    for entry in entries.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        if let Ok(info) = info_with(&entry.path(), |_| rows.to_vec())
            && info.source == source
        {
            workers.push(info);
        }
    }
    workers.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(workers)
}

/// A work item a worker is for, as recorded: what's already active in Piton, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerItem {
    pub item_id: String,
    pub worker: PathBuf,
}

/// The work items `source`'s workers are for, each with its worker, in the workers' order, from its recorded rows
/// (`source` is a resolved source checkout, `Workspace::source`). A row whose folder is gone is skipped.
pub fn items(rows: &[WorkerRow]) -> Vec<WorkerItem> {
    rows.iter()
        .filter(|row| row.path.is_dir())
        .filter_map(|row| {
            Some(WorkerItem {
                item_id: row.item.clone()?,
                worker: row.path.clone(),
            })
        })
        .collect()
}

/// The worker containing `path`: the worker itself, or the worker a folder inside it belongs to. `NotAWorker` when it's
/// in none, including a checkout whose `agent.source` claim doesn't match the layout. Read from the checkout's Git
/// config and the layout, as the daemon decides it, so editors never check the layout themselves; its item and base
/// from `recorded`.
pub fn containing(path: &Path, recorded: Recorded<'_>) -> Result<WorkerInfo> {
    let canonical = std::fs::canonicalize(path).map_err(|_| WorkerRefusal::NotAWorker { path: path.into() })?;
    match project::resolve(&canonical) {
        Ok(workspace) => match workspace.relation {
            Relation::Worker { .. } => info(&workspace.checkout, recorded),
            Relation::Source => Err(WorkerRefusal::NotAWorker { path: canonical }),
        },
        Err(ProjectError::BadWorker { path, .. }) => Err(WorkerRefusal::NotAWorker { path }),
        Err(e @ ProjectError::Unknown { .. }) => Err(e.into()),
    }
}

/// The worker at `path`: its layout claim and label from its Git config, its item and base from its source's recorded
/// rows. A worker they don't have, or have without a base, has no item, and the default branch as its base (`unrecorded`).
pub fn info(path: &Path, recorded: Recorded<'_>) -> Result<WorkerInfo> {
    info_with(path, recorded)
}

fn info_with(path: &Path, recorded: impl Fn(&Path) -> Vec<WorkerRow>) -> Result<WorkerInfo> {
    let path = std::fs::canonicalize(path).map_err(|_| WorkerRefusal::NotAWorker { path: path.into() })?;
    let workspace = project::resolve(&path)?;
    // The worker itself, not a folder inside one: deleting `<worker>/src` mustn't delete the worker.
    let (Relation::Worker { source, .. }, true) = (workspace.relation, workspace.checkout == path) else {
        return Err(WorkerRefusal::NotAWorker { path });
    };
    let get = |key: &str| git_ok(&path, &["config", "--local", "--get", key]).ok();
    let row = recorded(&source).into_iter().find(|row| row.path == path);
    let recorded = row.and_then(|row| row.base.map(|branch| (row.item, Base::Recorded { branch })));
    let (item_id, base) = match recorded {
        Some(recorded) => recorded,
        None => (
            None,
            Base::Default {
                branch: default_branch(&source)?,
                why: NoRecord::Unrecorded,
            },
        ),
    };
    Ok(WorkerInfo {
        label: get("agent.label").unwrap_or_else(|| {
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        }),
        item_id,
        base,
        source,
        path,
    })
}

/// Checks that `worker` is one a deletion may remove, changing nothing.
pub fn check_removable(worker: &WorkerInfo) -> Result<()> {
    match project::is_worker_layout(&worker.path, &worker.source) && worker.path.join(".git").is_dir() {
        true => Ok(()),
        false => Err(WorkerRefusal::NotAWorker {
            path: worker.path.clone(),
        }),
    }
}

use super::git::read as git_ok;

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;
    use crate::project::update::tests::Recorder;

    /// Local settings that lead to a file in the checkout: no worker, whoever has the file, and nothing is made.
    #[test]
    fn settings_linked_into_the_checkout_refuse_the_worker() {
        let (_dir, source) = fixture();
        let parent = source.parent().unwrap();
        let p = paths(parent);
        std::fs::write(source.join(".git/info/exclude"), "/.piton/*.local.*\n/private\n").unwrap();
        std::fs::create_dir(source.join("private")).unwrap();
        std::fs::write(source.join("private/mcp.json"), "mine").unwrap();
        std::fs::write(source.join("tracked.json"), "shared").unwrap();
        git(&source, &["add", "tracked.json"]);
        std::fs::write(source.join(".git/hooks-file"), "#!/bin/sh\n").unwrap();
        std::fs::write(parent.join("outside.json"), "theirs").unwrap();
        let link = source.join(".piton/mcp.local.json");
        let above = parent.join(".piton/mcp.local.json");
        std::fs::create_dir(parent.join(".piton")).unwrap();
        let create = |name: &str| create_found(&request(&source, name, ProtectedFilesAnswer::Ask), None, None, &p);
        for (link, to) in [
            (&link, "private/mcp.json"),
            (&link, "tracked.json"),
            (&link, ".git/hooks-file"),
            (&link, "not-there.json"),
            (&above, "private/mcp.json"),
        ] {
            std::os::unix::fs::symlink(source.join(to), link).unwrap();
            let refused = create("one").unwrap_err().to_string();
            for part in [link.to_str().unwrap(), to, "create the worker again"] {
                assert!(refused.contains(part), "{to}: {refused}");
            }
            assert!(!parent.join("repo.workers").exists(), "{to}: nothing is made");
            std::fs::remove_file(link).unwrap();
        }
        // A folder is no settings, and a file elsewhere isn't in the clone.
        for (name, to) in [("two", source.join("apps")), ("three", parent.join("outside.json"))] {
            std::os::unix::fs::symlink(&to, &link).unwrap();
            let made = create(name).unwrap().path;
            assert!(made.join(".piton/mcp.local.json").symlink_metadata().is_err(), "{name}");
            std::fs::remove_file(&link).unwrap();
        }
        // `.piton` itself leads there, with work files.
        std::fs::rename(source.join(".piton"), source.join("settings")).unwrap();
        std::fs::create_dir_all(source.join("settings/.local")).unwrap();
        std::os::unix::fs::symlink(source.join("settings"), source.join(".piton")).unwrap();
        let refused = create("four").unwrap_err().to_string();
        assert!(refused.contains("settings, inside the checkout"), "{refused}");
        assert!(!parent.join("repo.workers/four").exists());
    }

    /// Every file and link below `folder` but those in `but`, with what it holds and its permissions.
    fn everything(folder: &Path, but: &Path) -> std::collections::BTreeMap<PathBuf, (Vec<u8>, u32)> {
        use std::os::unix::fs::PermissionsExt;
        let mut found = std::collections::BTreeMap::new();
        let mut folders = vec![folder.to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap().flatten() {
                let (path, meta) = (entry.path(), entry.path().symlink_metadata().unwrap());
                let holds = match meta.file_type() {
                    _ if path == but => continue,
                    kind if kind.is_dir() => {
                        folders.push(path.clone());
                        Vec::new()
                    }
                    kind if kind.is_symlink() => {
                        std::fs::read_link(&path).unwrap().into_os_string().into_encoded_bytes()
                    }
                    _ => std::fs::read(&path).unwrap(),
                };
                found.insert(path, (holds, meta.permissions().mode()));
            }
        }
        found
    }

    /// A relative link leads to one place from the source and to another from the worker, such as another worker's files.
    /// Making a worker, or giving up on one, changes nothing at either.
    #[test]
    fn a_new_worker_changes_nothing_outside_itself() {
        let (_dir, source) = fixture();
        let parent = source.parent().unwrap();
        let p = paths(parent);
        std::fs::write(source.join(".git/info/exclude"), "/.piton\n/notes\n/file\n").unwrap();
        let create = |name: &str| create_found(&request(&source, name, ProtectedFilesAnswer::Ask), None, None, &p);
        let other = create("other").unwrap().path;
        for folder in [parent.join("other"), other] {
            for path in [
                "mcp.json",
                "x.local.json",
                ".piton-1-2/.git/mcp.json",
                ".piton/.piton-3-4/.git/x",
            ] {
                std::fs::create_dir_all(folder.join(path).parent().unwrap()).unwrap();
                std::fs::write(folder.join(path), "theirs").unwrap();
            }
        }
        let link = |to: &str, at: &str| std::os::unix::fs::symlink(to, source.join(at)).unwrap();
        link("../other", "notes");
        link("../other/mcp.json", "file");
        link("../../other", ".piton/more");
        link("../notes/mcp.json", ".piton/mcp.local.json");
        link("../../other/x.local.json", ".piton/x.local.json");
        std::fs::create_dir_all(source.join(".piton/.piton-5-6/.git")).unwrap();
        std::fs::write(source.join(".piton/.piton-5-6/.git/mcp.local.json"), "waiting").unwrap();

        let one = parent.join("repo.workers/one");
        let before = everything(parent, &one);
        assert!(before.len() > 30, "it sees the files");
        assert_eq!(create("one").unwrap().path, one);
        assert_eq!(everything(parent, &one), before);
        let (from_worker, from_source) = (one.join("notes"), source.join("notes"));
        let leads = |link: &Path| std::fs::canonicalize(link).unwrap();
        assert_ne!(leads(&from_worker), leads(&from_source), "the same link, another place");
        for left_out in ["mcp.local.json", "x.local.json", ".piton-5-6"] {
            assert!(
                one.join(".piton").join(left_out).symlink_metadata().is_err(),
                "{left_out}"
            );
        }
        // One that's given up halfway.
        let two = parent.join("repo.workers/two");
        let request = request(&source, "two", ProtectedFilesAnswer::Ask);
        let of = Repository::at(&source).unwrap();
        let cloned = clone(&request, &of, None, None, &p, &crate::config::KeptGrants::none()).unwrap();
        assert!(two.exists());
        cloned.discard();
        let after = everything(parent, &one);
        assert_eq!(after, before);
    }

    /// What's decided for one repository isn't done to another one that's at its path by then.
    #[test]
    fn a_worker_is_made_only_from_the_repository_its_for() {
        let (_dir, source) = fixture();
        let root = source.parent().unwrap();
        let of = Repository::at(&source).unwrap();
        std::fs::rename(&source, root.join("away")).unwrap();
        git(
            root,
            &[
                "clone",
                "-q",
                "origin.git",
                source.file_name().unwrap().to_str().unwrap(),
            ],
        );
        let request = request(&source, "one", ProtectedFilesAnswer::Ask);
        let Err(refused) = clone(
            &request,
            &of,
            None,
            None,
            &paths(root),
            &crate::config::KeptGrants::none(),
        ) else {
            panic!("it was made")
        };
        assert!(refused.to_string().contains("another repository"), "{refused}");
        assert!(!project::workers_dir(&source).unwrap().exists());
    }

    /// Settings saved for the first time while the clone is being made aren't in it either.
    #[test]
    fn settings_made_during_the_clone_are_not_copied() {
        let dir = tempfile::tempdir().unwrap();
        let (source, clone) = (dir.path().join("source"), dir.path().join("clone"));
        std::fs::create_dir_all(source.join(".piton/.local")).unwrap();
        std::fs::create_dir(&clone).unwrap();
        std::fs::write(source.join(".piton/config.toml"), "").unwrap();
        clone_tree(&source, &clone, &skipped(&[]), Folder::Checkout, &mut |folder| {
            if folder.ends_with(".piton") {
                std::fs::write(folder.join("config.local.toml"), "private").unwrap();
            }
        })
        .unwrap();
        assert!(source.join(".piton/config.local.toml").exists());
        let copied: Vec<_> = std::fs::read_dir(clone.join(".piton")).unwrap().flatten().collect();
        assert_eq!(copied.len(), 1);
        assert_eq!(copied[0].file_name(), "config.toml");
    }

    fn leftovers(path: &Path) -> Vec<String> {
        let source = project::resolve(path).unwrap().source().to_path_buf();
        project::worker_leftovers(path, &source).lines()
    }

    /// `create`, with Git run on the host (sandboxes don't nest in a sandboxed test run).
    fn create_with_host(
        request: &CreateRequest,
        mise: Option<&Mise>,
        paths: &crate::config::Paths,
    ) -> Result<WorkerInfo> {
        create_found(request, None, mise, paths)
    }

    /// `create_with_host`, for a work item the relations say starts from `found`.
    fn create_found(
        request: &CreateRequest,
        found: Option<WorkBase>,
        mise: Option<&Mise>,
        paths: &crate::config::Paths,
    ) -> Result<WorkerInfo> {
        create(
            request,
            found,
            mise,
            paths,
            &crate::config::GrantFilter::All.into(),
            &Recorder::default(),
        )
    }

    /// No recorded rows: a worker reads as one the relations never saw.
    fn none(_: &Path) -> Vec<WorkerRow> {
        Vec::new()
    }

    /// The row the daemon records for `worker`.
    fn row(worker: &WorkerInfo) -> WorkerRow {
        WorkerRow {
            path: worker.path.clone(),
            item: worker.item_id.clone(),
            base: Some(worker.base.branch().to_string()),
        }
    }

    /// Plans and carries out a deletion, the way the daemon does.
    fn remove_now(worker: &WorkerInfo, force: bool, mise: Option<&Mise>) -> Result<()> {
        use crate::project::deletion;
        check_removable(worker)?;
        if !force {
            let lines = leftovers(&worker.path);
            if !lines.is_empty() {
                return Err(WorkerRefusal::Leftovers {
                    path: worker.path.clone(),
                    lines,
                    flagged: Vec::new(),
                    seen: String::new(),
                });
            }
        }
        let aside = deletion::aside_of(&worker.path, 1).unwrap();
        let clone = deletion::FolderOnDisk::of(&worker.path).unwrap();
        deletion::move_aside(&worker.path, clone, &aside, mise, || Ok(())).unwrap();
        deletion::clear(&aside, clone).unwrap();
        deletion::tidy(&aside);
        Ok(())
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn paths(root: &Path) -> crate::config::Paths {
        crate::config::Paths {
            home: root.to_path_buf(),
            global: root.join(".config/piton"),
        }
    }

    /// A source checkout with an origin, `.piton/.local`, a skipped folder, and a nested one kept.
    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let origin = root.join("origin.git");
        let source = root.join("repo");
        std::fs::create_dir_all(&source).unwrap();
        git(&root, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]);
        git(&source, &["init", "-q", "-b", "main"]);
        git(&source, &["config", "user.email", "t@t"]);
        git(&source, &["config", "user.name", "t"]);
        std::fs::write(source.join("README"), "hi").unwrap();
        std::fs::write(source.join(".gitignore"), "/apps/.build\n/.piton/.local\n").unwrap();
        std::fs::create_dir_all(source.join(".piton")).unwrap();
        std::fs::write(
            source.join(".piton/config.toml"),
            "[workers.clone]\nskipped_paths = [\"apps/.build/index-build\"]\n",
        )
        .unwrap();
        git(&source, &["add", "."]);
        git(&source, &["commit", "-q", "-m", "init"]);
        git(&source, &["remote", "add", "origin", origin.to_str().unwrap()]);
        git(&source, &["push", "-q", "-u", "origin", "main"]);
        git(&source, &["remote", "set-head", "origin", "main"]);
        std::fs::create_dir_all(source.join(".piton/.local/tasks")).unwrap();
        std::fs::create_dir_all(source.join("apps/.build/index-build/x")).unwrap();
        std::fs::create_dir_all(source.join("apps/.build/xcode")).unwrap();
        std::fs::write(source.join("apps/.build/xcode/keep"), "k").unwrap();
        (dir, source)
    }

    #[test]
    fn create_list_delete() {
        let (_dir, source) = fixture();
        let info = create_with_host(
            &CreateRequest {
                source: source.clone(),
                name: "Fix X".into(),
                label: None,
                item_id: Some("KID-5".into()),
                update: ProtectedFilesAnswer::Ask,
            },
            None,
            &paths(source.parent().unwrap()),
        )
        .unwrap();
        let container = source.parent().unwrap().join("repo.workers");
        let worker = container.join("fix-x");
        assert_eq!(info.path, worker);
        assert!(container.is_dir(), "the first worker creates the container");
        assert_eq!(info.label, "Fix X");
        assert!(worker.join("README").is_file());
        assert!(
            worker.join("apps/.build/xcode/keep").is_file(),
            "nested folder next to a skip is kept"
        );
        assert!(!worker.join("apps/.build/index-build").exists(), "skip list honored");
        let link = worker.join(SHARED_PATH);
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_link(&link).unwrap(), source.join(SHARED_PATH));

        // The worker resolves to its source, and the source's settings apply to it.
        let ws = project::resolve(&worker).unwrap();
        assert_eq!(
            ws.relation,
            Relation::Worker {
                source: source.clone(),
                name: "fix-x".into(),
            }
        );
        // A worker is no source: whoever asks from one names its source (`CheckoutPlace::source`).
        let from = |source: &Path| CreateRequest {
            source: source.to_path_buf(),
            name: "two".into(),
            label: Some("Second".into()),
            item_id: None,
            update: ProtectedFilesAnswer::Ask,
        };
        assert!(create_with_host(&from(&worker), None, &paths(source.parent().unwrap())).is_err());
        let second = create_with_host(
            &CreateRequest {
                source: source.clone(),
                name: "two".into(),
                label: Some("Second".into()),
                item_id: None,
                update: ProtectedFilesAnswer::Ask,
            },
            None,
            &paths(source.parent().unwrap()),
        )
        .unwrap();
        assert_eq!(second.source, source);

        let listed: Vec<_> = list(&source, &none).unwrap().into_iter().map(|w| w.path).collect();
        assert_eq!(
            listed,
            [container.join("fix-x"), container.join("two")],
            "only the container's workers of this source"
        );

        // Leftovers refuse a delete unless forced; the source's shared folder survives.
        std::fs::write(worker.join("new-file"), "x").unwrap();
        match remove_now(&info, false, None) {
            Err(WorkerRefusal::Leftovers { lines, .. }) => assert!(lines.iter().any(|l| l.contains("new-file"))),
            other => panic!("expected leftovers, got {other:?}"),
        }
        remove_now(&info, true, None).unwrap();
        assert!(!worker.exists());
        assert!(container.is_dir(), "kept while another worker is in it");
        assert!(source.join(SHARED_PATH).join("tasks").is_dir());

        // The last worker takes the container with it, Finder's `.DS_Store` included.
        std::fs::write(container.join(".DS_Store"), "").unwrap();
        remove_now(&second, true, None).unwrap();
        assert!(!container.exists(), "removed with the last worker");
        assert!(list(&source, &none).unwrap().is_empty(), "no container, no workers");
    }

    /// A container with something of the user's in it outlives its last worker.
    #[test]
    fn a_container_holding_other_files_stays() {
        let (_dir, source) = fixture();
        let p = paths(source.parent().unwrap());
        let one = create_with_host(&request(&source, "one", ProtectedFilesAnswer::Ask), None, &p).unwrap();
        let container = source.parent().unwrap().join("repo.workers");
        std::fs::write(container.join("notes.txt"), "mine").unwrap();
        remove_now(&one, true, None).unwrap();
        assert!(
            container.join("notes.txt").is_file(),
            "the user's file and its folder stay"
        );
        assert!(list(&source, &none).unwrap().is_empty(), "a file isn't a worker");
    }

    /// A `<repo>.workers` that isn't a plain folder refuses creation before anything changes, naming why.
    #[test]
    fn a_container_that_isnt_a_plain_folder_refuses() {
        let (dir, source) = fixture();
        let p = paths(source.parent().unwrap());
        let container = source.parent().unwrap().join("repo.workers");
        let before = git_ok(&source, &["rev-parse", "HEAD"]).unwrap();
        let refused = |what: NotAWorkersDir| {
            match create_with_host(&request(&source, "one", ProtectedFilesAnswer::Ask), None, &p) {
                Err(WorkerRefusal::BadWorkersDir { path, what: got }) => {
                    assert_eq!((path, got), (container.clone(), what));
                }
                other => panic!("expected BadWorkersDir {what:?}, got {other:?}"),
            }
            assert_eq!(
                git_ok(&source, &["rev-parse", "HEAD"]).unwrap(),
                before,
                "the source wasn't updated"
            );
        };

        std::fs::write(&container, "x").unwrap();
        refused(NotAWorkersDir::NotAFolder);
        std::fs::remove_file(&container).unwrap();

        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &container).unwrap();
        refused(NotAWorkersDir::Symlink);
        assert_eq!(
            std::fs::read_dir(&elsewhere).unwrap().count(),
            0,
            "nothing went through the link"
        );
        std::fs::remove_file(&container).unwrap();

        std::fs::create_dir_all(&container).unwrap();
        git(&container, &["init", "-q"]);
        refused(NotAWorkersDir::Checkout);
        assert!(list(&source, &none).unwrap().is_empty());

        let json = serde_json::to_value(WorkerRefusal::BadWorkersDir {
            path: container.clone(),
            what: NotAWorkersDir::Checkout,
        })
        .unwrap();
        assert_eq!(
            (json["kind"].as_str(), json["what"].as_str()),
            (Some("bad_workers_dir"), Some("checkout"))
        );
    }

    /// A creation that fails after making the container leaves nothing behind; one that finds it already there leaves
    /// it alone.
    #[test]
    fn a_failed_creation_removes_only_what_it_made() {
        let (_dir, source) = fixture();
        let p = paths(source.parent().unwrap());
        let container = source.parent().unwrap().join("repo.workers");
        // Fails after cloning: checking mise's trust in the source runs a program that isn't there.
        let broken = Mise {
            program: "/nonexistent/mise".into(),
            args: Vec::new(),
            env: Env::new(),
        };
        assert!(create_with_host(&request(&source, "one", ProtectedFilesAnswer::Ask), Some(&broken), &p).is_err());
        assert!(!container.exists(), "the container this creation made is gone");

        std::fs::create_dir_all(container.join("kept")).unwrap();
        assert!(create_with_host(&request(&source, "two", ProtectedFilesAnswer::Ask), Some(&broken), &p).is_err());
        assert!(!container.join("two").exists());
        assert!(
            container.join("kept").is_dir(),
            "a container that was there stays as it was"
        );
    }

    /// Another process puts a repository of its own there while mise runs: first as the clone is set up, then as a failed
    /// one is cleaned up. It stays, whether it took the clone's folder or only what's in it.
    #[test]
    fn a_failed_creation_leaves_what_took_its_clones_place() {
        let inside = "rm -rf \"$at\"/* \"$at\"/.[!.]*; git init -q \"$at\"; echo x > \"$at/theirs\"";
        let folder = "mv \"$at\" \"$at-moved\"; git init -q \"$at\"; echo x > \"$at/theirs\"";
        for replace in [inside, folder] {
            for during in ["trust", "untrust"] {
                let (_dir, source) = fixture();
                let p = paths(source.parent().unwrap());
                // The source is trusted. `trust` fails, or works, so the protected files refuse the clone later.
                let script = format!(
                    "for at; do :; done; case \"$*\" in *--show*) echo \"$at: trusted\";; \
                     *--untrust*) [ {during} = untrust ] && {{ {replace}; }};; \
                     *) [ {during} = trust ] && {{ {replace}; exit 1; }};; esac; exit 0"
                );
                let mise = Mise {
                    program: "/bin/sh".into(),
                    args: vec!["-c".into(), script, "mise".into()],
                    env: [("PATH".to_string(), std::env::var("PATH").unwrap())].into(),
                };
                push_upstream(&source, ".pi/settings.json");
                let one = request(&source, "one", ProtectedFilesAnswer::Ask);
                create_with_host(&one, Some(&mise), &p).unwrap_err();
                let theirs = source.parent().unwrap().join("repo.workers/one/theirs");
                assert!(theirs.exists(), "{during}: {replace}");
            }
        }
    }

    /// An upstream commit to the source's origin, made from a clone of it.
    fn push_upstream(source: &Path, file: &str) -> update::Sha {
        let root = source.parent().unwrap();
        let upstream = root.join("upstream");
        if !upstream.exists() {
            git(
                root,
                &["clone", "-q", root.join("origin.git").to_str().unwrap(), "upstream"],
            );
            git(&upstream, &["config", "user.email", "t@t"]);
            git(&upstream, &["config", "user.name", "t"]);
        }
        git(&upstream, &["pull", "-q", "origin", "main"]);
        let path = upstream.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Valid in any of the files tests change (`config.toml`, `settings.json`).
        std::fs::write(&path, "").unwrap();
        std::fs::write(upstream.join("CHANGES"), file).unwrap();
        git(&upstream, &["add", "."]);
        git(&upstream, &["commit", "-q", "-m", file]);
        git(&upstream, &["push", "-q", "origin", "HEAD:main"]);
        update::Sha::try_from(git_ok(&upstream, &["rev-parse", "HEAD"]).unwrap()).unwrap()
    }

    fn request(source: &Path, name: &str, update: ProtectedFilesAnswer) -> CreateRequest {
        CreateRequest {
            source: source.to_path_buf(),
            name: name.into(),
            label: None,
            item_id: None,
            update,
        }
    }

    fn head_of(dir: &Path) -> String {
        git_ok(dir, &["rev-parse", "HEAD"]).unwrap()
    }

    /// A worker for an umbrella Epic's Task starts from the umbrella branch the relations name, says so, and keeps no
    /// item or base in its Git config (they're in the state database); read with its row, it has them, and without one it's
    /// unrecorded. Deleting the worker brings its base, not the checked-out branch, up to the remote in the source.
    #[test]
    fn a_worker_follows_its_works_base_branch() {
        let (_dir, source) = fixture();
        let p = paths(source.parent().unwrap());
        let root = source.parent().unwrap();
        let upstream = root.join("upstream");
        git(
            root,
            &["clone", "-q", root.join("origin.git").to_str().unwrap(), "upstream"],
        );
        git(&upstream, &["config", "user.email", "t@t"]);
        git(&upstream, &["config", "user.name", "t"]);
        git(&upstream, &["checkout", "-q", "-b", "10-rollout"]);
        std::fs::write(upstream.join("umbrella.txt"), "1").unwrap();
        git(&upstream, &["add", "."]);
        git(&upstream, &["commit", "-q", "-m", "umbrella"]);
        git(&upstream, &["push", "-q", "origin", "HEAD:10-rollout"]);
        let umbrella = head_of(&upstream);
        let planned = |branch: &str| {
            Some(WorkBase::PlannedTask {
                branch: branch.to_string(),
            })
        };

        let mut task = request(&source, "task", ProtectedFilesAnswer::Ask);
        task.item_id = Some("github:acme/app#11".into());
        let worker = create_found(&task, planned("10-rollout"), None, &p).unwrap();
        assert_eq!(
            worker.base,
            Base::Work {
                branch: "10-rollout".into(),
                from: BaseRecord::PlannedTask
            }
        );
        assert_eq!(head_of(&worker.path), umbrella);
        assert!(git_ok(&worker.path, &["config", "--local", "agent.base"]).is_err());
        assert!(git_ok(&worker.path, &["config", "--local", "agent.itemId"]).is_err());
        let recorded = [row(&worker)];
        let rows = |_: &Path| recorded.to_vec();
        let read = info(&worker.path, &rows).unwrap();
        assert_eq!(
            (read.base, read.item_id.as_deref()),
            (
                Base::Recorded {
                    branch: "10-rollout".into()
                },
                Some("github:acme/app#11")
            )
        );
        assert_eq!(
            list(&source, &rows).unwrap()[0].item_id.as_deref(),
            Some("github:acme/app#11")
        );
        assert_eq!(
            items(&recorded),
            [WorkerItem {
                item_id: "github:acme/app#11".into(),
                worker: worker.path.clone()
            }]
        );
        // A worker the relations never saw (made before they kept workers, not migrated): no item, the default branch.
        let unrecorded = info(&worker.path, &none).unwrap();
        assert_eq!(
            (unrecorded.base, unrecorded.item_id),
            (
                Base::Default {
                    branch: "main".into(),
                    why: NoRecord::Unrecorded
                },
                None
            )
        );

        // An item the workflow doesn't know gets the default branch, and says why.
        let mut unknown = request(&source, "other", ProtectedFilesAnswer::Ask);
        unknown.item_id = Some("github:acme/app#99".into());
        let other = create_with_host(&unknown, None, &p).unwrap();
        assert_eq!(
            other.base,
            Base::Default {
                branch: "main".into(),
                why: NoRecord::Unknown
            }
        );
        remove_now(&other, false, None).unwrap();

        // A base the remote doesn't have refuses, naming it, and leaves no clone behind.
        let mut missing = request(&source, "missing", ProtectedFilesAnswer::Ask);
        missing.item_id = Some("github:acme/app#11".into());
        match create_found(&missing, planned("missing"), None, &p) {
            Err(WorkerRefusal::Fetch { message, .. }) => assert!(message.contains("missing"), "{message}"),
            other => panic!("expected a fetch refusal, got {other:?}"),
        }
        assert!(!source.parent().unwrap().join("repo.workers/missing").exists());

        // The work shipped into the umbrella branch; the source doesn't have it yet, and deletion leaves it so.
        std::fs::write(upstream.join("umbrella.txt"), "2").unwrap();
        git(&upstream, &["commit", "-q", "-am", "shipped"]);
        git(&upstream, &["push", "-q", "origin", "HEAD:10-rollout"]);
        let main = head_of(&source);
        let info = info(&worker.path, &rows).unwrap();
        remove_now(&info, false, None).unwrap();
        assert!(git_ok(&source, &["rev-parse", "--verify", "refs/heads/10-rollout"]).is_err());
        assert_eq!(head_of(&source), main);
    }

    /// A new worker gets the remote's default branch, through the sandboxed runner, and the source stays behind. When
    /// the worker's protected files would differ from the source's, creation asks first and leaves nothing behind;
    /// with the approval of that commit, the daemon writes them.
    #[test]
    fn a_new_worker_gets_the_remote_and_asks_about_its_protected_files() {
        let (_dir, source) = fixture();
        let p = paths(source.parent().unwrap());
        let before = head_of(&source);
        let ordinary = push_upstream(&source, "src/lib.rs");
        let git = Recorder::default();
        let one = create(
            &request(&source, "one", ProtectedFilesAnswer::Ask),
            None,
            None,
            &p,
            &crate::config::GrantFilter::All.into(),
            &git,
        )
        .unwrap();
        assert_eq!(head_of(&one.path), ordinary.as_str());
        assert_eq!(head_of(&source), before, "the source stays where it was");
        assert_eq!((git.ran("fetch"), git.ran("checkout"), git.ran("merge")), (1, 1, 0));

        let target = push_upstream(&source, ".pi/settings.json");
        let git = Recorder::default();
        let blocked = match create(
            &request(&source, "two", ProtectedFilesAnswer::Ask),
            None,
            None,
            &p,
            &crate::config::GrantFilter::All.into(),
            &git,
        ) {
            Err(WorkerRefusal::ProtectedFilesUpdate(blocked)) => blocked,
            other => panic!("expected ProtectedFilesUpdate, got {other:?}"),
        };
        assert_eq!(blocked.files, [".pi/settings.json"]);
        assert_eq!(blocked.target, target);
        let worker = source.parent().unwrap().join("repo.workers/two");
        assert!(
            matches!(&blocked.into, UpdateTarget::NewWorker { worker: w, source: s } if *w == worker && *s == source)
        );
        assert!(!worker.exists(), "the refused clone is removed");
        assert_eq!(git.ran("checkout"), 0);

        // Typed for clients: the refusal's fields at the top level.
        let json = serde_json::to_value(WorkerRefusal::ProtectedFilesUpdate(blocked)).unwrap();
        assert_eq!(json["kind"], "protected_files_update");
        assert_eq!(json["files"][0], ".pi/settings.json");
        assert_eq!(json["target"], target.as_str());
        assert_eq!(json["into"]["kind"], "new_worker");

        let approved = ProtectedFilesAnswer::Approve { target: target.clone() };
        let two = create(
            &request(&source, "two", approved),
            None,
            None,
            &p,
            &crate::config::GrantFilter::All.into(),
            &git,
        )
        .unwrap();
        assert_eq!(head_of(&two.path), target.as_str());
        assert!(two.path.join(".pi/settings.json").is_file());
        assert!(git_ok(&two.path, &["status", "--porcelain"]).unwrap().is_empty());
        assert_eq!(head_of(&source), before, "the source stays where it was");
    }

    /// `[workers.permissions] update_protected_files` in the source's configuration answers the question before anyone
    /// is asked: `allow` applies the protected files; `deny` refuses creation and leaves the source as it is on deletion;
    /// `ask` asks.
    #[test]
    fn the_update_protected_files_setting_decides_first() {
        let (_dir, source) = fixture();
        let p = paths(source.parent().unwrap());
        // As a project's setup keeps it: local configuration outside Git.
        std::fs::write(source.join(".git/info/exclude"), "/.piton/*.local.*\n").unwrap();
        let rule = |mode: &str| {
            let text = format!("[workers.permissions]\nupdate_protected_files = \"{mode}\"\n");
            std::fs::write(source.join(".piton/config.local.toml"), text).unwrap();
        };

        rule("deny");
        let before = head_of(&source);
        push_upstream(&source, ".pi/settings.json");
        match create(
            &request(&source, "two", ProtectedFilesAnswer::Ask),
            None,
            None,
            &p,
            &crate::config::GrantFilter::All.into(),
            &Recorder::default(),
        ) {
            Err(WorkerRefusal::UpdateDenied {
                files,
                into: UpdateTarget::NewWorker { .. },
            }) => assert_eq!(files, [".pi/settings.json"]),
            other => panic!("expected UpdateDenied, got {other:?}"),
        }
        let json = serde_json::to_value(WorkerRefusal::UpdateDenied {
            into: UpdateTarget::Source {
                checkout: source.clone(),
            },
            files: vec!["x".into()],
        })
        .unwrap();
        assert_eq!(json["kind"], "update_denied");
        assert_eq!(json["into"]["kind"], "source");

        rule("allow");
        let three = create(
            &request(&source, "three", ProtectedFilesAnswer::Ask),
            None,
            None,
            &p,
            &crate::config::GrantFilter::All.into(),
            &Recorder::default(),
        )
        .unwrap();
        assert!(three.path.join(".pi/settings.json").is_file(), "applied without asking");
        assert_eq!(head_of(&source), before);

        rule("ask");
        push_upstream(&source, ".pi/extensions/x.ts");
        assert!(matches!(
            create(
                &request(&source, "four", ProtectedFilesAnswer::Ask),
                None,
                None,
                &p,
                &crate::config::GrantFilter::All.into(),
                &Recorder::default()
            ),
            Err(WorkerRefusal::ProtectedFilesUpdate(_))
        ));
    }

    /// A repository's committed `"allow"` counts only when trust keeps it; its `"deny"` always does.
    #[test]
    fn a_committed_allow_needs_trust() {
        use crate::config::{GrantFilter, PermissionMode};
        let (_dir, source) = fixture();
        let p = paths(source.parent().unwrap());
        std::fs::write(
            source.join(".piton/config.toml"),
            "[workers.permissions]\nupdate_protected_files = \"allow\"\n",
        )
        .unwrap();
        let mode = |filter| permissions(&source, &p, &filter).unwrap().update_protected_files();
        assert_eq!(mode(GrantFilter::All.into()), PermissionMode::Allow);
        assert_eq!(mode(GrantFilter::None.into()), PermissionMode::Ask);
        std::fs::write(
            source.join(".piton/config.toml"),
            "[workers.permissions]\nupdate_protected_files = \"deny\"\n",
        )
        .unwrap();
        assert_eq!(mode(GrantFilter::None.into()), PermissionMode::Deny);
    }

    /// Deletion never touches the network or the source: an unreachable remote that has commits the source lacks.
    #[test]
    fn deletion_leaves_the_source_and_its_remote_alone() {
        let (_dir, source) = fixture();
        let p = paths(source.parent().unwrap());
        let one = create_with_host(&request(&source, "one", ProtectedFilesAnswer::Ask), None, &p).unwrap();
        push_upstream(&source, ".piton/config.toml");
        git(&source, &["remote", "set-url", "origin", "/nonexistent/origin.git"]);
        let refs = || git_ok(&source, &["for-each-ref"]).unwrap();
        let before = (head_of(&source), refs());
        remove_now(&one, false, None).unwrap();
        assert!(!one.path.exists());
        assert_eq!((head_of(&source), refs()), before);
    }

    /// A source with uncommitted work on another branch, mid-rebase, still gives a clean worker on the default branch,
    /// with only that branch, no rebase, and ignored files kept; the source keeps everything.
    #[test]
    fn a_busy_source_gives_a_clean_worker() {
        let (_dir, source) = fixture();
        let p = paths(source.parent().unwrap());
        git(&source, &["checkout", "-q", "-b", "feature"]);
        std::fs::write(source.join("README"), "feature").unwrap();
        git(&source, &["commit", "-q", "-am", "feature"]);
        git(&source, &["checkout", "-q", "main"]);
        std::fs::write(source.join("README"), "main").unwrap();
        git(&source, &["commit", "-q", "-am", "main"]);
        git(&source, &["checkout", "-q", "feature"]);
        // Stops on the conflict, leaving `.git/rebase-merge`.
        let rebase = Command::new("git")
            .arg("-C")
            .arg(&source)
            .args(["rebase", "main"])
            .output()
            .unwrap();
        assert!(!rebase.status.success());
        assert!(source.join(".git/rebase-merge").exists());
        std::fs::write(source.join("untracked"), "u").unwrap();
        let status = git_ok(&source, &["status", "--porcelain"]).unwrap();

        let worker = create_with_host(&request(&source, "busy", ProtectedFilesAnswer::Ask), None, &p).unwrap();
        let origin = git_ok(&source, &["rev-parse", "origin/main"]).unwrap();
        assert_eq!(head_of(&worker.path), origin);
        assert_eq!(git_ok(&worker.path, &["branch", "--show-current"]).unwrap(), "main");
        assert_eq!(
            git_ok(&worker.path, &["branch", "--format=%(refname:short)"]).unwrap(),
            "main"
        );
        assert!(git_ok(&worker.path, &["status", "--porcelain"]).unwrap().is_empty());
        assert!(!worker.path.join(".git/rebase-merge").exists());
        assert!(
            worker.path.join("apps/.build/xcode/keep").is_file(),
            "ignored files stay"
        );
        assert!(
            worker
                .path
                .join(SHARED_PATH)
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(leftovers(&worker.path).is_empty(), "a fresh worker has nothing to lose");

        assert!(source.join(".git/rebase-merge").exists(), "the source keeps its rebase");
        assert_eq!(git_ok(&source, &["status", "--porcelain"]).unwrap(), status);
    }

    /// A source with no known default branch refuses before anything is made.
    #[test]
    fn an_unknown_default_branch_refuses() {
        let (_dir, source) = fixture();
        let p = paths(source.parent().unwrap());
        git(&source, &["remote", "set-head", "origin", "--delete"]);
        assert!(matches!(
            create_with_host(&request(&source, "x", ProtectedFilesAnswer::Ask), None, &p),
            Err(WorkerRefusal::UnknownDefault { .. })
        ));
        assert!(!source.parent().unwrap().join("repo.workers").exists());
    }

    /// mise with its own trust store, so the test never touches the user's.
    fn isolated_mise(state: &Path) -> Mise {
        let mut env: Env = std::env::vars().filter(|(k, _)| !k.starts_with("MISE_")).collect();
        env.insert("MISE_STATE_DIR".into(), state.to_string_lossy().into_owned());
        Mise {
            program: crate::launch::resolve_program("mise", &env),
            args: Vec::new(),
            env,
        }
    }

    #[test]
    fn a_worker_of_a_trusted_source_is_trusted_until_deleted() {
        let (dir, source) = fixture();
        std::fs::write(source.join("mise.toml"), "[env]\nPITON_TEST = \"1\"\n").unwrap();
        git(&source, &["add", "mise.toml"]);
        git(&source, &["commit", "-q", "-m", "mise"]);
        git(&source, &["push", "-q"]);
        let mise = isolated_mise(&dir.path().join("mise-state"));
        let request = |name: &str| CreateRequest {
            source: source.clone(),
            name: name.into(),
            label: None,
            item_id: None,
            update: ProtectedFilesAnswer::Ask,
        };

        // Untrusted source: the worker isn't trusted either.
        let p = paths(source.parent().unwrap());
        let untrusted = create_with_host(&request("one"), Some(&mise), &p).unwrap();
        assert!(!mise.trusts(&untrusted.path).unwrap());

        mise.trust(&source).unwrap();
        let trusted = create_with_host(&request("two"), Some(&mise), &p).unwrap();
        assert!(mise.trusts(&trusted.path).unwrap());
        assert!(!mise.trusts(&untrusted.path).unwrap(), "only new workers are trusted");

        // A deletion that can't move the worker gives its trust back.
        let blocked = trusted.path.parent().unwrap().join(".deleted");
        std::fs::write(&blocked, "not a folder").unwrap();
        let aside = crate::project::deletion::aside_of(&trusted.path, 1).unwrap();
        let clone = crate::project::deletion::FolderOnDisk::of(&trusted.path).unwrap();
        assert!(crate::project::deletion::move_aside(&trusted.path, clone, &aside, Some(&mise), || Ok(())).is_err());
        assert!(trusted.path.is_dir() && mise.trusts(&trusted.path).unwrap());
        std::fs::remove_file(&blocked).unwrap();

        // Deleting drops the trust: a later folder at the same path starts untrusted.
        remove_now(&trusted, true, Some(&mise)).unwrap();
        std::fs::create_dir_all(&trusted.path).unwrap();
        std::fs::write(trusted.path.join("mise.toml"), "[env]\nX = \"1\"\n").unwrap();
        assert!(!mise.trusts(&trusted.path).unwrap());
        assert!(mise.trusts(&source).unwrap(), "the source keeps its trust");

        // A creation refused after the clone was trusted (its protected files wait for the user) drops that trust.
        push_upstream(&source, ".pi/settings.json");
        let refused = path(&source, &crate::project::name::slug("three").unwrap());
        assert!(matches!(
            create_with_host(&request("three"), Some(&mise), &p),
            Err(WorkerRefusal::ProtectedFilesUpdate(_))
        ));
        assert!(!refused.exists());
        std::fs::create_dir_all(&refused).unwrap();
        std::fs::write(refused.join("mise.toml"), "[env]\nX = \"1\"\n").unwrap();
        assert!(!mise.trusts(&refused).unwrap(), "no trust left on the refused path");
    }

    #[test]
    fn a_worker_claim_needs_the_layout() {
        let (_dir, source) = fixture();
        let parent = source.parent().unwrap();
        // Next to the source the old way, in another repository's container, or nested deeper: all refused.
        for claimant in ["other", "repo--fix", "else.workers/fix", "repo.workers/fix/deeper"] {
            let elsewhere = parent.join(claimant);
            std::fs::create_dir_all(&elsewhere).unwrap();
            git(&elsewhere, &["init", "-q"]);
            git(
                &elsewhere,
                &["config", "--local", "agent.source", source.to_str().unwrap()],
            );
            assert!(
                matches!(project::resolve(&elsewhere), Err(ProjectError::BadWorker { .. })),
                "{claimant}"
            );
        }
    }

    /// `containing` answers for the worker and every folder in it, and refuses a source or a folder in none.
    #[test]
    fn the_worker_containing_a_path() {
        let (_dir, source) = fixture();
        let p = paths(source.parent().unwrap());
        let worker = create_with_host(&request(&source, "fix", ProtectedFilesAnswer::Ask), None, &p).unwrap();
        assert_eq!(containing(&worker.path, &none).unwrap().path, worker.path);
        let inner = containing(&worker.path.join("apps/.build/xcode"), &none).unwrap();
        assert_eq!((inner.path, inner.source), (worker.path.clone(), source.clone()));
        assert!(matches!(
            containing(&source, &none),
            Err(WorkerRefusal::NotAWorker { .. })
        ));
        assert!(matches!(
            containing(&source.parent().unwrap().join("repo.workers"), &none),
            Err(WorkerRefusal::NotAWorker { .. })
        ));
        assert!(matches!(
            containing(&source.join("missing"), &none),
            Err(WorkerRefusal::NotAWorker { .. })
        ));
        // A claim without the layout is no worker to an editor either, not a failure.
        let stray = source.parent().unwrap().join("stray");
        std::fs::create_dir_all(&stray).unwrap();
        git(&stray, &["init", "-q"]);
        git(&stray, &["config", "--local", "agent.source", source.to_str().unwrap()]);
        assert!(matches!(
            containing(&stray, &none),
            Err(WorkerRefusal::NotAWorker { .. })
        ));
    }

    /// A folder inside a worker is part of it: its sandbox settings come from the source, never from the folder, and
    /// it can't be deleted as if it were the worker.
    #[test]
    fn folders_inside_a_worker_belong_to_it() {
        let (_dir, source) = fixture();
        let worker = create_with_host(
            &CreateRequest {
                source: source.clone(),
                name: "sub".into(),
                label: None,
                item_id: None,
                update: ProtectedFilesAnswer::Ask,
            },
            None,
            &paths(source.parent().unwrap()),
        )
        .unwrap();
        let inner = worker.path.join("apps/.build/xcode");
        let ws = project::resolve(&inner).unwrap();
        assert_eq!(ws.checkout, worker.path);
        assert_eq!(ws.source(), source);
        assert!(matches!(ws.relation, Relation::Worker { .. }));
        // A repository nested in the worker (a submodule, a vendored checkout) is still the worker's.
        git(&inner, &["init", "-q"]);
        assert_eq!(project::resolve(&inner).unwrap().source(), source);
        assert!(matches!(info(&inner, &none), Err(WorkerRefusal::NotAWorker { .. })));
        assert_eq!(info(&worker.path, &none).unwrap().path, worker.path);
    }

    fn git_out(dir: &Path, args: &[&str]) -> String {
        git_ok(dir, args).unwrap()
    }

    /// The review state the pi package's `/pr` tools leave a worker in: HEAD at the merge base, the PR in the index,
    /// and a held configuration file at its base version on disk. Its record adds to what's
    /// listed, and takes nothing off.
    #[test]
    fn a_pr_reviews_record_only_adds_to_the_leftovers() {
        let (_dir, source) = fixture();
        let info = create_with_host(
            &CreateRequest {
                source: source.clone(),
                name: "pr-12".into(),
                label: None,
                item_id: None,
                update: ProtectedFilesAnswer::Ask,
            },
            None,
            &paths(source.parent().unwrap()),
        )
        .unwrap();
        let w = &info.path;
        let library = source.parent().unwrap().join("library");
        git(source.parent().unwrap(), &["init", "-q", library.to_str().unwrap()]);
        let identity = ["-c", "user.name=t", "-c", "user.email=t@t"];
        git(
            &library,
            &[&identity[..], &["commit", "-q", "--allow-empty", "-m", "one"]].concat(),
        );
        let add = ["-c", "protocol.file.allow=always", "submodule", "--quiet", "add"];
        git(w, &[&add[..], &[library.to_str().unwrap(), "library"]].concat());
        std::fs::write(w.join("mise.toml"), "base\n").unwrap();
        git(w, &["add", "mise.toml"]);
        git(w, &["commit", "-q", "-m", "base"]);
        let base = git_out(w, &["rev-parse", "HEAD"]);
        std::fs::write(w.join("README"), "pr").unwrap();
        std::fs::write(w.join("mise.toml"), "pr\n").unwrap();
        git(w, &["commit", "-q", "-am", "pr"]);
        let pr = git_out(w, &["rev-parse", "HEAD"]);
        let pr_tree = git_out(w, &["rev-parse", &format!("{pr}^{{tree}}")]);
        // Files on disk: the PR with mise.toml held at base.
        git(w, &["checkout", "-q", &base, "--", "mise.toml"]);
        let disk_tree = git_out(w, &["write-tree"]);
        let disk = git_out(w, &["commit-tree", &disk_tree, "-m", "disk"]);
        // Review state: HEAD at base, detached; index = PR; disk = PR with held base mise.toml.
        git(w, &["read-tree", &pr]);
        git(w, &["update-ref", "--no-deref", "HEAD", &base]);
        let record = |phase: &str, root: &Path| {
            serde_json::json!({
                "phase": phase,
                "location": { "root": root },
                "workspace": { "headSha": base, "indexTree": pr_tree, "diskCommit": disk },
            })
        };
        let file = source.join(SHARED_PATH).join("pull-requests/12/checkout.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let uncommitted = |lines: &[String]| lines.iter().any(|l| l == "Uncommitted changes:");
        assert!(
            uncommitted(&leftovers(w)),
            "no record: the review state is uncommitted work"
        );

        let unpublished = |lines: &[String]| lines.iter().any(|l| l.starts_with("Incoming PR #12: unpublished"));
        let without = leftovers(w);
        for phase in ["prepared", "contributorReview", "fixes", "restored"] {
            std::fs::write(&file, record(phase, w).to_string()).unwrap();
            assert_eq!(leftovers(w), without, "{phase} changes nothing");
        }
        // A record for another checkout doesn't apply, and something else in its place is never waited for.
        std::fs::write(&file, record("rebasing", &source).to_string()).unwrap();
        assert_eq!(leftovers(w), without);
        std::fs::remove_file(&file).unwrap();
        nix::unistd::mkfifo(&file, nix::sys::stat::Mode::S_IRWXU).unwrap();
        assert_eq!(leftovers(w), without);
        std::fs::remove_file(&file).unwrap();

        // Unpublished commits or rebase progress sit on no branch: they're leftovers even with a clean status.
        git(w, &["reset", "-q", "--hard", &pr]);
        git(w, &["checkout", "-q", "--detach", &pr]);
        assert!(git_out(w, &["status", "--porcelain"]).is_empty());
        for phase in ["rebasing", "rebased", "committingFixes", "committedFixes"] {
            std::fs::write(&file, record(phase, w).to_string()).unwrap();
            assert!(unpublished(&leftovers(w)), "{phase} must be a leftover");
        }
    }

    /// An integration a worker needs that isn't installed: clients get the daemon's message, which names the setting.
    #[test]
    fn an_unavailable_integration_carries_its_message() {
        let refusal = WorkerRefusal::integration_unavailable(crate::integrations::Unavailable {
            integration: crate::integrations::Integration::Mise,
            program: "mise".into(),
        });
        let json = serde_json::to_value(&refusal).unwrap();
        assert_eq!(json["kind"], "integration_unavailable");
        assert_eq!(json["integration"], "mise");
        assert_eq!(json["program"], "mise");
        let message = json["message"].as_str().unwrap();
        assert!(message.contains("[integrations.mise] enabled = true"), "{message}");
        assert_eq!(refusal.to_string(), message);
    }
}
