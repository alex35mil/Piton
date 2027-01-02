//! A workspace's relation to its project: whether it's a source checkout or a worker cloned from one.
//!
//! Everything that decides the sandbox and what agents may do is read from the **source** checkout (config/), never
//! from a worker, so an agent can't widen its own sandbox by editing files in its clone. The relation itself comes from
//! the worker's local git config (`agent.source`), which lives in `.git/` and is checked against the folder layout
//! (`<parent>/<repo>.workers/<name>` next to `<parent>/<repo>`).

pub mod changes;
pub mod deletion;
pub mod depot;
pub mod diff;
pub mod files;
pub mod git;
pub mod identity;
mod leftovers;
mod linked_worktrees;
pub mod name;
mod only_here;
mod passed_on;
pub mod place;
mod pr_review;
pub mod private_files;
pub mod relocation;
pub mod remote;
pub mod repository;
pub mod shipped;
mod submodules;
pub mod tools;
pub mod update;
mod variables;
mod worker;

use std::path::{Path, PathBuf};

#[cfg(test)]
pub use self::leftovers::{ChangedFile, FileChange, Found, UnpublishedReview, UnpushedCommit};
pub use self::{
    leftovers::{Leftovers, leftovers as worker_leftovers},
    worker::{
        Base, CreateRequest, MadeWorker, Mise, WorkerInfo, WorkerItem, WorkerPhase, WorkerRefusal, check_removable,
        clone as clone_worker, containing as worker_containing, default_branch, info as worker_info,
        items as worker_items, list as list_workers, protected_files_rule,
    },
};

/// The only path a worker shares with its source, as a symlink (the pi package's workflow artifacts).
pub const SHARED_PATH: &str = crate::config::LOCAL_DIR;
/// What a source's folder name gets to name the folder its workers live in, next to it: `<repo>.workers`.
pub const WORKERS_SUFFIX: &str = ".workers";

/// What a checkout is: decided from the worker's Git config and folder layout, so clients never parse folder names (a
/// repository named like a workers folder, `app.workers`, stays a source). The CLI's JSON names it `checkout`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Relation {
    /// A checkout that isn't a worker (or isn't a git repository at all).
    Source,
    /// A worker cloned from `source`, named `name` (`<repo>.workers/<name>`).
    Worker { source: PathBuf, name: String },
}

#[derive(Debug, Clone)]
pub struct Workspace {
    /// The workspace pi runs in (canonical): a checkout or a folder inside one.
    pub path: PathBuf,
    /// The checkout `path` is in (its top folder), or `path` itself when it isn't in one.
    pub checkout: PathBuf,
    /// What `checkout` is.
    pub relation: Relation,
}

impl Workspace {
    /// The checkout whose files decide this workspace's sandbox and settings: never a worker, and never a folder inside
    /// a checkout, both of which an agent working there could edit.
    pub fn source(&self) -> &Path {
        match &self.relation {
            Relation::Source => &self.checkout,
            Relation::Worker { source, .. } => source,
        }
    }
}

/// The text of a small file at a place an agent may write; none when nothing is there. Anything may have been put in its
/// place, so it's never waited for, no link is followed, and only a regular file of at most `limit` bytes is read.
fn untrusted_text(path: &Path, limit: u64) -> std::io::Result<Option<String>> {
    use std::{
        io::{Error, ErrorKind, Read},
        os::unix::fs::OpenOptionsExt,
    };
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path);
    let file = match file {
        Ok(file) => file,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Ok(None),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > limit {
        return Err(Error::other("it isn't the small file that belongs there"));
    }
    let mut text = String::new();
    file.take(limit).read_to_string(&mut text)?;
    Ok(Some(text))
}

#[derive(Debug, thiserror::Error)]
pub enum ProjectError {
    #[error(
        "{path} says it's a worker of {claimed}, but it isn't laid out as one (expected <parent>/<repo>{WORKERS_SUFFIX}/<name> next to <parent>/<repo>)"
    )]
    BadWorker { path: PathBuf, claimed: PathBuf },
    /// Its Git configuration can't be read, so nobody can say whether it's a worker, and whose.
    #[error("can't tell whose checkout {} is: {message}", path.display())]
    Unknown { path: PathBuf, message: String },
}

/// Resolves `path` (canonical) to a workspace: the checkout it's in and what that checkout is. A checkout with
/// `agent.source` in its local git config is a worker; the claim is accepted only when the layout matches, so a stray
/// config value can't point a sandbox elsewhere. Every enclosing checkout is considered, nearest first, so a nested
/// repository inside a worker (a submodule) is still part of that worker.
pub fn resolve(path: &Path) -> Result<Workspace, ProjectError> {
    let mut nearest: Option<&Path> = None;
    for checkout in path.ancestors().filter(|dir| dir.join(".git").exists()) {
        nearest = nearest.or(Some(checkout));
        let Some(source) = git_config_local(checkout, "agent.source")? else {
            continue;
        };
        let source = std::fs::canonicalize(&source).unwrap_or_else(|_| PathBuf::from(&source));
        let Some(name) = worker_name(checkout, &source) else {
            return Err(ProjectError::BadWorker {
                path: checkout.to_path_buf(),
                claimed: source,
            });
        };
        return Ok(Workspace {
            path: path.to_path_buf(),
            checkout: checkout.to_path_buf(),
            relation: Relation::Worker { source, name },
        });
    }
    Ok(Workspace {
        path: path.to_path_buf(),
        checkout: nearest.unwrap_or(path).to_path_buf(),
        relation: Relation::Source,
    })
}

/// The folder `source`'s workers live in: `<parent>/<repo>.workers`, next to it. `None` for a source with no parent or
/// folder name (the file system root), which can't have workers.
pub fn workers_dir(source: &Path) -> Option<PathBuf> {
    let name = source.file_name()?;
    let mut folder = name.to_os_string();
    folder.push(WORKERS_SUFFIX);
    Some(source.parent()?.join(folder))
}

/// A worker's name: `<name>` when `worker` is `<parent>/<repo>.workers/<name>` and `source` is `<parent>/<repo>`.
pub fn worker_name(worker: &Path, source: &Path) -> Option<String> {
    if worker.parent()? != workers_dir(source)? {
        return None;
    }
    let name = worker.file_name()?.to_string_lossy().into_owned();
    (!name.is_empty()).then_some(name)
}

/// The source whose worker `path` was, when nothing is there any more: `<parent>/<repo>.workers/<name>` with a checkout
/// at `<parent>/<repo>`. `None` while something is there, and for any other path.
pub fn gone_worker_source(path: &Path) -> Option<PathBuf> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Ok(_) | Err(_) => return None,
    }
    let container = path.parent()?;
    let repo = container.file_name()?.to_str()?.strip_suffix(WORKERS_SUFFIX)?;
    let source = container.parent()?.join(repo);
    (is_worker_layout(path, &source) && source.join(".git").exists()).then_some(source)
}

/// `worker` is laid out as a worker of `source`: `<parent>/<repo>.workers/<name>` next to `<parent>/<repo>`.
pub fn is_worker_layout(worker: &Path, source: &Path) -> bool {
    worker_name(worker, source).is_some()
}

/// `key` in the local config of the repository rooted at `path` (callers check that `path` has a `.git`). None when it isn't
/// set; an error when that can't be told.
fn git_config_local(path: &Path, key: &str) -> Result<Option<String>, ProjectError> {
    local_value(path, |from| {
        let args = [&["config"], from, &["--get", key]].concat();
        let out = git::answer(git::command(path, &args)?, b"")?;
        Ok(match out.status.code() {
            Some(0) => {
                Asked::Told(Some(String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|v| !v.is_empty()))
            }
            Some(1) => Asked::Told(None),
            Some(_) | None => Asked::Failed(String::from_utf8_lossy(&out.stderr).trim().to_string()),
        })
    })
}

/// The ordinary file at `path`, opened to be read: what it is, is decided on the opened file. Never waits, as a pipe there
/// would.
fn ordinary_file(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let opened = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)?;
    match opened.metadata()?.is_file() {
        true => Ok(opened),
        false => Err(std::io::Error::other(format!(
            "{} isn't an ordinary file",
            path.display()
        ))),
    }
}

/// What a Git that ran came to.
enum Asked {
    /// The value, or none: the key isn't set.
    Told(Option<String>),
    /// It couldn't read the settings, and why.
    Failed(String),
}

/// The value `get` finds with the arguments that say where to look. Its error is a Git that didn't run at all: that says
/// nothing about the repository, so nothing else is tried.
fn local_value(path: &Path, get: impl Fn(&[&str]) -> Result<Asked, String>) -> Result<Option<String>, ProjectError> {
    let unknown = |message: String| ProjectError::Unknown {
        path: path.to_path_buf(),
        message,
    };
    match get(&["--local"]).map_err(unknown)? {
        Asked::Told(value) => Ok(value),
        // Git doesn't work with some folders (another user's, a `.git` that's no repository) whose file still says it.
        Asked::Failed(message) if path.join(".git").is_dir() => match ordinary_file(&path.join(".git/config")) {
            Ok(_) => match get(&["--file", ".git/config"]).map_err(unknown)? {
                Asked::Told(value) => Ok(value),
                Asked::Failed(_) => Err(unknown(message)),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(unknown(message)),
        },
        Asked::Failed(message) => Err(unknown(message)),
    }
}

/// A plain relative path inside the checkout: no absolute paths, `..`, or empty segments.
pub fn validate_relative(path: &str) -> Result<(), &'static str> {
    if path.is_empty() || path.starts_with('/') {
        return Err("must be a relative path");
    }
    if path.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..") {
        return Err("must not contain empty, `.`, or `..` segments");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_layout() {
        let source = Path::new("/p/repo");
        assert_eq!(workers_dir(source), Some(PathBuf::from("/p/repo.workers")));
        assert_eq!(workers_dir(Path::new("/")), None);
        assert!(is_worker_layout(Path::new("/p/repo.workers/fix-x"), source));
        assert_eq!(
            worker_name(Path::new("/p/repo.workers/fix-x"), source).as_deref(),
            Some("fix-x")
        );
        // A source whose own name looks like a container: its workers are in `<name>.workers`, and it stays a source.
        assert_eq!(
            worker_name(Path::new("/p/a.workers.workers/fix"), Path::new("/p/a.workers")).as_deref(),
            Some("fix")
        );
        assert!(!is_worker_layout(Path::new("/p/a.workers"), Path::new("/p/a")));
        // Not inside this source's container: another parent, another repository's container, the old layout, deeper,
        // or the container itself.
        assert!(!is_worker_layout(Path::new("/q/repo.workers/fix"), source));
        assert!(!is_worker_layout(Path::new("/p/repox.workers/fix"), source));
        assert!(!is_worker_layout(Path::new("/p/repo--fix"), source));
        assert!(!is_worker_layout(Path::new("/p/repo.workers/fix/sub"), source));
        assert!(!is_worker_layout(Path::new("/p/repo.workers"), source));
        assert!(!is_worker_layout(Path::new("/p/repo"), source));
    }

    #[test]
    fn relative_paths() {
        assert!(validate_relative("apps/.build/index-build").is_ok());
        assert!(validate_relative("/abs").is_err());
        assert!(validate_relative("a/../b").is_err());
        assert!(validate_relative("a//b").is_err());
        assert!(validate_relative("").is_err());
    }

    /// A Git that didn't start says nothing about a repository, also one whose settings file is missing. One that ran and
    /// can't work with a folder leaves its file to be asked.
    #[test]
    fn a_git_that_did_not_run_is_never_a_setting_that_is_not_set() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let full = |_: &[&str]| Err("too many files".to_string());
        assert!(matches!(
            local_value(dir.path(), full),
            Err(ProjectError::Unknown { message, .. }) if message == "too many files"
        ));
        let failed = |_: &[&str]| Ok(Asked::Failed("not a repository".into()));
        assert_eq!(local_value(dir.path(), failed).unwrap(), None, "no file says it");
        std::fs::write(dir.path().join(".git/config"), "").unwrap();
        assert!(matches!(
            local_value(dir.path(), failed),
            Err(ProjectError::Unknown { .. })
        ));
        let second = |from: &[&str]| match from {
            ["--local"] => Ok(Asked::Failed("not a repository".into())),
            _ => Err("too many files".to_string()),
        };
        assert!(matches!(
            local_value(dir.path(), second),
            Err(ProjectError::Unknown { message, .. }) if message == "too many files"
        ));
    }

    /// pi started in a folder inside a checkout belongs to that checkout.
    #[test]
    fn subfolders_resolve_to_their_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let repo = std::fs::canonicalize(dir.path()).unwrap().join("repo");
        let sub = repo.join("src/deep");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let ws = resolve(&sub).unwrap();
        assert_eq!(
            (ws.path.as_path(), ws.checkout.as_path()),
            (sub.as_path(), repo.as_path())
        );
        assert_eq!(ws.relation, Relation::Source);
        assert_eq!(ws.source(), repo.as_path());
        // Outside any checkout, the folder stands for itself.
        let loose = std::fs::canonicalize(dir.path()).unwrap();
        assert_eq!(resolve(&loose).unwrap().checkout, loose);
    }
}
