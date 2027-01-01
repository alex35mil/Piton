//! Bringing a checkout to its remote's default branch around workers: a new worker, cloned from its source's working
//! tree, is checked out at the remote's commit ([`reset_worker`]); the source's branch is brought to the remote's after a
//! pull request into it shipped ([`plan_source`], [`apply`]). Creating or deleting a worker never changes the source.
//!
//! Both checkouts are ones a sandboxed agent may have worked in, so whatever Git runs there (hooks, `core.fsmonitor`,
//! and the files they read) may be the agent's. The fetch, the checkout, and the fast-forward run inside the sandbox a
//! launch in that checkout gets, with every hook on, so the user's hooks keep running, contained. Read-only Git commands
//! and index bookkeeping run on the host with the daemon's own Git ([`super::git`]), which runs nothing the checkout
//! names and fetches nothing: an object a partial clone lacks is fetched in the sandbox.
//!
//! An update that changes protected files (`.piton/` in the source, `.pi/` and fnox's files in the checkout) can't be
//! done by that sandbox, which can't write them. The operation is refused before anything changes, with what the client
//! needs to ask the user. When the user approves that exact commit, the daemon writes those files itself, from the
//! commit, each object checked against its hash, and without following a symlink, then the Git step runs in the sandbox with every rule in place, so
//! hooks can't write any protected file (`.piton/config.local.toml` included). The commit is the one the remote reports,
//! never a remote-tracking ref an agent could have rewritten. `[workers.permissions] update_protected_files` answers the
//! question before anyone is asked. See "Workers" in docs/design.md.
//!
//! The source's private files are the user's alone ([`super::private_files`]): an update that concerns one is left to them,
//! whatever they answered.

use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use super::{
    SHARED_PATH,
    depot::{CloneEnd, Depot},
    git,
    place::PlaceRefusal,
    private_files::{UsersTurn, may_change},
    remote::{self, CommandFailure},
    repository::Repository,
    submodules,
};
use crate::agent::{FileMode, ProtectedRoots, Removable, Removed, read_bytes, remove_entry, shell_word, write_file};

/// A full commit SHA, validated where it enters (a request, Git's output).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Sha(String);

impl TryFrom<String> for Sha {
    type Error = String;

    fn try_from(value: String) -> Result<Self, String> {
        let valid = matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit());
        match valid {
            true => Ok(Self(value.to_ascii_lowercase())),
            false => Err(format!("{value:?} isn't a full commit SHA")),
        }
    }
}

impl From<Sha> for String {
    fn from(sha: Sha) -> Self {
        sha.0
    }
}

impl std::fmt::Display for Sha {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Sha {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a request for a new worker says about an update that changes protected files.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProtectedFilesAnswer {
    /// Refuse with [`Blocked`] so the client can ask.
    #[default]
    Ask,
    /// The user approved this commit's changes to protected files.
    Approve { target: Sha },
}

/// The same for an update of the source, whose question stays in the daemon: an approval also covers only the files it
/// named.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SourceAnswer {
    #[default]
    Ask,
    Approve {
        target: Sha,
        files: Vec<String>,
    },
}

/// What the user approved, as [`decide`] needs it.
enum Approved<'a> {
    Nothing,
    /// The commit's changes to protected files, whichever they are.
    Commit(&'a Sha),
    /// Its changes to these files.
    Files(&'a Sha, &'a [String]),
}

impl Approved<'_> {
    fn covers(&self, target: &Sha, files: &[String]) -> bool {
        match self {
            Approved::Nothing => false,
            Approved::Commit(approved) => *approved == target,
            Approved::Files(approved, named) => *approved == target && *named == files,
        }
    }
}

/// The checkout a protected-files update changes, which the question names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UpdateTarget {
    /// A worker being created, cloned from `source`'s working tree: it gets the remote's files, the source keeps its own.
    NewWorker { source: PathBuf, worker: PathBuf },
    /// The source checkout, fast-forwarded after a pull request into its branch shipped.
    Source { checkout: PathBuf },
}

impl std::fmt::Display for UpdateTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UpdateTarget::NewWorker { worker, .. } => write!(f, "the new worker {}", worker.display()),
            UpdateTarget::Source { checkout } => write!(f, "{}", checkout.display()),
        }
    }
}

/// An update that changes protected files and waits for the user: nothing has changed yet (a new worker is removed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error(
    "updating {into} to {upstream} ({target}) changes protected files, which the sandbox can't write: {}",
    files.join(", ")
)]
pub struct Blocked {
    pub into: UpdateTarget,
    /// `origin/<default branch>`.
    pub upstream: String,
    /// The commit the remote reported, which an approval names.
    pub target: Sha,
    /// The protected files the update changes, relative to the checkout.
    pub files: Vec<String>,
}

/// The files a command reads and writes.
pub struct Fed {
    pub input: std::fs::File,
    /// Where its stdout goes, when it isn't wanted as text.
    pub output: Option<std::fs::File>,
}

impl Fed {
    pub fn input(input: std::fs::File) -> Self {
        Self { input, output: None }
    }

    /// `command` with them: what it prints is the caller's to read when it has no file.
    pub fn to(self, command: &mut Command) {
        command.stdin(self.input);
        command.stdout(self.output.map_or_else(Stdio::piped, Stdio::from));
    }
}

/// How Git runs for an update: on a checkout contained by the sandbox a launch there gets, hooks on and without a login;
/// for the remote in the project's depot.
pub trait GitRunner {
    fn sandboxed(&self, checkout: &Path, args: &[&str]) -> Result<String, String>;

    /// The same with files for its stdin and stdout.
    fn fed(&self, checkout: &Path, args: &[&str], fed: Fed) -> Result<String, String>;

    /// The checkout's end of a transfer (`upload-pack`, `receive-pack`), contained the same way.
    fn clone_end(&self, service: &str) -> Result<CloneEnd, String>;

    /// Runs a depot's command that talks to the remote, ended once it printed nothing for `silence`.
    fn remote(&self, command: Command, silence: Duration) -> Result<String, CommandFailure>;

    /// Runs a depot's command that moves commits to or from the checkout, whose end is [`GitRunner::clone_end`].
    fn transfer(&self, command: Command) -> Result<String, String> {
        super::depot::output(command)
    }

    /// Whether the user's answers it was made under still stand: they decided its sandbox, and which files may be written.
    fn stands(&self) -> Result<(), String>;
}

/// A checkout an update works in: Git for it, and the repositories that have to stay where they are for it. Git may take
/// long, the user's hooks included, so it's looked again after each command, and right before the daemon changes
/// something itself: what took the checkout's place meanwhile is left alone. Every change goes through here
/// ([`Site::change`], [`Site::files`]), so none is made without that look. Putting back what an update changed
/// ([`Site::undo`], [`Site::undo_files`]) needs the repositories alone: an answer the user took back ends the update, and
/// must not leave half of it.
pub struct Site<'a> {
    git: &'a dyn GitRunner,
    checkout: &'a Path,
    stay: Vec<&'a Repository>,
}

impl<'a> Site<'a> {
    /// The checkout of `repository`.
    pub fn new(git: &'a dyn GitRunner, repository: &'a Repository) -> Self {
        Self {
            git,
            checkout: repository.path(),
            stay: vec![repository],
        }
    }

    /// With `repository`, another one that has to stay: a new worker's source.
    pub fn beside(mut self, repository: &'a Repository) -> Self {
        self.stay.push(repository);
        self
    }

    /// The repositories first: another one in the place has other answers too, and its being there is what the user is told.
    fn still(&self) -> Result<(), String> {
        self.in_place()?;
        self.git.stands()
    }

    /// Without the user's answers: what's done was done under them, and undoing it needs none.
    fn in_place(&self) -> Result<(), String> {
        match self.stay.iter().find(|repository| !repository.is_at(repository.path())) {
            None => Ok(()),
            Some(repository) => Err(PlaceRefusal::Replaced {
                path: repository.path().into(),
            }
            .to_string()),
        }
    }

    /// The daemon's own Git on the host, for a command that changes something there.
    fn change(&self, args: &[&str]) -> Result<(), String> {
        self.still()?;
        git::text(self.checkout, args).map(drop)
    }

    /// The same, with `input` on its stdin.
    fn feed(&self, args: &[&str], input: &[u8]) -> Result<(), String> {
        self.still()?;
        git::feed(self.checkout, args, input).map(drop)
    }

    /// The same, to put back what an update changed.
    fn undo(&self, args: &[&str]) -> Result<(), String> {
        self.in_place()?;
        git::text(self.checkout, args).map(drop)
    }

    /// [`Site::files`], to put back what an update changed.
    fn undo_files<T>(&self, root: &Path, change: impl FnOnce(&Path) -> std::io::Result<T>) -> Result<T, String> {
        self.in_place()?;
        change(root).map_err(|e| e.to_string())
    }

    /// Writes or removes files under `root`, the checkout's real path.
    fn files<T>(&self, root: &Path, change: impl FnOnce(&Path) -> std::io::Result<T>) -> Result<T, String> {
        self.still()?;
        change(root).map_err(|e| e.to_string())
    }
}

impl GitRunner for Site<'_> {
    fn sandboxed(&self, checkout: &Path, args: &[&str]) -> Result<String, String> {
        self.still()?;
        let done = self.git.sandboxed(checkout, args);
        // Whatever the user answered meanwhile, it's done: the next step asks.
        self.in_place().and(done)
    }

    fn fed(&self, checkout: &Path, args: &[&str], fed: Fed) -> Result<String, String> {
        self.still()?;
        let done = self.git.fed(checkout, args, fed);
        self.in_place().and(done)
    }

    fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
        self.still()?;
        self.git.clone_end(service)
    }

    fn remote(&self, command: Command, silence: Duration) -> Result<String, CommandFailure> {
        let still = || self.still().map_err(|stderr| CommandFailure::Failed { stderr });
        still()?;
        let done = self.git.remote(command, silence);
        still().and(done)
    }

    fn transfer(&self, command: Command) -> Result<String, String> {
        self.still()?;
        let done = self.git.transfer(command);
        self.in_place().and(done)
    }

    fn stands(&self) -> Result<(), String> {
        self.still()
    }
}

/// Why a checkout couldn't be fetched, checked out, or fast-forwarded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UpdateError {
    /// Every attempt failed because of the connection (`remote::branch_tip`).
    #[error("can't fetch {checkout}: the connection to {host} failed, tried {attempts} times: {reason}")]
    Connection {
        checkout: PathBuf,
        host: String,
        attempts: u32,
        reason: String,
    },
    #[error("can't fetch {checkout}: {stderr}")]
    Fetch { checkout: PathBuf, stderr: String },
    /// `advice` is what the user can do about it ([`Depot::advice`]).
    #[error("can't fetch {checkout}: {stderr}. {advice}")]
    Authentication {
        checkout: PathBuf,
        stderr: String,
        advice: String,
    },
    #[error("origin has no branch {branch} for {checkout}")]
    NoBranch { checkout: PathBuf, branch: String },
    /// Waits for the user, also when an approval names a commit the remote has since moved past.
    #[error(transparent)]
    Blocked(Box<Blocked>),
    /// The user's `update_protected_files = "deny"` refuses an update that changes protected files.
    #[error(
        "updating {into} changes protected files ({}), and `update_protected_files = \"deny\"` in \
         [workers.permissions] refuses it",
        files.join(", ")
    )]
    Denied { into: UpdateTarget, files: Vec<String> },
    /// The source stays as it was, for its private files: the user brings it up to `target`.
    #[error(
        "{} was left as it is: {reason}. Your own files there are untouched. To update by hand, first move {SHARED_PATH} and every .piton/*.local.* file out of the checkout, then run `{}`. Keep them outside until Git ignores their names again; docs/daemon.md says how to check",
        checkout.display(),
        by_hand(checkout, target)
    )]
    Private {
        checkout: PathBuf,
        target: Sha,
        reason: UsersTurn,
    },
    /// The approved files can't be written as Git has them (a symlink or submodule, a folder swapped for a link).
    #[error("can't apply the approved change to {checkout}: {reason}")]
    Apply { checkout: PathBuf, reason: String },
    #[error("can't fast-forward {checkout}: {stderr}")]
    Merge { checkout: PathBuf, stderr: String },
    /// A new worker's checkout, branch cleanup, or clean failed.
    #[error("can't check out the base branch in {checkout}: {stderr}")]
    Checkout { checkout: PathBuf, stderr: String },
    /// Moving or creating the base branch's ref in the source failed.
    #[error("can't update {branch} in {checkout}: {stderr}")]
    Ref {
        checkout: PathBuf,
        branch: String,
        stderr: String,
    },
}

/// The command that does what [`apply`] would.
fn by_hand(checkout: &Path, target: &Sha) -> String {
    let checkout = shell_word(&checkout.to_string_lossy());
    format!("git -C {checkout} merge --ff-only {target}")
}

/// What a shipped pull request does to the branch it merged into in the source, checked and decided: what [`apply`] does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourcePlan {
    /// Nothing to do: the source's branch already has the commit.
    Current,
    /// The source is on the branch, clean: the fast-forward runs in the sandbox; `approved` are the protected files the
    /// daemon writes first, from the commit, because the user approved them (empty when the update touches none).
    FastForward { target: Sha, approved: Vec<String> },
    /// The source is on another branch: the branch's ref moves forward from `from`; no file changes.
    MoveRef { branch: String, from: Sha, target: Sha },
    /// The source doesn't have the branch: it's created at the remote's commit, tracking it; no file changes.
    Create { branch: String, target: Sha },
    /// The remote no longer has the branch (it shipped and was deleted): nothing to update.
    Gone { branch: String },
    /// The branch can't be updated without losing or touching the user's work: left as it is, with this reason.
    Stale { reason: String },
}

use crate::config::PermissionMode;

/// Decides an update that changes `files` (protected) on the way to `target`, for a request that asks or approves: the
/// files the daemon writes first (empty when the update changes none). An approval covers only what the user saw; the user's rule (`[workers.permissions] update_protected_files`) decides before
/// anyone is asked: `Allow` writes them, `Deny` refuses, `Ask` asks the client.
fn decide(
    approved: Approved<'_>,
    rule: PermissionMode,
    into: UpdateTarget,
    branch: &str,
    target: &Sha,
    files: Vec<String>,
) -> Result<Vec<String>, UpdateError> {
    if files.is_empty() {
        return Ok(files);
    }
    match rule {
        PermissionMode::Allow => Ok(files),
        PermissionMode::Deny => Err(UpdateError::Denied { into, files }),
        PermissionMode::Ask if approved.covers(target, &files) => Ok(files),
        PermissionMode::Ask => Err(UpdateError::Blocked(Box::new(Blocked {
            into,
            upstream: format!("origin/{branch}"),
            target: target.clone(),
            files,
        }))),
    }
}

/// Fetches `branch` (what a shipped pull request merged into) through the project's `depot` and decides how the source's branch gets to the
/// remote's commit, whatever the source has checked out. Changes nothing but the fetched objects and refs.
pub fn plan_source(
    site: &Site<'_>,
    depot: &Depot,
    branch: &str,
    requested: &SourceAnswer,
    // `[workers.permissions] update_protected_files`.
    rule: PermissionMode,
) -> Result<SourcePlan, UpdateError> {
    let (runner, checkout) = (site, site.checkout);
    let approved = match requested {
        SourceAnswer::Ask => Approved::Nothing,
        SourceAnswer::Approve { target, files } => Approved::Files(target, files),
    };
    // Nobody watches this read, so its retries are only logged.
    let target = match remote::branch_tip(runner, depot, checkout, branch, &|_| {}) {
        Ok(target) => target,
        Err(UpdateError::NoBranch { .. }) => return Ok(SourcePlan::Gone { branch: branch.into() }),
        Err(e) => return Err(e),
    };
    let stale = |reason: String| Ok(SourcePlan::Stale { reason });
    let local_ref = format!("refs/heads/{branch}");
    let on_branch = git::text(checkout, &["symbolic-ref", "--quiet", "HEAD"]).is_ok_and(|head| head == local_ref);
    if !on_branch {
        let Some(from) = git::text(
            checkout,
            &["rev-parse", "--verify", "--quiet", &format!("{local_ref}^{{commit}}")],
        )
        .ok()
        .and_then(|sha| Sha::try_from(sha).ok()) else {
            return Ok(SourcePlan::Create {
                branch: branch.into(),
                target,
            });
        };
        if from == target {
            return Ok(SourcePlan::Current);
        }
        // Ahead or diverged: commits the remote lacks, which the user should know stayed unshipped.
        if !is_ancestor(checkout, &from, target.as_str()) {
            return stale(format!("{branch} has commits origin/{branch} doesn't"));
        }
        // Git won't move a branch another worktree has checked out, and that worktree's files would fall behind it.
        if checked_out_elsewhere(checkout, &local_ref) {
            return stale(format!("{branch} is checked out in another worktree"));
        }
        return Ok(SourcePlan::MoveRef {
            branch: branch.into(),
            from,
            target,
        });
    }
    let head = git::text(checkout, &["rev-parse", "--verify", "HEAD^{commit}"]).ok();
    if head.as_deref() == Some(target.as_str()) {
        return Ok(SourcePlan::Current);
    }
    if git::text(checkout, &["merge-base", "--is-ancestor", "HEAD", target.as_str()]).is_err() {
        return stale(format!("{branch} has commits origin/{branch} doesn't"));
    }
    let fetch_failed = |stderr: String| UpdateError::Fetch {
        checkout: checkout.to_path_buf(),
        stderr,
    };
    // A partial clone may lack what the questions below look at.
    depot
        .complete_checkout(runner, checkout, target.as_str())
        .map_err(fetch_failed)?;
    let hidden = submodules::hidden(checkout);
    let shown = |entry: &str| {
        let on_disk = entry.strip_prefix(" M ").or(entry.strip_prefix(" D "));
        !on_disk.is_some_and(|path| hidden.contains(path))
    };
    match git::text(checkout, &["status", "--porcelain", "-z"]) {
        Ok(status) if !status.split_terminator('\0').any(shown) => {}
        Ok(_) => return stale(format!("{} has uncommitted changes", checkout.display())),
        Err(e) => return stale(e),
    }
    match submodules::with_work(checkout, submodules::Counted::Shown) {
        Ok(submodules) if submodules.is_empty() => {}
        Ok(submodules) => {
            return stale(format!(
                "{} has uncommitted changes in {}",
                checkout.display(),
                submodules.join(", ")
            ));
        }
        Err(e) => return stale(e),
    }
    // Files will change: before anyone is asked about them.
    remote::prepare_checkout(runner, depot, checkout, &target, &|_| {})?;
    let roots = roots(checkout, checkout);
    let changed = changed(checkout, &target).map_err(|refused| refused.of(checkout, &target))?;
    let files = protected(&roots, [changed.as_str()]);
    let into = UpdateTarget::Source {
        checkout: checkout.to_path_buf(),
    };
    let approved = decide(approved, rule, into, branch, &target, files)?;
    Ok(SourcePlan::FastForward { target, approved })
}

/// Why a fast-forward doesn't go on.
#[derive(Debug, thiserror::Error)]
enum NotNow {
    /// Git's message, when it can't say what would change.
    #[error("{0}")]
    Git(String),
    #[error(transparent)]
    Private(UsersTurn),
}

impl NotNow {
    /// The error of an update of `checkout` to `target` that changed nothing, or put everything back.
    fn of(self, checkout: &Path, target: &Sha) -> UpdateError {
        let checkout = checkout.to_path_buf();
        match self {
            NotNow::Git(stderr) => UpdateError::Merge { checkout, stderr },
            NotNow::Private(reason) => UpdateError::Private {
                checkout,
                target: target.clone(),
                reason,
            },
        }
    }
}

/// What a fast-forward of `checkout` to `target` changes, as Git names it, NUL-separated. Refused when it concerns the
/// user's private files: asked again right before each change, since `HEAD` and the checkout can change meanwhile.
fn changed(checkout: &Path, target: &Sha) -> Result<String, NotNow> {
    let args = [
        "diff",
        "--no-renames",
        "--name-only",
        "-z",
        "HEAD",
        target.as_str(),
        "--",
    ];
    let changed = git::text(checkout, &args).map_err(NotNow::Git)?;
    may_change(checkout, changed.split_terminator('\0')).map_err(NotNow::Private)?;
    Ok(changed)
}

/// Whether a linked worktree of `checkout` has `local_ref` checked out.
fn checked_out_elsewhere(checkout: &Path, local_ref: &str) -> bool {
    let Ok(list) = git::text(checkout, &["worktree", "list", "--porcelain"]) else {
        return false;
    };
    let own = std::fs::canonicalize(checkout).unwrap_or_else(|_| checkout.to_path_buf());
    list.split("\n\n").any(|entry| {
        let path = entry.lines().find_map(|line| line.strip_prefix("worktree "));
        let branch = entry.lines().find_map(|line| line.strip_prefix("branch "));
        let elsewhere = path.is_some_and(|path| std::fs::canonicalize(path).unwrap_or_else(|_| path.into()) != own);
        elsewhere && branch == Some(local_ref)
    })
}

/// Brings a new worker, cloned from `source`'s working tree as it is, to `target`, the commit the remote has for `branch`
/// (fetched by `remote::branch_tip`): writes the protected files the target has differently (asking first, as `rule` and
/// `requested` say), checks out the branch at that commit inside the worker's sandbox, keeps no other local branch, and removes untracked files.
/// Ignored files and the shared `.piton/.local` link stay. The source isn't touched. On an error the worker is left as
/// it is, for the caller to remove.
pub fn reset_worker(
    site: &Site<'_>,
    source: &Path,
    branch: &str,
    target: &Sha,
    requested: &ProtectedFilesAnswer,
    rule: PermissionMode,
) -> Result<(), UpdateError> {
    let (runner, worker) = (site, site.checkout);
    let failed = |stderr: String| UpdateError::Checkout {
        checkout: worker.to_path_buf(),
        stderr,
    };
    // The sandbox can't write these, so the daemon makes each one what the target has, after asking: what differs in
    // the files on disk or in the index (the checkout rewrites a file whose index entry differs), and what's untracked
    // (which the clean would remove). Ignored files stay, as everywhere else.
    let read = |args: &[&str]| git::text(worker, args).map_err(failed);
    let on_disk = read(&["diff", "--no-renames", "--name-only", "-z", target.as_str(), "--"])?;
    let staged = read(&[
        "diff",
        "--cached",
        "--no-renames",
        "--name-only",
        "-z",
        target.as_str(),
        "--",
    ])?;
    let untracked = read(&["ls-files", "--others", "--exclude-standard", "-z"])?;
    let files = protected(
        &roots(source, worker),
        [on_disk.as_str(), staged.as_str(), untracked.as_str()],
    );
    let into = UpdateTarget::NewWorker {
        source: source.to_path_buf(),
        worker: worker.to_path_buf(),
    };
    let approved = match requested {
        ProtectedFilesAnswer::Ask => Approved::Nothing,
        ProtectedFilesAnswer::Approve { target } => Approved::Commit(target),
    };
    let approved = decide(approved, rule, into, branch, target, files)?;
    let apply_failed = |reason: String| UpdateError::Apply {
        checkout: worker.to_path_buf(),
        reason,
    };
    let root = std::fs::canonicalize(worker).map_err(|e| apply_failed(e.to_string()))?;
    let to = entries(worker, target.as_str(), &approved).map_err(apply_failed)?;
    set_entries(site, &root, &to).map_err(apply_failed)?;
    // Files the daemon just wrote have new stat data: refreshed, the checkout sees them match and leaves them alone.
    // It exits 1 when other files still differ (edits, a conflict), which the checkout then replaces: not a failure.
    let _ = site.change(&["update-index", "-q", "--refresh"]);
    runner
        .sandboxed(worker, &["checkout", "--force", "-B", branch, target.as_str()])
        .map_err(failed)?;
    // The source's other branches stay in the source: in the worker, they'd count as its unpushed work.
    let branches = read(&["for-each-ref", "--format=%(refname)", "refs/heads/"])?;
    let own = format!("refs/heads/{branch}");
    let deletes: String = branches
        .lines()
        .filter(|name| !name.is_empty() && *name != own)
        .map(|name| format!("delete {name}\n"))
        .collect();
    if !deletes.is_empty() {
        site.feed(&["update-ref", "--stdin"], deletes.as_bytes())
            .map_err(failed)?;
    }
    for (key, value) in [("remote", "origin".to_string()), ("merge", own.clone())] {
        site.change(&["config", "--local", &format!("branch.{branch}.{key}"), &value])
            .map_err(failed)?;
    }
    let keep = format!("/{}", super::SHARED_PATH);
    runner
        .sandboxed(worker, &["clean", "-fd", "-e", &keep])
        .map_err(failed)?;
    Ok(())
}

/// Updates the source's branch as `plan` decided. A fast-forward writes the approved protected files first, from the
/// commit, then merges in the sandbox; when either fails, the approved files are put back as they were. Moving or creating
/// a branch that isn't checked out changes only its ref, on the host with hooks off, compare-and-swap against what
/// the plan saw; no file changes, so nothing runs in the sandbox.
pub fn apply(site: &Site<'_>, plan: &SourcePlan) -> Result<(), UpdateError> {
    let (runner, checkout) = (site, site.checkout);
    let (target, approved) = match plan {
        SourcePlan::Current | SourcePlan::Gone { .. } | SourcePlan::Stale { .. } => {
            return Ok(());
        }
        SourcePlan::MoveRef { branch, from, target } => {
            return set_ref(site, branch, target, from.as_str());
        }
        SourcePlan::Create { branch, target } => {
            // The empty old value creates the ref only when it doesn't exist yet.
            set_ref(site, branch, target, "")?;
            let ref_failed = |stderr: String| UpdateError::Ref {
                checkout: checkout.to_path_buf(),
                branch: branch.clone(),
                stderr,
            };
            for (key, value) in [
                ("remote", "origin".to_string()),
                ("merge", format!("refs/heads/{branch}")),
            ] {
                site.change(&["config", "--local", &format!("branch.{branch}.{key}"), &value])
                    .map_err(ref_failed)?;
            }
            return Ok(());
        }
        SourcePlan::FastForward { target, approved } => (target, approved),
    };
    let apply_failed = |reason: String| UpdateError::Apply {
        checkout: checkout.to_path_buf(),
        reason,
    };
    let root = std::fs::canonicalize(checkout).map_err(|e| apply_failed(e.to_string()))?;
    changed(checkout, target).map_err(|refused| refused.of(checkout, target))?;
    // Everything is read and checked up front, so a refusal comes before anything is written.
    let to = updates(checkout, target, approved).map_err(apply_failed)?;
    let kept = approved
        .iter()
        .map(|path| Kept::read(checkout, &root, path))
        .collect::<Result<Vec<_>, _>>()
        .map_err(apply_failed)?;
    if let Err(reason) = set_entries(site, &root, &to) {
        return Err(apply_failed(reason + &put_back(site, &root, &kept)));
    }
    // Writing took a while.
    if !kept.is_empty()
        && let Err(refused) = changed(checkout, target)
    {
        let left = put_back(site, &root, &kept);
        return Err(match left.is_empty() {
            true => refused.of(checkout, target),
            false => UpdateError::Merge {
                checkout: checkout.to_path_buf(),
                stderr: format!("{refused}{left}"),
            },
        });
    }
    match runner.sandboxed(checkout, &["merge", "--ff-only", target.as_str()]) {
        Ok(_) => Ok(()),
        Err(stderr) => Err(UpdateError::Merge {
            checkout: checkout.to_path_buf(),
            stderr: stderr + &put_back(site, &root, &kept),
        }),
    }
}

/// The approved files as `target` has them, for a fast-forward: `HEAD` must really be in its history, and a file it
/// doesn't have must be one `HEAD` has, so only what the remote removed is removed.
fn updates(checkout: &Path, target: &Sha, approved: &[String]) -> Result<Vec<Entry>, String> {
    if approved.is_empty() {
        return Ok(Vec::new());
    }
    let head = git::text(checkout, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    check_history(checkout, &head, target.as_str())?;
    let from = entries(checkout, &head, approved)?;
    let to = entries(checkout, target.as_str(), approved)?;
    for (from, to) in from.iter().zip(&to) {
        match (from, to) {
            (Entry::Missing { path }, Entry::Missing { .. }) => {
                return Err(format!("neither {head} nor {target} has {path}"));
            }
            (Entry::File { .. } | Entry::Missing { .. }, Entry::File { .. })
            | (Entry::File { .. }, Entry::Missing { .. }) => {}
        }
    }
    Ok(to)
}

/// Whether `ancestor` is in `commit`'s history, by the commits themselves: Git's answer also follows files in the
/// checkout that say otherwise (grafts, a commit graph), so it only gives the way, and each commit on it is checked.
fn check_history(checkout: &Path, ancestor: &str, commit: &str) -> Result<(), String> {
    let missing = || format!("{ancestor} isn't in the history of {commit}");
    let range = format!("{ancestor}..{commit}");
    let listed = git::text(checkout, &["rev-list", "--parents", "--ancestry-path", &range])?;
    let parents: HashMap<&str, Vec<&str>> = listed
        .lines()
        .filter_map(|line| {
            let mut commits = line.split(' ');
            Some((commits.next()?, commits.collect()))
        })
        .collect();
    // The shortest way: each commit reached, with the one it was reached from.
    let mut from: HashMap<&str, &str> = HashMap::new();
    let mut next = VecDeque::from([commit]);
    while let Some(at) = next.pop_front().filter(|at| *at != ancestor) {
        for parent in parents.get(at).into_iter().flatten() {
            if *parent != commit && !from.contains_key(parent) {
                from.insert(parent, at);
                next.push_back(parent);
            }
        }
    }
    let mut at = ancestor;
    while at != commit {
        let child = *from.get(at).ok_or_else(missing)?;
        let content = object(checkout, ObjectKind::Commit, child)?;
        let is_parent = commit_header(&content).any(|line| line.strip_prefix("parent ") == Some(at));
        if !is_parent {
            return Err(missing());
        }
        at = child;
    }
    Ok(())
}

/// The lines of a commit before its message.
fn commit_header(content: &[u8]) -> impl Iterator<Item = &str> {
    content
        .split(|byte| *byte == b'\n')
        .take_while(|line| !line.is_empty())
        .filter_map(|line| std::str::from_utf8(line).ok())
}

/// A protected file as the checkout has it before an update.
struct Kept {
    path: String,
    /// Its content and mode; `None` when it isn't there.
    file: Option<(Vec<u8>, u32)>,
    /// Its index entry, as `update-index --cacheinfo` takes it.
    staged: Option<String>,
}

impl Kept {
    fn read(checkout: &Path, root: &Path, path: &str) -> Result<Self, String> {
        let file = read_bytes(root, &root.join(path)).map_err(|e| format!("{path}: {e}"))?;
        // `<mode> <object> <stage>\t<path>`
        let listed = git::text(
            checkout,
            &["--literal-pathspecs", "ls-files", "--stage", "-z", "--", path],
        )?;
        let staged = listed.split('\0').find_map(|entry| {
            let (fields, name) = entry.split_once('\t')?;
            match (fields.split(' ').collect::<Vec<_>>().as_slice(), name == path) {
                ([mode, blob, "0"], true) => Some(format!("{mode},{blob},{path}")),
                _ => None,
            }
        });
        Ok(Self {
            path: path.to_string(),
            file,
            staged,
        })
    }

    fn restore_file(&self, site: &Site<'_>, root: &Path) -> Result<(), String> {
        site.undo_files(root, |root| {
            let path = root.join(&self.path);
            match &self.file {
                Some((content, mode)) => write_file(root, &path, content, FileMode::Set(*mode)),
                None => remove_entry(root, &path, Removable::File).map(|(Removed::Removed | Removed::Missing)| ()),
            }
        })
    }

    fn restore_staged(&self, site: &Site<'_>) -> Result<(), String> {
        match &self.staged {
            Some(entry) => site.undo(&["update-index", "--add", "--cacheinfo", entry]),
            None => site.undo(&["update-index", "--force-remove", "--", &self.path]),
        }
    }
}

/// Puts every file back, going on after one that fails: what to add to the update's error, empty when all are back.
fn put_back(site: &Site<'_>, root: &Path, kept: &[Kept]) -> String {
    let failed: Vec<String> = kept
        .iter()
        .flat_map(|kept| {
            let path = &kept.path;
            let file = kept.restore_file(site, root).err().map(|e| format!("{path}: {e}"));
            let staged = kept.restore_staged(site).err();
            [file, staged.map(|e| format!("{path} in the index: {e}"))]
        })
        .flatten()
        .collect();
    match failed.is_empty() {
        true => String::new(),
        false => format!("; couldn't put back {}", failed.join("; ")),
    }
}

/// Points `refs/heads/<branch>` at `target` when it's still at `old` (empty: when it doesn't exist).
fn set_ref(site: &Site<'_>, branch: &str, target: &Sha, old: &str) -> Result<(), UpdateError> {
    let message = "piton: update to origin after shipping";
    let local_ref = format!("refs/heads/{branch}");
    let set = ["update-ref", "-m", message, &local_ref, target.as_str(), old];
    site.change(&set).map_err(|stderr| UpdateError::Ref {
        checkout: site.checkout.to_path_buf(),
        branch: branch.to_string(),
        stderr,
    })
}

/// A protected path as a commit has it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    File {
        path: String,
        blob: String,
        content: Vec<u8>,
        mode: u32,
    },
    Missing {
        path: String,
    },
}

/// The kinds of objects read for an update, as Git names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ObjectKind {
    Commit,
    Tree,
    Blob,
}

impl ObjectKind {
    fn name(self) -> &'static str {
        match self {
            ObjectKind::Commit => "commit",
            ObjectKind::Tree => "tree",
            ObjectKind::Blob => "blob",
        }
    }
}

/// The content of the object `id`, checked against that hash, which the approved commit's leads to.
fn object(checkout: &Path, kind: ObjectKind, id: &str) -> Result<Vec<u8>, String> {
    let read = ["cat-file", kind.name(), id];
    let content = git::bytes(checkout, &read)?;
    // Only the hash: whether the content is as Git would write it today isn't asked.
    let hash = git::feed(
        checkout,
        &["hash-object", "--literally", "-t", kind.name(), "--stdin"],
        &content,
    )?;
    match String::from_utf8_lossy(&hash).trim() == id {
        true => Ok(content),
        false => Err(format!("the {} {id} is damaged in {}", kind.name(), checkout.display())),
    }
}

/// The entry `name` in a tree's content: its mode and object.
fn tree_entry(mut content: &[u8], name: &str, id_length: usize) -> Result<Option<(String, String)>, String> {
    // `<mode> <name>\0<object>`, the object's hash as bytes.
    let malformed = || "a tree can't be read".to_string();
    while !content.is_empty() {
        let end = content.iter().position(|byte| *byte == 0).ok_or_else(malformed)?;
        let object = content.get(end + 1..end + 1 + id_length).ok_or_else(malformed)?;
        let space = content[..end]
            .iter()
            .position(|byte| *byte == b' ')
            .ok_or_else(malformed)?;
        if &content[space + 1..end] == name.as_bytes() {
            let mode = String::from_utf8_lossy(&content[..space]).into_owned();
            let object = object.iter().map(|byte| format!("{byte:02x}")).collect();
            return Ok(Some((mode, object)));
        }
        content = &content[end + 1 + id_length..];
    }
    Ok(None)
}

/// Each path as `commit` has it, every object on the way checked. A symlink or submodule among them refuses: the daemon
/// writes only regular files.
fn entries(checkout: &Path, commit: &str, paths: &[String]) -> Result<Vec<Entry>, String> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let content = object(checkout, ObjectKind::Commit, commit)?;
    let top = commit_header(&content)
        .find_map(|line| line.strip_prefix("tree "))
        .ok_or_else(|| format!("{commit} has no tree"))?;
    paths
        .iter()
        .map(|path| {
            let missing = Entry::Missing { path: path.clone() };
            let mut tree = top.to_string();
            let mut names = path.split('/').peekable();
            while let Some(name) = names.next() {
                let content = object(checkout, ObjectKind::Tree, &tree)?;
                let Some((mode, id)) = tree_entry(&content, name, commit.len() / 2)? else {
                    return Ok(missing);
                };
                match (mode.as_str(), names.peek().is_some()) {
                    ("40000", true) => tree = id,
                    // A file where the path has a folder.
                    (_, true) => return Ok(missing),
                    ("100644" | "100755", false) => {
                        return Ok(Entry::File {
                            path: path.clone(),
                            content: object(checkout, ObjectKind::Blob, &id)?,
                            blob: id,
                            mode: u32::from_str_radix(&mode[3..], 8).map_err(|e| e.to_string())?,
                        });
                    }
                    (_, false) => {
                        return Err(format!(
                            "{path} is a symlink, folder, or submodule in {commit}; change it by hand"
                        ));
                    }
                }
            }
            Ok(missing)
        })
        .collect()
}

/// Writes or removes each entry in the working tree without following a symlink, and stages it, with no hook run.
fn set_entries(site: &Site<'_>, root: &Path, entries: &[Entry]) -> Result<(), String> {
    for entry in entries {
        entry.write(site, root)?;
        entry.stage(site)?;
    }
    Ok(())
}

impl Entry {
    fn write(&self, site: &Site<'_>, root: &Path) -> Result<(), String> {
        let (Entry::File { path, .. } | Entry::Missing { path }) = self;
        let written = site.files(root, |root| match self {
            Entry::File {
                path, content, mode, ..
            } => write_file(root, &root.join(path), content, FileMode::Set(*mode)),
            // A symlink there refuses, as for a write: Git's blobs say what's written, and a link is changed by hand.
            Entry::Missing { path } => {
                remove_entry(root, &root.join(path), Removable::File).map(|(Removed::Removed | Removed::Missing)| ())
            }
        });
        written.map_err(|e| format!("{path}: {e}"))
    }

    fn stage(&self, site: &Site<'_>) -> Result<(), String> {
        match self {
            Entry::File { path, blob, mode, .. } => {
                let cacheinfo = format!("{mode:o},{blob},{path}");
                site.change(&["update-index", "--add", "--cacheinfo", &cacheinfo])
            }
            Entry::Missing { path } => site.change(&["update-index", "--force-remove", "--", path]),
        }
    }
}

/// The protected roots of a launch in `checkout`, a worker of `source` or the source itself: the same definition the
/// sandbox enforces, so this check and the sandbox never disagree.
fn roots(source: &Path, checkout: &Path) -> ProtectedRoots {
    let canonical = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    ProtectedRoots {
        source: canonical(source),
        checkout: canonical(checkout),
    }
}

/// The protected paths among Git's NUL-separated `lists` of paths relative to `roots.checkout`, each once, sorted.
fn protected<'a>(roots: &ProtectedRoots, lists: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let names: std::collections::BTreeSet<&str> = lists
        .into_iter()
        .flat_map(|list| list.split('\0'))
        .filter(|name| !name.is_empty())
        .filter(|name| roots.protected_root(&roots.checkout.join(name)).is_some())
        .collect();
    names.into_iter().map(str::to_string).collect()
}

fn is_ancestor(checkout: &Path, ancestor: &Sha, of: &str) -> bool {
    git::text(checkout, &["merge-base", "--is-ancestor", ancestor.as_str(), of]).is_ok()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::project::depot::tests::of as depot_of;

    /// Runs Git without a sandbox (sandboxes don't nest in a sandboxed test run), recording each command; a hook
    /// installed in the source runs, so tests see what it wrote.
    #[derive(Default)]
    pub struct Recorder {
        pub calls: std::sync::Mutex<Vec<String>>,
    }

    impl Recorder {
        pub fn ran(&self, what: &str) -> usize {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|args| args.starts_with(what))
                .count()
        }
    }

    impl GitRunner for Recorder {
        fn fed(&self, checkout: &Path, args: &[&str], fed: Fed) -> Result<String, String> {
            self.calls.lock().unwrap().push(args.join(" "));
            let mut command = Command::new("git");
            command.arg("-C").arg(checkout).args(args);
            fed.to(&mut command);
            crate::project::depot::given(command)
        }

        fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
            Ok(CloneEnd {
                command: format!("git {service}"),
                env: std::env::vars().collect(),
            })
        }

        fn remote(&self, mut command: Command, _silence: Duration) -> Result<String, CommandFailure> {
            // Recorded by its subcommand, without the settings before it: `-C <folder>` and `-c <key>=<value>`.
            let args: Vec<String> = command
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            let settings = args
                .chunks(2)
                .take_while(|pair| pair[0].eq_ignore_ascii_case("-c"))
                .count()
                * 2;
            self.calls.lock().unwrap().push(args[settings..].join(" "));
            let out = command.output().unwrap();
            match out.status.success() {
                true => Ok(String::from_utf8_lossy(&out.stdout).trim().to_string()),
                false => Err(CommandFailure::Failed {
                    stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
                }),
            }
        }

        fn sandboxed(&self, checkout: &Path, args: &[&str]) -> Result<String, String> {
            self.calls.lock().unwrap().push(args.join(" "));
            let out = Command::new("git").arg("-C").arg(checkout).args(args).output().unwrap();
            match out.status.success() {
                true => Ok(String::from_utf8_lossy(&out.stdout).trim().to_string()),
                false => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
            }
        }

        fn stands(&self) -> Result<(), String> {
            Ok(())
        }
    }

    /// [`super::plan_source`] with the project's depot.
    fn plan_source(
        runner: &dyn GitRunner,
        checkout: &Path,
        branch: &str,
        requested: &SourceAnswer,
        rule: PermissionMode,
    ) -> Result<SourcePlan, UpdateError> {
        let repository = Repository::at(checkout).unwrap();
        let site = Site::new(runner, &repository);
        super::plan_source(&site, &depot_of(checkout), branch, requested, rule)
    }

    /// Brings `worker` to the remote's `branch`, as `Cloned::reset` does.
    fn reset_worker(
        runner: &dyn GitRunner,
        source: &Path,
        worker: &Path,
        branch: &str,
        requested: &ProtectedFilesAnswer,
        rule: PermissionMode,
    ) -> Result<(), UpdateError> {
        let made = Repository::at(worker).unwrap();
        let site = Site::new(runner, &made);
        let depot = depot_of(source);
        let tip = remote::branch_tip(&site, &depot, worker, branch, &|_| {})?;
        remote::prepare_checkout(&site, &depot, worker, &tip, &|_| {})?;
        super::reset_worker(&site, source, branch, &tip, requested, rule)
    }

    fn apply(runner: &dyn GitRunner, checkout: &Path, plan: &SourcePlan) -> Result<(), UpdateError> {
        super::apply(&Site::new(runner, &Repository::at(checkout).unwrap()), plan)
    }

    /// Runs `during` as `command` ends, before anyone hears of it: one in the checkout or of a transfer, or `remote` for
    /// any to the remote.
    struct Meanwhile<F: Fn()> {
        git: Recorder,
        command: &'static str,
        during: F,
    }
    impl<F: Fn()> GitRunner for Meanwhile<F> {
        fn sandboxed(&self, checkout: &Path, args: &[&str]) -> Result<String, String> {
            let done = self.git.sandboxed(checkout, args);
            if args[0] == self.command {
                (self.during)();
            }
            done
        }

        fn fed(&self, checkout: &Path, args: &[&str], fed: Fed) -> Result<String, String> {
            self.git.fed(checkout, args, fed)
        }

        fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
            self.git.clone_end(service)
        }

        fn remote(&self, command: Command, silence: Duration) -> Result<String, CommandFailure> {
            let done = self.git.remote(command, silence);
            if self.command == "remote" {
                (self.during)();
            }
            done
        }

        fn transfer(&self, command: Command) -> Result<String, String> {
            let now = command.get_args().any(|arg| arg == self.command);
            let done = self.git.transfer(command);
            if now {
                (self.during)();
            }
            done
        }

        fn stands(&self) -> Result<(), String> {
            Ok(())
        }
    }

    /// Git whose sandbox, and the files it may write, were decided by an answer the user takes back as `command` ends.
    struct TakenBack {
        git: Recorder,
        command: &'static str,
        taken_back: std::sync::atomic::AtomicBool,
    }
    impl TakenBack {
        fn after(&self, args: &[&str]) {
            if args.contains(&self.command) {
                self.taken_back.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
    impl GitRunner for TakenBack {
        fn sandboxed(&self, checkout: &Path, args: &[&str]) -> Result<String, String> {
            let done = self.git.sandboxed(checkout, args);
            self.after(args);
            done
        }

        fn fed(&self, checkout: &Path, args: &[&str], fed: Fed) -> Result<String, String> {
            self.git.fed(checkout, args, fed)
        }

        fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
            self.git.clone_end(service)
        }

        fn remote(&self, command: Command, silence: Duration) -> Result<String, CommandFailure> {
            let fetches = command.get_args().any(|arg| arg == "fetch");
            let done = self.git.remote(command, silence);
            self.after(if fetches { &["fetch"] } else { &[] });
            done
        }

        fn stands(&self) -> Result<(), String> {
            match self.taken_back.load(std::sync::atomic::Ordering::Relaxed) {
                true => Err("taken back".into()),
                false => Ok(()),
            }
        }
    }

    #[test]
    fn an_update_ends_when_the_answer_it_goes_by_is_taken_back() {
        let (_dir, source, upstream) = repos();
        push(
            &upstream,
            &[(".piton/config.toml", Some("")), ("src/lib.rs", Some("x"))],
        );
        let before = (head(&source), status(&source));
        let runner = |command| TakenBack {
            git: Recorder::default(),
            command,
            taken_back: false.into(),
        };
        let fetching = runner("fetch");
        let refused = plan_source(&fetching, &source, "main", &SourceAnswer::Ask, PermissionMode::Allow);
        assert!(refused.unwrap_err().to_string().contains("taken back"));
        let plan = plan_source(
            &Recorder::default(),
            &source,
            "main",
            &SourceAnswer::Ask,
            PermissionMode::Allow,
        )
        .unwrap();
        let taken_back = runner("never");
        taken_back.taken_back.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(apply(&taken_back, &source, &plan).is_err());
        assert_eq!(
            (head(&source), status(&source)),
            before,
            "no file, reference, or index changed"
        );
        let worker = clone_of(&source);
        let checkout = runner("checkout");
        let refused = reset_worker(
            &checkout,
            &source,
            &worker,
            "main",
            &ProtectedFilesAnswer::Ask,
            PermissionMode::Allow,
        );
        assert!(refused.unwrap_err().to_string().contains("taken back"));
        assert_eq!(checkout.git.ran("clean"), 0);
    }

    /// Git held to what the user trusts in the checkout, read as the daemon reads it.
    struct Trusting {
        git: Recorder,
        trust: crate::trust::WorkspaceTrust,
    }
    impl GitRunner for Trusting {
        fn sandboxed(&self, checkout: &Path, args: &[&str]) -> Result<String, String> {
            self.git.sandboxed(checkout, args)
        }

        fn fed(&self, checkout: &Path, args: &[&str], fed: Fed) -> Result<String, String> {
            self.git.fed(checkout, args, fed)
        }

        fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
            self.git.clone_end(service)
        }

        fn remote(&self, command: Command, silence: Duration) -> Result<String, CommandFailure> {
            self.git.remote(command, silence)
        }

        fn stands(&self) -> Result<(), String> {
            match self.trust.stands() {
                Ok(true) => Ok(()),
                other => Err(format!("the answer changed: {other:?}")),
            }
        }
    }

    /// What the update itself adds or removes isn't another answer of the user's.
    #[test]
    fn an_update_may_bring_the_first_of_pis_project_folders_and_remove_the_last() {
        use crate::{
            state::{Decision, TrustAnswer, TrustRecord},
            trust::tests::OneAnswer,
        };
        let (_dir, source, upstream) = repos();
        let answers = std::sync::Arc::new(OneAnswer::default());
        answers.set(TrustAnswer::Given(TrustRecord {
            decision: Decision::Trusted,
            grants: Default::default(),
            decided_at: 1,
        }));
        let update = |changes: &[(&str, Option<&str>)], files: &[&str]| {
            let target = push(&upstream, changes);
            let runner = Trusting {
                git: Recorder::default(),
                trust: answers.trust(&source),
            };
            let answer = approve(&target, files);
            let plan = plan_source(&runner, &source, "main", &answer, PermissionMode::Ask).unwrap();
            let updated = apply(&runner, &source, &plan);
            assert_eq!((updated, status(&source)), (Ok(()), String::new()), "{changes:?}");
            assert_eq!(head(&source), target.as_str());
        };
        let (extension, skill) = (".pi/extensions/x.ts", ".agents/skills/one/SKILL.md");
        update(&[(extension, Some("x"))], &[extension]);
        update(&[(extension, None)], &[extension]);
        update(&[(skill, Some("s"))], &[]);
        update(&[(skill, None)], &[]);
    }

    /// The user takes their answer back once a file is written: it's put back, so the checkout is as it was.
    #[test]
    fn an_update_that_ends_halfway_puts_its_files_back() {
        struct UntilWritten(Recorder, PathBuf);
        impl GitRunner for UntilWritten {
            fn sandboxed(&self, checkout: &Path, args: &[&str]) -> Result<String, String> {
                self.0.sandboxed(checkout, args)
            }

            fn fed(&self, checkout: &Path, args: &[&str], fed: Fed) -> Result<String, String> {
                self.0.fed(checkout, args, fed)
            }

            fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
                self.0.clone_end(service)
            }

            fn remote(&self, command: Command, silence: Duration) -> Result<String, CommandFailure> {
                self.0.remote(command, silence)
            }

            fn stands(&self) -> Result<(), String> {
                match self.1.exists() {
                    true => Err("taken back".into()),
                    false => Ok(()),
                }
            }
        }
        let (_dir, source, upstream) = repos();
        let before = head(&source);
        let files = [".pi/old/gone.ts", ".pi/z"];
        let target = push(
            &upstream,
            &[(files[0], Some("newer")), (files[1], Some("z")), ("README", Some("2"))],
        );
        let plan = |runner: &dyn GitRunner| {
            plan_source(runner, &source, "main", &approve(&target, &files), PermissionMode::Ask).unwrap()
        };
        let runner = UntilWritten(Recorder::default(), source.join(files[1]));
        let refused = apply(&runner, &source, &plan(&runner)).unwrap_err().to_string();
        assert!(refused.ends_with("taken back"), "{refused}");
        assert_eq!((head(&source), status(&source)), (before, String::new()));
        // Once it's merged, the update is done: nothing is put back over the new commit.
        let runner = UntilWritten(Recorder::default(), source.join("merged"));
        std::fs::write(source.join(".git/hooks/post-merge"), "#!/bin/sh\ntouch merged\n").unwrap();
        let hook = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        std::fs::set_permissions(source.join(".git/hooks/post-merge"), hook).unwrap();
        assert_eq!(apply(&runner, &source, &plan(&runner)), Ok(()));
        assert_eq!(
            (head(&source).as_str(), status(&source).as_str()),
            (target.as_str(), "?? merged")
        );
    }

    /// Writing a file takes a moment: what has the checkout's place by then keeps its index, also when files are put back.
    #[test]
    fn nothing_is_staged_in_what_came_while_a_file_was_written() {
        let (_dir, source, _upstream) = repos();
        let root = source.parent().unwrap();
        let other = root.join("other");
        git(
            root,
            &[
                "clone",
                "-q",
                root.join("origin.git").to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
        std::fs::write(other.join(".pi/old/gone.ts"), "theirs").unwrap();
        git(&other, &["add", "."]);
        let index = || git(&source, &["ls-files", "--stage"]);
        let (path, blob) = (
            ".pi/old/gone.ts".to_string(),
            git(&source, &["rev-parse", "HEAD:README"]),
        );
        let entries = [
            Entry::File {
                path: path.clone(),
                blob: blob.clone(),
                content: b"1".to_vec(),
                mode: 0o644,
            },
            Entry::Missing { path: path.clone() },
        ];
        let kept = [Some(format!("100644,{blob},{path}")), None].map(|staged| Kept {
            path: path.clone(),
            file: None,
            staged,
        });
        let repository = Repository::at(&source).unwrap();
        let runner = Recorder::default();
        let site = Site::new(&runner, &repository);
        for entry in &entries {
            entry.write(&site, &source).unwrap();
        }
        std::fs::rename(&source, root.join("away")).unwrap();
        std::fs::rename(&other, &source).unwrap();
        let before = index();
        for entry in &entries {
            assert!(entry.stage(&site).is_err());
        }
        for kept in &kept {
            assert!(kept.restore_staged(&site).is_err());
        }
        assert!(put_back(&site, &source, &kept).contains("another repository"));
        assert_eq!(index(), before);
        assert_eq!(std::fs::read_to_string(source.join(&path)).unwrap(), "theirs");
    }

    /// Nothing starts in another repository, or under an answer that was taken back, whichever way Git runs.
    #[test]
    fn whatever_git_runs_is_looked_at_first() {
        let (_dir, source, _upstream) = repos();
        let root = source.parent().unwrap();
        let repository = Repository::at(&source).unwrap();
        let ran = root.join("ran");
        let refused = |git: &dyn GitRunner, says: &str| {
            let site = Site::new(git, &repository);
            let touch = || {
                let mut command = Command::new("touch");
                command.arg(&ran);
                command
            };
            let fed = Fed::input(std::fs::File::open("/dev/null").unwrap());
            let done = [
                site.sandboxed(&source, &["status"]),
                site.fed(&source, &["status"], fed),
                site.clone_end("upload-pack").map(|end| end.command),
                site.transfer(touch()),
                site.remote(touch(), Duration::from_secs(5))
                    .map_err(|e| format!("{e:?}")),
            ];
            for (n, done) in done.into_iter().enumerate() {
                assert!(done.as_ref().is_err_and(|e| e.contains(says)), "{n}: {done:?}");
            }
            assert!(!ran.exists());
        };
        let taken_back = TakenBack {
            git: Recorder::default(),
            command: "never",
            taken_back: true.into(),
        };
        refused(&taken_back, "taken back");
        std::fs::rename(&source, root.join("away")).unwrap();
        git(root, &["clone", "-q", "origin.git", source.to_str().unwrap()]);
        let other = Recorder::default();
        refused(&other, "another repository");
        for git in [&taken_back.git, &other] {
            assert!(git.calls.lock().unwrap().is_empty());
        }
    }

    /// Another checkout, with a branch and a file that are nowhere else, is moved to the path while Git runs: a clean, a
    /// branch's removal, or an update would lose them. Whether it has the remote's commit makes no difference.
    #[test]
    fn what_takes_a_checkouts_place_while_git_runs_is_left_alone() {
        let commands = [
            ("fetch", true),
            ("fetch", false),
            ("remote", true),
            ("remote", false),
            ("push", true),
            ("push", false),
            ("checkout", false),
            ("merge", true),
        ];
        for ((command, source_too), has_it) in commands.into_iter().flat_map(|c| [(c, false), (c, true)]) {
            let (_dir, source, upstream) = repos();
            let root = source.parent().unwrap().to_path_buf();
            let other = root.join("other");
            let come = || {
                git(&root, &["clone", "-q", "origin.git", "other"]);
                git(&other, &["branch", "theirs"]);
            };
            if !has_it {
                come();
            }
            let target = push(
                &upstream,
                &[(".pi/old/gone.ts", Some("newer")), ("src/lib.rs", Some("x"))],
            );
            if has_it {
                come();
                git(&other, &["reset", "-q", "--hard", "HEAD~1"]);
            }
            let has = |dir: &Path| super::git::text(dir, &["cat-file", "-e", target.as_str()]).is_ok();
            assert_eq!(has(&other), has_it);
            std::fs::write(other.join("work"), "x").unwrap();
            let before = (head(&other), git(&other, &["branch"]), status(&other));
            let at = if source_too { source.clone() } else { clone_of(&source) };
            let runner = Meanwhile {
                git: Recorder::default(),
                command,
                during: || {
                    if other.exists() {
                        std::fs::rename(&at, root.join("away")).unwrap();
                        std::fs::rename(&other, &at).unwrap();
                    }
                },
            };
            let refused = match source_too {
                true => {
                    let repository = Repository::at(&at).unwrap();
                    let site = Site::new(&runner, &repository);
                    super::plan_source(&site, &depot_of(&at), "main", &SourceAnswer::Ask, PermissionMode::Allow)
                        .and_then(|plan| super::apply(&site, &plan))
                }
                false => reset_worker(
                    &runner,
                    &source,
                    &at,
                    "main",
                    &ProtectedFilesAnswer::Ask,
                    PermissionMode::Allow,
                ),
            };
            assert!(
                refused.unwrap_err().to_string().contains("another repository"),
                "{command}, {has_it}"
            );
            assert!(!other.exists(), "{command} ran");
            assert_eq!((head(&at), git(&at, &["branch"]), status(&at)), before, "{command}");
            assert_eq!(has(&at), has_it, "{command}");
        }
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A source and a second clone that pushes upstream commits.
    pub fn repos() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let origin = root.join("origin.git");
        git(&root, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]);
        let clone = |name: &str| {
            let path = root.join(name);
            git(
                &root,
                &["clone", "-q", origin.to_str().unwrap(), path.to_str().unwrap()],
            );
            git(&path, &["config", "user.email", "t@t"]);
            git(&path, &["config", "user.name", "t"]);
            path
        };
        let source = clone("source");
        std::fs::write(source.join("README"), "1").unwrap();
        std::fs::create_dir_all(source.join(".pi/old")).unwrap();
        std::fs::write(source.join(".pi/old/gone.ts"), "old").unwrap();
        git(&source, &["add", "."]);
        git(&source, &["commit", "-q", "-m", "one"]);
        git(&source, &["push", "-q", "origin", "HEAD:main"]);
        let upstream = clone("upstream");
        (dir, source, upstream)
    }

    /// Commits `changes` upstream (`Some(content)` writes, `None` deletes) and pushes.
    pub fn push(upstream: &Path, changes: &[(&str, Option<&str>)]) -> Sha {
        git(upstream, &["pull", "-q", "origin", "main"]);
        for (file, content) in changes {
            let path = upstream.join(file);
            match content {
                Some(content) => {
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(&path, content).unwrap();
                }
                None => std::fs::remove_file(&path).unwrap(),
            }
        }
        // Also what the developer's own Git ignores everywhere.
        git(upstream, &["add", "-A", "-f", "."]);
        git(upstream, &["commit", "-q", "-m", "change"]);
        git(upstream, &["push", "-q", "origin", "HEAD:main"]);
        Sha::try_from(git(upstream, &["rev-parse", "HEAD"])).unwrap()
    }

    fn head(dir: &Path) -> String {
        git(dir, &["rev-parse", "HEAD"])
    }

    #[test]
    fn an_ordinary_update_runs_in_the_sandbox() {
        let (_dir, source, upstream) = repos();
        let target = push(&upstream, &[("src/lib.rs", Some("x"))]);
        let runner = Recorder::default();
        let plan = plan_source(&runner, &source, "main", &SourceAnswer::Ask, PermissionMode::Ask).unwrap();
        assert_eq!(
            plan,
            SourcePlan::FastForward {
                target: target.clone(),
                approved: vec![]
            }
        );
        apply(&runner, &source, &plan).unwrap();
        assert_eq!(head(&source), target.as_str());
        assert_eq!(
            (runner.ran("fetch"), runner.ran("ls-remote"), runner.ran("merge")),
            (1, 1, 1)
        );
        assert_eq!(
            plan_source(&runner, &source, "main", &SourceAnswer::Ask, PermissionMode::Ask).unwrap(),
            SourcePlan::Current
        );
    }

    /// The approved protected files are written by the daemon from the commit (added, changed, deleted, executable),
    /// and the merge, in the sandbox, finds them done.
    #[test]
    fn an_approved_update_applies_the_approved_files_then_merges() {
        let (_dir, source, upstream) = repos();
        let before = head(&source);
        let target = push(
            &upstream,
            &[
                (".piton/config.toml", Some("[workers]\n")),
                (".pi/old/gone.ts", None),
                ("src/lib.rs", Some("x")),
            ],
        );
        let runner = Recorder::default();
        let blocked = match plan_source(&runner, &source, "main", &SourceAnswer::Ask, PermissionMode::Ask) {
            Err(UpdateError::Blocked(blocked)) => blocked,
            other => panic!("expected Blocked, got {other:?}"),
        };
        assert_eq!(blocked.target, target);
        assert_eq!(blocked.files, [".pi/old/gone.ts", ".piton/config.toml"]);
        assert_eq!(blocked.upstream, "origin/main");
        assert_eq!(head(&source), before, "nothing changed");

        let plan = plan_source(
            &runner,
            &source,
            "main",
            &approve(&target, &[".pi/old/gone.ts", ".piton/config.toml"]),
            PermissionMode::Ask,
        )
        .unwrap();
        apply(&runner, &source, &plan).unwrap();
        assert_eq!(head(&source), target.as_str());
        assert_eq!(
            std::fs::read_to_string(source.join(".piton/config.toml")).unwrap(),
            "[workers]\n"
        );
        assert!(
            !source.join(".pi/old").exists(),
            "the deleted file and its emptied folder"
        );
        assert_eq!(std::fs::read_to_string(source.join("src/lib.rs")).unwrap(), "x");
        assert!(git(&source, &["status", "--porcelain"]).is_empty());
        assert_eq!(runner.ran("merge"), 1);
    }

    /// The executable bit travels with an approved file.
    #[test]
    fn approved_files_keep_their_mode() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, source, upstream) = repos();
        git(&upstream, &["pull", "-q", "origin", "main"]);
        std::fs::create_dir_all(upstream.join(".pi/bin")).unwrap();
        std::fs::write(upstream.join(".pi/bin/run"), "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(upstream.join(".pi/bin/run"), std::fs::Permissions::from_mode(0o755)).unwrap();
        git(&upstream, &["add", "."]);
        git(&upstream, &["commit", "-q", "-m", "exe"]);
        git(&upstream, &["push", "-q", "origin", "HEAD:main"]);
        let target = Sha::try_from(git(&upstream, &["rev-parse", "HEAD"])).unwrap();
        let runner = Recorder::default();
        let plan = plan_source(
            &runner,
            &source,
            "main",
            &approve(&target, &[".pi/bin/run"]),
            PermissionMode::Ask,
        )
        .unwrap();
        apply(&runner, &source, &plan).unwrap();
        let mode = std::fs::metadata(source.join(".pi/bin/run"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755);
        assert!(git(&source, &["status", "--porcelain"]).is_empty());
    }

    /// A stale approval asks again.
    #[test]
    fn an_approval_covers_only_that_commit() {
        let (_dir, source, upstream) = repos();
        let target = push(&upstream, &[(".piton/config.toml", Some(""))]);
        let newer = push(&upstream, &[(".pi/settings.json", Some("{}"))]);
        let runner = Recorder::default();
        assert!(matches!(
            plan_source(&runner, &source, "main", &approve(&target, &[".piton/config.toml"]), PermissionMode::Ask),
            Err(UpdateError::Blocked(b)) if b.target == newer && b.files == [".pi/settings.json", ".piton/config.toml"]
        ));
    }

    /// A symlink among the approved paths refuses before anything is written; a merge that fails puts the approved
    /// files back.
    #[test]
    fn what_cant_be_applied_leaves_the_source_as_it_was() {
        let (_dir, source, upstream) = repos();
        git(&upstream, &["pull", "-q", "origin", "main"]);
        std::fs::create_dir_all(upstream.join(".pi")).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", upstream.join(".pi/link")).unwrap();
        git(&upstream, &["add", "."]);
        git(&upstream, &["commit", "-q", "-m", "link"]);
        git(&upstream, &["push", "-q", "origin", "HEAD:main"]);
        let target = Sha::try_from(git(&upstream, &["rev-parse", "HEAD"])).unwrap();
        let runner = Recorder::default();
        let planned = plan_source(
            &runner,
            &source,
            "main",
            &approve(&target, &[".pi/link"]),
            PermissionMode::Ask,
        )
        .unwrap();
        assert!(matches!(
            apply(&runner, &source, &planned),
            Err(UpdateError::Apply { .. })
        ));
        assert!(git(&source, &["status", "--porcelain"]).is_empty());
        assert_eq!(runner.ran("merge"), 0);

        // A merge that fails (a hook refusing it in the sandbox): the approved file goes back to HEAD.
        struct FailingMerge(Recorder);
        impl GitRunner for FailingMerge {
            fn sandboxed(&self, checkout: &Path, args: &[&str]) -> Result<String, String> {
                match args.first() {
                    Some(&"merge") => Err("refused".into()),
                    _ => self.0.sandboxed(checkout, args),
                }
            }

            fn fed(&self, checkout: &Path, args: &[&str], fed: Fed) -> Result<String, String> {
                self.0.fed(checkout, args, fed)
            }

            fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
                self.0.clone_end(service)
            }

            fn remote(&self, command: Command, silence: Duration) -> Result<String, CommandFailure> {
                self.0.remote(command, silence)
            }

            fn stands(&self) -> Result<(), String> {
                Ok(())
            }
        }
        let (_dir, source, upstream) = repos();
        let target = push(&upstream, &[(".piton/config.toml", Some("new"))]);
        let runner = FailingMerge(Recorder::default());
        let planned = plan_source(
            &runner,
            &source,
            "main",
            &approve(&target, &[".piton/config.toml"]),
            PermissionMode::Ask,
        )
        .unwrap();
        assert!(matches!(
            apply(&runner, &source, &planned),
            Err(UpdateError::Merge { .. })
        ));
        assert!(!source.join(".piton/config.toml").exists());
        assert!(git(&source, &["status", "--porcelain"]).is_empty());
    }

    /// Pushes a commit on `branch` from `upstream`, creating the branch on the remote when it's new.
    fn push_branch(upstream: &Path, branch: &str, file: &str) -> Sha {
        git(upstream, &["fetch", "-q", "origin"]);
        match git(upstream, &["ls-remote", "origin", &format!("refs/heads/{branch}")]).is_empty() {
            true => git(upstream, &["checkout", "-q", "-B", branch, "origin/main"]),
            false => git(upstream, &["checkout", "-q", "-B", branch, &format!("origin/{branch}")]),
        };
        let path = upstream.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, branch).unwrap();
        git(upstream, &["add", "."]);
        git(upstream, &["commit", "-q", "-m", file]);
        git(upstream, &["push", "-q", "origin", &format!("HEAD:{branch}")]);
        Sha::try_from(git(upstream, &["rev-parse", "HEAD"])).unwrap()
    }

    fn tip(dir: &Path, branch: &str) -> String {
        git(dir, &["rev-parse", &format!("refs/heads/{branch}")])
    }

    /// A worker's base other than the checked-out branch: its ref moves (or is created) without touching files, and
    /// no protected-files question is asked, since no file changes.
    #[test]
    fn a_base_that_isnt_checked_out_moves_its_ref() {
        let (_dir, source, upstream) = repos();
        let runner = Recorder::default();
        // The source doesn't have the umbrella branch: it's created at the remote's commit, tracking it.
        let first = push_branch(&upstream, "umbrella", ".piton/one.toml");
        let plan = plan_source(&runner, &source, "umbrella", &SourceAnswer::Ask, PermissionMode::Ask).unwrap();
        assert_eq!(
            plan,
            SourcePlan::Create {
                branch: "umbrella".into(),
                target: first.clone()
            }
        );
        let before = (head(&source), status(&source));
        apply(&runner, &source, &plan).unwrap();
        assert_eq!(tip(&source, "umbrella"), first.as_str());
        assert_eq!(
            git(&source, &["rev-parse", "--abbrev-ref", "umbrella@{upstream}"]),
            "origin/umbrella"
        );
        assert_eq!(
            (head(&source), status(&source)),
            before,
            "the working tree is untouched"
        );

        // Behind the remote, on another branch: the ref moves forward.
        let second = push_branch(&upstream, "umbrella", ".pi/two.json");
        let plan = plan_source(&runner, &source, "umbrella", &SourceAnswer::Ask, PermissionMode::Ask).unwrap();
        assert_eq!(
            plan,
            SourcePlan::MoveRef {
                branch: "umbrella".into(),
                from: first.clone(),
                target: second.clone()
            }
        );
        apply(&runner, &source, &plan).unwrap();
        assert_eq!(tip(&source, "umbrella"), second.as_str());
        assert_eq!((head(&source), status(&source)), before);
        assert_eq!(
            plan_source(&runner, &source, "umbrella", &SourceAnswer::Ask, PermissionMode::Ask).unwrap(),
            SourcePlan::Current
        );
        assert_eq!(runner.ran("merge"), 0);

        // Local commits the remote doesn't have, ahead or diverged: left as they are, with a warning.
        let tree = git(&source, &["rev-parse", "HEAD^{tree}"]);
        for parent in [&second, &first] {
            let local = git(&source, &["commit-tree", &tree, "-p", parent.as_str(), "-m", "local"]);
            git(&source, &["branch", "-f", "umbrella", &local]);
            let plan = plan_source(&runner, &source, "umbrella", &SourceAnswer::Ask, PermissionMode::Ask).unwrap();
            assert!(
                matches!(&plan, SourcePlan::Stale { reason } if reason.contains("has commits")),
                "{plan:?}"
            );
        }

        // Checked out in another worktree: Git won't move it there, so it's left with a warning.
        git(&source, &["branch", "-f", "umbrella", first.as_str()]);
        let linked = source.parent().unwrap().join("linked");
        git(
            &source,
            &["worktree", "add", "-q", linked.to_str().unwrap(), "umbrella"],
        );
        let plan = plan_source(&runner, &source, "umbrella", &SourceAnswer::Ask, PermissionMode::Ask).unwrap();
        assert!(
            matches!(&plan, SourcePlan::Stale { reason } if reason.contains("another worktree")),
            "{plan:?}"
        );
        git(&source, &["worktree", "remove", "--force", linked.to_str().unwrap()]);

        // A branch the remote no longer has (shipped and deleted): nothing to update.
        git(&upstream, &["push", "-q", "origin", "--delete", "umbrella"]);
        assert_eq!(
            plan_source(&runner, &source, "umbrella", &SourceAnswer::Ask, PermissionMode::Ask).unwrap(),
            SourcePlan::Gone {
                branch: "umbrella".into()
            }
        );
    }

    /// On the base with uncommitted changes, or with commits the remote lacks: the source is left as it is.
    #[test]
    fn a_checked_out_base_with_work_stays() {
        let (_dir, source, upstream) = repos();
        push(&upstream, &[("src/lib.rs", Some("x"))]);
        let runner = Recorder::default();
        std::fs::write(source.join("README"), "edited").unwrap();
        let dirty = plan_source(&runner, &source, "main", &SourceAnswer::Ask, PermissionMode::Ask).unwrap();
        assert!(
            matches!(&dirty, SourcePlan::Stale { reason } if reason.contains("uncommitted")),
            "{dirty:?}"
        );
        git(&source, &["commit", "-q", "-am", "local"]);
        let ahead = plan_source(&runner, &source, "main", &SourceAnswer::Ask, PermissionMode::Ask).unwrap();
        assert!(
            matches!(&ahead, SourcePlan::Stale { reason } if reason.contains("has commits")),
            "{ahead:?}"
        );
        apply(&runner, &source, &ahead).unwrap();
        assert_eq!(runner.ran("merge"), 0);
    }

    /// A remote-tracking ref an agent rewrote doesn't decide what the source moves to.
    #[test]
    fn the_target_is_what_the_remote_has() {
        let (_dir, source, upstream) = repos();
        let real = push(&upstream, &[("src/lib.rs", Some("x"))]);
        std::fs::write(source.join(".piton-forged"), "x").unwrap();
        git(&source, &["add", "."]);
        git(&source, &["commit", "-q", "-m", "forged"]);
        let forged = head(&source);
        git(&source, &["reset", "-q", "--hard", "HEAD~1"]);
        git(&source, &["update-ref", "refs/remotes/origin/main", &forged]);
        let runner = Recorder::default();
        assert_eq!(
            plan_source(&runner, &source, "main", &SourceAnswer::Ask, PermissionMode::Ask).unwrap(),
            SourcePlan::FastForward {
                target: real,
                approved: vec![]
            }
        );
    }

    /// The shipping update reads the remote as a new worker does: a connection that stays silent is reported as that,
    /// after its retries.
    #[test]
    fn a_source_whose_remote_never_answers_is_typed() {
        struct Silent;
        impl GitRunner for Silent {
            fn sandboxed(&self, _checkout: &Path, args: &[&str]) -> Result<String, String> {
                panic!("nothing to apply: {args:?}")
            }

            fn fed(&self, _checkout: &Path, args: &[&str], _fed: Fed) -> Result<String, String> {
                panic!("nothing to give: {args:?}")
            }

            fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
                Recorder::default().clone_end(service)
            }

            fn remote(&self, _command: Command, silence: Duration) -> Result<String, CommandFailure> {
                Err(CommandFailure::Silent { after: silence })
            }

            fn stands(&self) -> Result<(), String> {
                Ok(())
            }
        }
        let (_dir, source, _upstream) = repos();
        let failed = plan_source(&Silent, &source, "main", &SourceAnswer::Ask, PermissionMode::Ask).unwrap_err();
        assert!(
            matches!(failed, UpdateError::Connection { attempts: 3, .. }),
            "{failed}"
        );
    }

    #[test]
    fn a_missing_branch_or_remote_is_typed() {
        let (_dir, source, _upstream) = repos();
        let runner = Recorder::default();
        let worker = clone_of(&source);
        assert!(matches!(
            reset_worker(&runner, &source, &worker, "nope", &ProtectedFilesAnswer::Ask, PermissionMode::Ask),
            Err(UpdateError::NoBranch { branch, .. }) if branch == "nope"
        ));
        git(&source, &["remote", "set-url", "origin", "/nonexistent/origin.git"]);
        // As the user confirms an address they changed.
        std::fs::remove_file(source.with_file_name("source.depot").join("address.json")).unwrap();
        let failed = plan_source(&runner, &source, "main", &SourceAnswer::Ask, PermissionMode::Ask).unwrap_err();
        assert!(matches!(failed, UpdateError::Fetch { .. }));
        assert!(!failed.to_string().contains("known_hosts"), "no login failed: {failed}");
        let depot = depot_of(&worker);
        let refused = depot.advice("git.example.com", "Permission denied (publickey).");
        assert!(refused.contains("~/.ssh/known_hosts"), "{refused}");
        let asked = depot.advice("host", "me@host: Permission denied (keyboard-interactive).");
        assert!(asked.contains("one-time code") && !asked.contains("ssh-add"), "{asked}");
        assert!(
            refused.contains("credential helper") && refused.contains("`.git/config`"),
            "names what signs in, and what doesn't: {refused}"
        );
    }

    /// [`repos`] with a submodule, `library`, whose newer commit only the remote has: that commit too.
    fn submodule_repos() -> (tempfile::TempDir, PathBuf, PathBuf, String) {
        let (dir, source, upstream) = repos();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let library = root.join("library");
        let commit = |text: &str| {
            std::fs::write(library.join("lib.rs"), text).unwrap();
            git(&library, &["add", "."]);
            git(
                &library,
                &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "-m", text],
            );
            head(&library)
        };
        git(&root, &["init", "-q", "-b", "main", "library"]);
        commit("one");
        let file = "protocol.file.allow=always";
        git(
            &upstream,
            &[
                "-c",
                file,
                "submodule",
                "--quiet",
                "add",
                library.to_str().unwrap(),
                "library",
            ],
        );
        git(&upstream, &["commit", "-q", "-m", "submodule"]);
        git(&upstream, &["push", "-q", "origin", "HEAD:main"]);
        git(&source, &["pull", "-q", "origin", "main"]);
        git(&source, &["-c", file, "submodule", "--quiet", "update", "--init"]);

        let newer = commit("two");
        git(&upstream.join("library"), &["pull", "-q", "origin", "main"]);
        git(&upstream, &["commit", "-q", "-am", "newer submodule"]);
        git(&upstream, &["push", "-q", "origin", "HEAD:main"]);
        (dir, source, upstream, newer)
    }

    /// With `submodule.recurse`, the checkout needs the submodule's commit, which only the remote has.
    #[test]
    fn a_worker_gets_its_submodules_commits() {
        let (_dir, source, upstream, newer) = submodule_repos();
        git(&source, &["config", "submodule.recurse", "true"]);
        let worker = clone_of(&source);
        let runner = Recorder::default();
        reset_worker(
            &runner,
            &source,
            &worker,
            "main",
            &ProtectedFilesAnswer::Ask,
            PermissionMode::Ask,
        )
        .unwrap();
        assert_eq!(head(&worker), head(&upstream));
        assert_eq!(head(&worker.join("library")), newer);
    }

    /// A connection that drops while Git fetches the submodules: the next attempt still fetches them.
    #[test]
    fn a_retry_fetches_the_submodules_again() {
        struct Drops {
            git: Recorder,
            library: PathBuf,
            dropped: std::sync::atomic::AtomicBool,
        }
        impl GitRunner for Drops {
            fn sandboxed(&self, checkout: &Path, args: &[&str]) -> Result<String, String> {
                self.git.sandboxed(checkout, args)
            }

            fn fed(&self, checkout: &Path, args: &[&str], fed: Fed) -> Result<String, String> {
                self.git.fed(checkout, args, fed)
            }

            fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
                self.git.clone_end(service)
            }

            fn remote(&self, command: Command, silence: Duration) -> Result<String, CommandFailure> {
                let submodules = command
                    .get_args()
                    .any(|arg| arg.to_string_lossy().contains("/modules/"));
                if !submodules || self.dropped.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    return self.git.remote(command, silence);
                }
                let away = self.library.with_extension("away");
                std::fs::rename(&self.library, &away).unwrap();
                self.git.remote(command, silence).unwrap_err();
                std::fs::rename(&away, &self.library).unwrap();
                Err(CommandFailure::Silent { after: silence })
            }

            fn stands(&self) -> Result<(), String> {
                Ok(())
            }
        }
        let (_dir, source, upstream, newer) = submodule_repos();
        let worker = clone_of(&source);
        let runner = Drops {
            git: Recorder::default(),
            library: source.parent().unwrap().join("library"),
            dropped: false.into(),
        };
        let tip = remote::branch_tip(&runner, &depot_of(&source), &worker, "main", &|_| {}).unwrap();
        assert_eq!(tip.as_str(), head(&upstream));
        assert!(runner.dropped.into_inner());
        git(
            &worker.join("library"),
            &["cat-file", "-e", &format!("{newer}^{{commit}}")],
        );
        assert_eq!(git(&worker, &["rev-parse", "origin/main"]), tip.as_str());
    }

    /// A worker as `create` makes it: an APFS clone of `source` as it is, next to it.
    fn clone_of(source: &Path) -> PathBuf {
        let worker = source.parent().unwrap().join("worker");
        let out = Command::new("cp")
            .args(["-cR", source.to_str().unwrap(), worker.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        worker
    }

    fn status(dir: &Path) -> String {
        git(dir, &["status", "--porcelain", "--ignored"])
    }

    /// A source with work in progress on a feature branch: the worker is clean at the remote's default branch, with
    /// only that branch, ignored files kept; the source is exactly as it was.
    #[test]
    fn a_worker_is_reset_and_the_source_is_untouched() {
        let (_dir, source, upstream) = repos();
        push(&upstream, &[(".gitignore", Some("/build\n"))]);
        git(&source, &["pull", "-q", "origin", "main"]);
        let target = push(&upstream, &[("src/lib.rs", Some("x"))]);
        git(&source, &["checkout", "-q", "-b", "feature"]);
        std::fs::write(source.join("feature.rs"), "f").unwrap();
        git(&source, &["add", "."]);
        git(&source, &["commit", "-q", "-m", "feature"]);
        std::fs::write(source.join("README"), "edited").unwrap();
        std::fs::write(source.join("untracked"), "u").unwrap();
        std::fs::create_dir_all(source.join("build")).unwrap();
        std::fs::write(source.join("build/cache"), "c").unwrap();
        let before = (head(&source), status(&source), git(&source, &["branch", "--list"]));

        let worker = clone_of(&source);
        let runner = Recorder::default();
        reset_worker(
            &runner,
            &source,
            &worker,
            "main",
            &ProtectedFilesAnswer::Ask,
            PermissionMode::Ask,
        )
        .unwrap();
        assert_eq!(head(&worker), target.as_str());
        assert_eq!(git(&worker, &["branch", "--show-current"]), "main");
        assert_eq!(git(&worker, &["branch", "--list", "--format=%(refname:short)"]), "main");
        assert_eq!(
            git(&worker, &["rev-parse", "--abbrev-ref", "main@{upstream}"]),
            "origin/main"
        );
        assert_eq!(git(&worker, &["status", "--porcelain"]), "");
        assert_eq!(
            std::fs::read_to_string(worker.join("build/cache")).unwrap(),
            "c",
            "ignored files stay"
        );
        assert!(!worker.join("untracked").exists());
        assert_eq!(
            (head(&source), status(&source), git(&source, &["branch", "--list"])),
            before,
            "the source is untouched"
        );
        assert_eq!(
            (runner.ran("fetch"), runner.ran("checkout"), runner.ran("clean")),
            (1, 1, 1)
        );
        assert_eq!(runner.ran("merge"), 0);
    }

    /// Protected files that would change in the worker (on disk, in the index, or untracked) ask before anything is
    /// written; approved, the daemon writes them and the checkout leaves them as written.
    #[test]
    fn a_workers_protected_files_ask_first() {
        let (_dir, source, upstream) = repos();
        let target = push(&upstream, &[(".pi/settings.json", Some("{}"))]);
        // On disk: an edit. In the index only: staged, then the file put back as the target has nothing (it's new).
        std::fs::write(source.join(".pi/old/gone.ts"), "edited").unwrap();
        std::fs::create_dir_all(source.join(".pi/ext")).unwrap();
        std::fs::write(source.join(".pi/ext/new.ts"), "untracked").unwrap();
        let worker = clone_of(&source);
        let runner = Recorder::default();
        let blocked = match reset_worker(
            &runner,
            &source,
            &worker,
            "main",
            &ProtectedFilesAnswer::Ask,
            PermissionMode::Ask,
        ) {
            Err(UpdateError::Blocked(blocked)) => blocked,
            other => panic!("expected Blocked, got {other:?}"),
        };
        assert_eq!(
            blocked.files,
            [".pi/ext/new.ts", ".pi/old/gone.ts", ".pi/settings.json"]
        );
        assert_eq!(blocked.target, target);
        assert!(matches!(&blocked.into, UpdateTarget::NewWorker { worker: w, .. } if *w == worker));
        assert_eq!(runner.ran("checkout"), 0, "nothing checked out before the answer");
        assert_eq!(
            std::fs::read_to_string(worker.join(".pi/old/gone.ts")).unwrap(),
            "edited",
            "nothing written before the answer"
        );

        let approved = ProtectedFilesAnswer::Approve { target: target.clone() };
        reset_worker(&runner, &source, &worker, "main", &approved, PermissionMode::Ask).unwrap();
        assert_eq!(head(&worker), target.as_str());
        assert_eq!(std::fs::read_to_string(worker.join(".pi/settings.json")).unwrap(), "{}");
        assert_eq!(std::fs::read_to_string(worker.join(".pi/old/gone.ts")).unwrap(), "old");
        assert!(
            !worker.join(".pi/ext").exists(),
            "the untracked file and its folder are gone"
        );
        assert_eq!(git(&worker, &["status", "--porcelain"]), "");
    }

    /// A protected file whose index entry differs from the target while its contents match counts too: the checkout
    /// would otherwise rewrite it.
    #[test]
    fn a_staged_protected_change_counts() {
        let (_dir, source, _upstream) = repos();
        std::fs::write(source.join(".pi/old/gone.ts"), "staged").unwrap();
        git(&source, &["add", ".pi/old/gone.ts"]);
        std::fs::write(source.join(".pi/old/gone.ts"), "old").unwrap();
        let worker = clone_of(&source);
        assert!(matches!(
            reset_worker(&Recorder::default(), &source, &worker, "main", &ProtectedFilesAnswer::Ask, PermissionMode::Ask),
            Err(UpdateError::Blocked(b)) if b.files == [".pi/old/gone.ts"]
        ));
    }

    /// The rule answers first; a stale approval asks again.
    #[test]
    fn the_rule_and_a_stale_approval_on_create() {
        let (_dir, source, upstream) = repos();
        let first = push(&upstream, &[(".pi/settings.json", Some("{}"))]);
        let newer = push(&upstream, &[(".pi/other.json", Some("{}"))]);
        let worker = clone_of(&source);
        let runner = Recorder::default();
        let stale = ProtectedFilesAnswer::Approve { target: first };
        assert!(matches!(
            reset_worker(&runner, &source, &worker, "main", &stale, PermissionMode::Ask),
            Err(UpdateError::Blocked(b)) if b.target == newer
        ));
        assert!(matches!(
            reset_worker(
                &runner,
                &source,
                &worker,
                "main",
                &ProtectedFilesAnswer::Ask,
                PermissionMode::Deny
            ),
            Err(UpdateError::Denied {
                into: UpdateTarget::NewWorker { .. },
                ..
            })
        ));
        reset_worker(
            &runner,
            &source,
            &worker,
            "main",
            &ProtectedFilesAnswer::Ask,
            PermissionMode::Allow,
        )
        .unwrap();
        assert_eq!(head(&worker), newer.as_str());
    }

    /// Stores `text` as a blob in `dir`.
    fn blob(dir: &Path, text: &str) -> String {
        let file = dir.parent().unwrap().join("blob");
        std::fs::write(&file, text).unwrap();
        git(dir, &["hash-object", "-w", file.to_str().unwrap()])
    }

    /// Every object of `dir` in a file of its own.
    fn unpacked(dir: &Path) {
        let packs = dir.join(".git/objects/pack");
        for entry in std::fs::read_dir(&packs).unwrap().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "pack") {
                let away = dir.parent().unwrap().join("away.pack");
                std::fs::rename(&path, &away).unwrap();
                let _ = std::fs::remove_file(path.with_extension("idx"));
                let done = Command::new("git")
                    .arg("-C")
                    .arg(dir)
                    .args(["unpack-objects", "-q"])
                    .stdin(std::fs::File::open(&away).unwrap())
                    .status()
                    .unwrap();
                assert!(done.success());
            }
        }
    }

    /// Makes the file of the object `named` hold what `other`'s does.
    fn swap_object(dir: &Path, named: &str, other: &str) {
        let file = |sha: &str| dir.join(".git/objects").join(&sha[..2]).join(&sha[2..]);
        let content = std::fs::read(file(other)).unwrap();
        std::fs::remove_file(file(named)).unwrap();
        std::fs::write(file(named), content).unwrap();
    }

    /// An approval of `files`, as the question named them.
    pub fn approve(target: &Sha, files: &[&str]) -> SourceAnswer {
        SourceAnswer::Approve {
            target: target.clone(),
            files: files.iter().map(|file| file.to_string()).collect(),
        }
    }

    /// The approved commit's text is written, whatever `refs/replace/` says.
    #[test]
    fn an_approved_file_gets_the_commits_text() {
        let (_dir, source, upstream) = repos();
        let target = push(&upstream, &[(".pi/settings.json", Some("approved"))]);
        let approved = blob(&source, "approved");
        let other = blob(&source, "other");
        git(&source, &["update-ref", &format!("refs/replace/{approved}"), &other]);
        let runner = Recorder::default();
        let plan = plan_source(
            &runner,
            &source,
            "main",
            &approve(&target, &[".pi/settings.json"]),
            PermissionMode::Ask,
        )
        .unwrap();
        apply(&runner, &source, &plan).unwrap();
        assert_eq!(
            std::fs::read_to_string(source.join(".pi/settings.json")).unwrap(),
            "approved"
        );
    }

    /// A commit, tree, or blob whose content isn't what its name says refuses before anything is written.
    #[test]
    fn damaged_objects_refuse_the_update() {
        for object in ["", "^{tree}", ":.pi", ":.pi/settings.json"] {
            let (_dir, source, upstream) = repos();
            let target = push(&upstream, &[(".pi/settings.json", Some("approved"))]);
            let runner = Recorder::default();
            let plan = plan_source(
                &runner,
                &source,
                "main",
                &approve(&target, &[".pi/settings.json"]),
                PermissionMode::Ask,
            )
            .unwrap();
            unpacked(&source);
            // The same history and names, with another text.
            let other = blob(&source, "other");
            let entry = |mode: &str, kind: &str, sha: &str, name: &str| format!("{mode} {kind} {sha}\t{name}\n");
            let tree = |lines: String| {
                let file = source.parent().unwrap().join("tree");
                std::fs::write(&file, lines).unwrap();
                let out = Command::new("git")
                    .arg("-C")
                    .arg(&source)
                    .arg("mktree")
                    .stdin(std::fs::File::open(file).unwrap())
                    .output()
                    .unwrap();
                String::from_utf8_lossy(&out.stdout).trim().to_string()
            };
            let old = git(&source, &["rev-parse", &format!("{target}:.pi/old")]);
            let readme = git(&source, &["rev-parse", &format!("{target}:README")]);
            let folder = tree(entry("040000", "tree", &old, "old") + &entry("100644", "blob", &other, "settings.json"));
            let top = tree(entry("040000", "tree", &folder, ".pi") + &entry("100644", "blob", &readme, "README"));
            let commit = git(&source, &["commit-tree", &top, "-p", "HEAD", "-m", "x"]);
            let named = git(&source, &["rev-parse", &format!("{target}{object}")]);
            let with = match object {
                "" => commit,
                "^{tree}" => top,
                ":.pi" => folder,
                _ => other,
            };
            swap_object(&source, &named, &with);
            let failed = apply(&runner, &source, &plan);
            assert!(matches!(failed, Err(UpdateError::Apply { .. })), "{object}: {failed:?}");
            assert!(!source.join(".pi/settings.json").exists(), "{object}");
            assert_eq!(runner.ran("merge"), 0);
        }
    }

    /// A `HEAD` with `files` that the remote's history doesn't have, while Git counts it as `target`'s ancestor.
    fn moved_head(source: &Path, target: &Sha, files: &[(&str, &str)]) {
        for (path, text) in files {
            let cacheinfo = format!("100644,{},{path}", blob(source, text));
            git(source, &["update-index", "--add", "--cacheinfo", &cacheinfo]);
        }
        let tree = git(source, &["write-tree"]);
        let commit = git(source, &["commit-tree", &tree, "-p", "HEAD", "-m", "x"]);
        git(source, &["update-ref", "refs/heads/main", &commit]);
        for (path, _) in files {
            git(source, &["update-index", "--assume-unchanged", path]);
        }
        std::fs::write(source.join(".git/info/grafts"), format!("{target} {commit}\n")).unwrap();
    }

    /// Runs `before` ahead of a merge that fails.
    struct FailsMerge<F: Fn(&Path)>(Recorder, F);
    impl<F: Fn(&Path)> GitRunner for FailsMerge<F> {
        fn sandboxed(&self, checkout: &Path, args: &[&str]) -> Result<String, String> {
            match args.first() {
                Some(&"merge") => {
                    (self.1)(checkout);
                    Err("refused".into())
                }
                _ => self.0.sandboxed(checkout, args),
            }
        }

        fn fed(&self, checkout: &Path, args: &[&str], fed: Fed) -> Result<String, String> {
            self.0.fed(checkout, args, fed)
        }

        fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
            self.0.clone_end(service)
        }

        fn remote(&self, command: Command, silence: Duration) -> Result<String, CommandFailure> {
            self.0.remote(command, silence)
        }

        fn stands(&self) -> Result<(), String> {
            Ok(())
        }
    }

    /// A failed merge leaves a protected file with the text it had.
    #[test]
    fn a_failed_merge_keeps_the_files_text() {
        let (_dir, source, upstream) = repos();
        let target = push(&upstream, &[(".pi/old/gone.ts", Some("newer"))]);
        git(&source, &["fetch", "-q"]);
        moved_head(&source, &target, &[(".pi/old/gone.ts", "another")]);
        let runner = FailsMerge(Recorder::default(), |_| {});
        if let Ok(plan) = plan_source(
            &runner,
            &source,
            "main",
            &approve(&target, &[".pi/old/gone.ts"]),
            PermissionMode::Ask,
        ) {
            apply(&runner, &source, &plan).unwrap_err();
        }
        assert_eq!(std::fs::read_to_string(source.join(".pi/old/gone.ts")).unwrap(), "old");
    }

    /// A file the checkout ignored and the update adds is as it was after a merge that fails.
    #[test]
    fn a_failed_merge_keeps_an_ignored_file() {
        let (_dir, source, upstream) = repos();
        let target = push(&upstream, &[(".pi/settings.json", Some("theirs"))]);
        std::fs::write(source.join(".git/info/exclude"), ".pi/settings.json\n").unwrap();
        std::fs::write(source.join(".pi/settings.json"), "mine").unwrap();
        let runner = FailsMerge(Recorder::default(), |_| {});
        let plan = plan_source(
            &runner,
            &source,
            "main",
            &approve(&target, &[".pi/settings.json"]),
            PermissionMode::Ask,
        )
        .unwrap();
        apply(&runner, &source, &plan).unwrap_err();
        assert_eq!(
            std::fs::read_to_string(source.join(".pi/settings.json")).unwrap(),
            "mine"
        );
        assert_eq!(git(&source, &["ls-files", ".pi/settings.json"]), "");
    }

    /// A source set up as recommended, with files of the user's own, and the upstream.
    fn with_private_files() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let (dir, source, upstream) = repos();
        std::fs::write(source.join(".git/info/exclude"), "/.piton/.local\n/.piton/*.local.*\n").unwrap();
        for path in MINE {
            std::fs::create_dir_all(source.join(path).parent().unwrap()).unwrap();
            std::fs::write(source.join(path), "mine").unwrap();
        }
        (dir, source, upstream)
    }

    const MINE: [&str; 2] = [".piton/.local/work/P-1/plan.md", ".piton/config.local.toml"];

    /// The commit, the files Git sees or ignores, and the text of the user's own.
    fn as_it_is(source: &Path) -> (String, String, Vec<String>) {
        let mine = MINE.map(|path| std::fs::read_to_string(source.join(path)).unwrap());
        (head(source), status(source), mine.to_vec())
    }

    /// An update that brings a private name is left to the user, whatever they allowed: the checkout stays as it is.
    #[test]
    fn an_update_that_brings_a_private_name_is_left() {
        for path in [
            ".piton",
            ".piton/.local",
            ".piton/.local/other.md",
            ".piton/.local/work/P-1",
            ".piton/.local/work/P-1/plan.md",
            ".piton/config.local.toml",
            ".piton/config.local.toml/x",
            ".piton/new.local.md",
        ] {
            let (_dir, source, upstream) = with_private_files();
            let target = push(&upstream, &[(path, Some("theirs")), ("README", Some("2"))]);
            let before = as_it_is(&source);
            for (answer, rule) in [
                (SourceAnswer::Ask, PermissionMode::Ask),
                (SourceAnswer::Ask, PermissionMode::Allow),
                (approve(&target, &[path]), PermissionMode::Ask),
            ] {
                let runner = Recorder::default();
                let left = plan_source(&runner, &source, "main", &answer, rule).unwrap_err();
                assert!(matches!(left, UpdateError::Private { .. }), "{path}: {left:?}");
                let said = left.to_string();
                for part in [path, "untouched", &format!("merge --ff-only {target}")] {
                    assert!(said.contains(part), "{path}: {said}");
                }
                assert_eq!(runner.ran("merge"), 0, "{path}");
                assert_eq!(as_it_is(&source), before, "{path}");
            }
        }
    }

    /// A project can have such a name in Git. Its changes are the user's to take, and later updates go on.
    #[test]
    fn a_private_name_in_git_is_left_until_the_user_took_it() {
        let path = ".piton/team.local.md";
        for change in [Some("newer"), None] {
            let (_dir, source, upstream) = repos();
            push(&upstream, &[(path, Some("team"))]);
            git(&source, &["pull", "-q", "--ff-only", "origin", "main"]);
            let update = || {
                let runner = Recorder::default();
                let plan = plan_source(&runner, &source, "main", &SourceAnswer::Ask, PermissionMode::Ask)?;
                apply(&runner, &source, &plan)
            };
            push(&upstream, &[("README", Some("2"))]);
            assert_eq!(update(), Ok(()));
            let target = push(&upstream, &[(path, change)]);
            assert!(matches!(update(), Err(UpdateError::Private { .. })), "{change:?}");
            assert_eq!(std::fs::read_to_string(source.join(path)).unwrap(), "team");
            git(&source, &["merge", "-q", "--ff-only", target.as_str()]);
            let target = push(&upstream, &[("README", Some("3"))]);
            assert_eq!((update(), head(&source).as_str()), (Ok(()), target.as_str()));
        }
    }

    /// Makes the work folder a link, as a user could.
    fn link_work_folder(source: &Path) {
        let local = source.join(".piton/.local");
        let kept = source.join(".git/kept");
        std::fs::rename(&local, &kept).unwrap();
        std::os::unix::fs::symlink(&kept, &local).unwrap();
    }

    #[test]
    fn an_update_needs_an_ordinary_work_folder() {
        let (_dir, source, upstream) = with_private_files();
        push(&upstream, &[("README", Some("2"))]);
        let runner = Recorder::default();
        let plan = || plan_source(&runner, &source, "main", &SourceAnswer::Ask, PermissionMode::Ask);
        let ordinary = plan().unwrap();
        link_work_folder(&source);
        let before = as_it_is(&source);
        // Linked since it was planned, too.
        for left in [plan().unwrap_err(), apply(&runner, &source, &ordinary).unwrap_err()] {
            assert!(left.to_string().contains(".piton/.local is a link"), "{left}");
        }
        assert_eq!((as_it_is(&source), runner.ran("merge")), (before, 0));
    }

    /// What the update changes is read again before the first change: `HEAD` can be another commit by then.
    #[test]
    fn an_update_looks_again_before_it_changes_anything() {
        let (_dir, source, upstream) = repos();
        let start = head(&source);
        push(&upstream, &[(".piton/team.local.md", Some("team"))]);
        git(&source, &["pull", "-q", "--ff-only", "origin", "main"]);
        push(&upstream, &[("README", Some("2"))]);
        let runner = Recorder::default();
        let plan = plan_source(&runner, &source, "main", &SourceAnswer::Ask, PermissionMode::Ask).unwrap();
        git(&source, &["reset", "-q", "--hard", &start]);
        let left = apply(&runner, &source, &plan).unwrap_err();
        assert!(matches!(left, UpdateError::Private { .. }), "{left:?}");
        assert_eq!(
            (head(&source), status(&source), runner.ran("merge")),
            (start, String::new(), 0)
        );
    }

    /// Once approved files are written it looks a last time. They're put back, and what can't be is said.
    #[test]
    fn an_update_thats_left_late_puts_its_files_back() {
        /// Links the work folder once `.pi/z` is written, and then does the rest.
        struct Linked<F: Fn(&Path)>(Recorder, PathBuf, F);
        impl<F: Fn(&Path)> GitRunner for Linked<F> {
            fn sandboxed(&self, checkout: &Path, args: &[&str]) -> Result<String, String> {
                self.0.sandboxed(checkout, args)
            }

            fn fed(&self, checkout: &Path, args: &[&str], fed: Fed) -> Result<String, String> {
                self.0.fed(checkout, args, fed)
            }

            fn clone_end(&self, service: &str) -> Result<CloneEnd, String> {
                self.0.clone_end(service)
            }

            fn remote(&self, command: Command, silence: Duration) -> Result<String, CommandFailure> {
                self.0.remote(command, silence)
            }

            fn stands(&self) -> Result<(), String> {
                if self.1.join(".pi/z").exists() && !self.1.join(".piton/.local").is_symlink() {
                    link_work_folder(&self.1);
                    (self.2)(&self.1);
                }
                Ok(())
            }
        }
        let files = [".pi/old/gone.ts", ".pi/z"];
        let started = || {
            let (dir, source, upstream) = with_private_files();
            let target = push(&upstream, &[(files[0], Some("newer")), (files[1], Some("z"))]);
            let git = Recorder::default();
            let plan = plan_source(&git, &source, "main", &approve(&target, &files), PermissionMode::Ask).unwrap();
            (dir, source, plan)
        };
        let (_dir, source, plan) = started();
        let before = as_it_is(&source);
        let runner = Linked(Recorder::default(), source.clone(), |_| {});
        let left = apply(&runner, &source, &plan).unwrap_err();
        assert!(matches!(left, UpdateError::Private { .. }), "{left:?}");
        assert_eq!(as_it_is(&source).0, before.0);
        assert_eq!(git(&source, &["status", "--porcelain"]), "");
        assert_eq!(std::fs::read_to_string(source.join(files[0])).unwrap(), "old");
        assert!(!source.join(files[1]).exists());
        assert_eq!(runner.0.ran("merge"), 0);

        // A folder in the place of a file that has to go stays.
        let (_dir, source, plan) = started();
        let runner = Linked(Recorder::default(), source.clone(), |source| {
            std::fs::remove_file(source.join(".pi/z")).unwrap();
            std::fs::create_dir(source.join(".pi/z")).unwrap();
        });
        let failed = apply(&runner, &source, &plan).unwrap_err();
        let said = failed.to_string();
        assert!(matches!(failed, UpdateError::Merge { .. }), "{failed:?}");
        assert!(
            said.contains("is a link") && said.contains("couldn't put back .pi/z"),
            "{said}"
        );
        assert!(!said.contains("left as it is") && !said.contains("untouched"), "{said}");
    }

    /// A file only a changed `HEAD` has isn't removed, also when the user's rule allows updates.
    #[test]
    fn an_update_removes_only_what_the_remote_removed() {
        let (_dir, source, upstream) = repos();
        let target = push(&upstream, &[(".pi/settings.json", Some("{}"))]);
        git(&source, &["fetch", "-q"]);
        std::fs::create_dir_all(source.join(".piton")).unwrap();
        std::fs::write(source.join(".piton/config.local.toml"), "mine").unwrap();
        moved_head(&source, &target, &[(".piton/config.local.toml", "mine")]);
        let runner = Recorder::default();
        if let Ok(plan) = plan_source(&runner, &source, "main", &SourceAnswer::Ask, PermissionMode::Allow) {
            let _ = apply(&runner, &source, &plan);
        }
        assert!(source.join(".piton/config.local.toml").exists());
    }

    /// Every protected file is put back when a merge fails, and the error names what couldn't be.
    #[test]
    fn putting_back_goes_on_after_a_failure() {
        let (_dir, source, upstream) = repos();
        let target = push(
            &upstream,
            &[
                (".pi/a", Some("a")),
                (".pi/old/gone.ts", Some("newer")),
                (".pi/z", Some("z")),
            ],
        );
        let runner = FailsMerge(Recorder::default(), |checkout: &Path| {
            std::fs::write(checkout.join(".git/index.lock"), "").unwrap();
        });
        let plan = plan_source(
            &runner,
            &source,
            "main",
            &approve(&target, &[".pi/a", ".pi/old/gone.ts", ".pi/z"]),
            PermissionMode::Ask,
        )
        .unwrap();
        let failed = apply(&runner, &source, &plan).unwrap_err().to_string();
        assert!(!source.join(".pi/a").exists() && !source.join(".pi/z").exists());
        assert_eq!(std::fs::read_to_string(source.join(".pi/old/gone.ts")).unwrap(), "old");
        for path in [".pi/a", ".pi/old/gone.ts", ".pi/z"] {
            assert!(failed.contains(path), "{failed}");
        }
    }

    /// When writing the files fails, those written already are put back.
    #[test]
    fn a_failed_write_puts_the_files_back() {
        let (_dir, source, upstream) = repos();
        let files = [".pi/a", ".pi/old/gone.ts"];
        let target = push(&upstream, &[(files[0], Some("a")), (files[1], Some("newer"))]);
        let runner = Recorder::default();
        let plan = plan_source(&runner, &source, "main", &approve(&target, &files), PermissionMode::Ask).unwrap();
        std::fs::write(source.join(".git/index.lock"), "").unwrap();
        let failed = apply(&runner, &source, &plan).unwrap_err().to_string();
        assert!(failed.contains("couldn't put back .pi/a in the index"), "{failed}");
        assert!(!source.join(files[0]).exists());
        assert_eq!(std::fs::read_to_string(source.join(files[1])).unwrap(), "old");
        assert_eq!(runner.ran("merge"), 0);
        std::fs::remove_file(source.join(".git/index.lock")).unwrap();
        assert_eq!(git(&source, &["status", "--porcelain"]), "");
    }

    /// [`repos`] with `source` cloned again without the files' content.
    fn partial_repos() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let (dir, source, upstream) = repos();
        let root = source.parent().unwrap().to_path_buf();
        let origin = root.join("origin.git");
        git(&origin, &["config", "uploadpack.allowFilter", "true"]);
        git(&origin, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
        std::fs::remove_dir_all(&source).unwrap();
        let url = format!("file://{}", origin.display());
        git(
            &root,
            &["clone", "-q", "--filter=blob:none", &url, source.to_str().unwrap()],
        );
        (dir, source, upstream)
    }

    /// A partial clone gets the content it lacks: a new worker, with the source's edits, and the source.
    #[test]
    fn a_partial_clone_is_updated() {
        let (_dir, source, upstream) = partial_repos();
        let target = push(
            &upstream,
            &[
                (".pi/settings.json", Some("approved")),
                (".pi/old/gone.ts", Some("newer")),
                ("README", Some("theirs")),
            ],
        );
        std::fs::write(source.join("README"), "local").unwrap();
        let worker = clone_of(&source);
        let runner = Recorder::default();
        reset_worker(
            &runner,
            &source,
            &worker,
            "main",
            &ProtectedFilesAnswer::Approve { target: target.clone() },
            PermissionMode::Ask,
        )
        .unwrap();
        std::fs::write(source.join("README"), "1").unwrap();
        let plan = plan_source(
            &runner,
            &source,
            "main",
            &approve(&target, &[".pi/old/gone.ts", ".pi/settings.json"]),
            PermissionMode::Ask,
        )
        .unwrap();
        apply(&runner, &source, &plan).unwrap();
        for checkout in [&worker, &source] {
            assert_eq!(head(checkout), target.as_str());
            assert_eq!(
                std::fs::read_to_string(checkout.join(".pi/settings.json")).unwrap(),
                "approved"
            );
            assert_eq!(std::fs::read_to_string(checkout.join("README")).unwrap(), "theirs");
            assert_eq!(git(checkout, &["status", "--porcelain"]), "");
        }
    }

    /// A version of a file the partial clone never had is missing where nothing fetches: the diff, the file's change,
    /// and what the branch would ship say so. Once Git in the clone fetched it, they work.
    #[test]
    fn a_version_never_downloaded_is_missing_until_fetched() {
        use crate::project::{changes, diff, shipped::ShippedContent};
        let (_dir, source, upstream) = partial_repos();
        // A branch made elsewhere: its base's README was never checked out here.
        push(&upstream, &[("README", Some("base"))]);
        git(&upstream, &["checkout", "-q", "-b", "elsewhere"]);
        std::fs::write(upstream.join("README"), "theirs").unwrap();
        git(&upstream, &["commit", "-q", "-am", "theirs"]);
        git(&upstream, &["push", "-q", "origin", "elsewhere"]);
        git(&source, &["fetch", "-q"]);
        git(&source, &["checkout", "-q", "elsewhere"]);
        assert!(diff::read(&source, "main").is_err());
        assert!(ShippedContent::read(&source, "main").is_err());
        // The explorer compares with `HEAD`, which was checked out, until it's a commit that wasn't.
        let diff = |path: &str| {
            changes::diff(
                &source,
                path,
                changes::Scope::Staged,
                crate::project::files::Extent::Whole,
            )
        };
        assert!(diff("README").is_ok());
        git(&source, &["reset", "-q", "--soft", "origin/main"]);
        assert!(changes::list(&source).is_ok());
        assert!(diff("README").is_err());
        git(&source, &["reset", "-q", "--soft", "origin/elsewhere"]);

        git(&source, &["diff", "origin/main"]);
        assert_eq!(diff::read(&source, "main").unwrap().files, 1);
        assert!(ShippedContent::read(&source, "main").is_ok());
    }

    /// An approval covers the files it named: the source moved on to another commit of the same history meanwhile.
    #[test]
    fn an_approval_covers_only_the_files_it_named() {
        let (_dir, source, upstream) = repos();
        let between = push(&upstream, &[(".pi/extra", Some("x"))]);
        let target = push(&upstream, &[(".pi/extra", None), (".pi/settings.json", Some("{}"))]);
        let runner = Recorder::default();
        let named = approve(&target, &[".pi/settings.json"]);
        let plan = |answer: &SourceAnswer| plan_source(&runner, &source, "main", answer, PermissionMode::Ask);
        assert!(matches!(plan(&named), Ok(SourcePlan::FastForward { .. })));
        git(&source, &["merge", "-q", "--ff-only", between.as_str()]);
        assert!(matches!(
            plan(&named),
            Err(UpdateError::Blocked(b)) if b.files == [".pi/extra", ".pi/settings.json"]
        ));
        let plan = plan(&approve(&target, &[".pi/extra", ".pi/settings.json"])).unwrap();
        apply(&runner, &source, &plan).unwrap();
        assert!(!source.join(".pi/extra").exists());
        assert_eq!(git(&source, &["status", "--porcelain"]), "");
    }

    /// Work in a submodule that isn't committed leaves the source as it is.
    #[test]
    fn a_source_with_work_in_a_submodule_stays() {
        for recurse in ["false", "true"] {
            for file in ["lib.rs", "new.rs"] {
                let (_dir, source, _upstream, _newer) = submodule_repos();
                git(&source, &["config", "submodule.recurse", recurse]);
                std::fs::write(source.join("library").join(file), "work").unwrap();
                let before = head(&source);
                let runner = Recorder::default();
                let plan = plan_source(&runner, &source, "main", &SourceAnswer::Ask, PermissionMode::Ask).unwrap();
                assert!(
                    matches!(&plan, SourcePlan::Stale { reason } if reason.contains("uncommitted")),
                    "{plan:?}"
                );
                assert_eq!(head(&source), before);
            }
        }
    }

    /// Work in a submodule set to be ignored is in no update's way, as `git status` has it.
    #[test]
    fn a_submodule_set_to_be_ignored_doesnt_wait() {
        let (own, all) = ("submodule.library.ignore", "diff.ignoreSubmodules");
        for (settings, file, waits) in [
            (&[(own, "dirty")][..], "lib.rs", false),
            (&[(own, "all")], "new.rs", false),
            (&[(own, "untracked")], "new.rs", false),
            (&[(own, "untracked")], "lib.rs", true),
            (&[(own, "none")], "new.rs", true),
            (&[(all, "dirty")], "lib.rs", false),
            (&[(all, "untracked")], "new.rs", false),
            (&[(all, "dirty"), (own, "none")], "lib.rs", true),
        ] {
            let (_dir, source, _upstream, _newer) = submodule_repos();
            for (key, level) in settings {
                git(&source, &["config", key, level]);
            }
            std::fs::write(source.join("library").join(file), "work").unwrap();
            let runner = Recorder::default();
            let plan = plan_source(&runner, &source, "main", &SourceAnswer::Ask, PermissionMode::Ask).unwrap();
            let status = git(&source, &["status", "--porcelain"]);
            assert_eq!(!status.is_empty(), waits, "{settings:?} {file}: {status}");
            let stale = matches!(plan, SourcePlan::Stale { .. });
            assert_eq!(stale, waits, "{settings:?} {file}: {plan:?}");
        }
    }

    /// One set to `all` doesn't wait at another commit either, unless that commit is staged.
    #[test]
    fn a_hidden_submodule_at_another_commit_doesnt_wait() {
        for setting in ["submodule.library.ignore", "diff.ignoreSubmodules"] {
            hidden_submodule(setting);
        }
    }

    fn hidden_submodule(setting: &str) {
        let (_dir, source, _upstream, _newer) = submodule_repos();
        git(&source, &["config", setting, "all"]);
        git(
            &source.join("library"),
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "x",
            ],
        );
        let runner = Recorder::default();
        let plan = || plan_source(&runner, &source, "main", &SourceAnswer::Ask, PermissionMode::Ask).unwrap();
        let clean = || git(&source, &["status", "--porcelain"]).is_empty();
        assert!(clean() && matches!(plan(), SourcePlan::FastForward { .. }));
        let shown = |base: &str| crate::project::diff::read(&source, base).unwrap().listed;
        assert!(shown("main").iter().all(|file| file.path != "library"));
        let away = source.parent().unwrap().join("away");
        std::fs::rename(source.join("library"), &away).unwrap();
        assert!(clean(), "without its folder");
        assert!(matches!(plan(), SourcePlan::FastForward { .. }));
        std::fs::rename(&away, source.join("library")).unwrap();
        git(&source, &["add", "-f", "library"]);
        assert!(!clean() && matches!(plan(), SourcePlan::Stale { .. }));
    }

    /// An intact commit counts even when Git wouldn't write it like that today.
    #[test]
    fn an_unusual_commit_in_the_history_is_no_damage() {
        let (_dir, source, upstream) = repos();
        let tree = git(&upstream, &["rev-parse", "HEAD^{tree}"]);
        let parent = head(&upstream);
        let content = format!("tree {tree}\nparent {parent}\nauthor someone\ncommitter t <t@t> 1 +0000\n\nx\n");
        let file = upstream.parent().unwrap().join("commit");
        std::fs::write(&file, content).unwrap();
        let unusual = git(
            &upstream,
            &[
                "hash-object",
                "--literally",
                "-t",
                "commit",
                "-w",
                file.to_str().unwrap(),
            ],
        );
        git(
            &upstream,
            &["push", "-q", "origin", &format!("{unusual}:refs/heads/main")],
        );
        let target = push(&upstream, &[(".pi/settings.json", Some("{}"))]);
        let runner = Recorder::default();
        let answer = approve(&target, &[".pi/settings.json"]);
        let plan = plan_source(&runner, &source, "main", &answer, PermissionMode::Ask).unwrap();
        apply(&runner, &source, &plan).unwrap();
        assert_eq!(head(&source), target.as_str());
    }

    #[test]
    fn shas_are_validated() {
        assert!(Sha::try_from("abc".to_string()).is_err());
        assert!(Sha::try_from("g".repeat(40)).is_err());
        assert_eq!(Sha::try_from("A".repeat(40)).unwrap().as_str(), "a".repeat(40));
    }
}
