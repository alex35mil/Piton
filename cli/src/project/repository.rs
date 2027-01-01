//! Which repository is in a folder: what the user's trust, and a project, are kept for. A path says only where something
//! is, and whatever comes with a repository (its history, its address, its files) can be copied or made up. So a
//! [`Repository`] is what the file system says: which folder it is, and which Git folder is in it. Both stay through
//! commits, branches, rewritten history, `git gc`, and a move on the same disk; a clone, a copy, and another repository
//! have their own.
//!
//! What the file system can't see is another repository's files copied into the same folders. A [`Mark`], an entry of the
//! `HEAD` log, is there for that. It can't stand alone: a copied folder has the same log.
//!
//! [`FirstCommits`] say whether two repositories have a common history. They decide only which project a repository is,
//! never trust: a fork shares them too.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use serde::{Deserialize, Serialize};

/// Which folder it is, whatever its name: APFS never gives an inode's number again on a volume, and the creation time tells
/// volumes apart, whose own numbers can change each time they're mounted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    inode: u64,
    /// Nanoseconds since 1970.
    created: i64,
}

impl Stamp {
    /// Allocates nothing for a short path that's there: it also runs between fork and exec ([`Repository::is_here`]).
    fn of(path: &Path) -> io::Result<Self> {
        let metadata = std::fs::metadata(path)?;
        let created = metadata.created()?;
        Ok(Self {
            inode: metadata.ino(),
            created: match created.duration_since(UNIX_EPOCH) {
                Ok(after) => after.as_nanos() as i64,
                Err(before) => -(before.duration().as_nanos() as i64),
            },
        })
    }
}

impl std::fmt::Display for Stamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}@{}", self.inode, self.created)
    }
}

/// What a folder has of Git.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum GitFolder {
    /// No `.git`: a plain folder, which can be a project too.
    None,
    /// The repository's own, or the one its `.git` file names (a linked worktree's, a submodule's).
    At { stamp: Stamp },
}

/// The repository in a folder, or the plain folder, as it was when it was looked at. Two looks aren't compared with `==`:
/// work in between adds to the log, so the later one has to go on from the earlier one ([`Repository::continues`]).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub struct Repository {
    path: PathBuf,
    folder: Stamp,
    git: GitFolder,
    /// The newest entry of its `HEAD` log then. None without one: no commit yet, or a repository that keeps no such file.
    mark: Option<Mark>,
}

/// A [`Repository`] as the state database keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RepositoryId(pub String);

/// What's kept to know a repository again: which one it is, and its newest log entry then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub id: RepositoryId,
    pub mark: Option<Mark>,
}

impl Repository {
    /// What is at `path` now. An error when it can't be told, a `.git` or a `HEAD` log that can't be read included.
    pub fn at(path: &Path) -> io::Result<Self> {
        Ok(Self {
            path: path.to_path_buf(),
            folder: Stamp::of(path)?,
            git: match git_folder(path)? {
                Some(git) => GitFolder::At {
                    stamp: Stamp::of(&git)?,
                },
                None => GitFolder::None,
            },
            mark: head_log(path)?.and_then(|log| log.lines().last().map(Mark::of)),
        })
    }

    /// One at a path where nothing is, for tests of what's kept about it.
    #[cfg(test)]
    pub fn imagined(path: &Path, inode: u64) -> Self {
        let stamp = |inode| Stamp { inode, created: 1 };
        Self {
            path: path.to_path_buf(),
            folder: stamp(inode),
            git: GitFolder::At {
                stamp: stamp(inode + 1),
            },
            mark: None,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn id(&self) -> RepositoryId {
        RepositoryId(match &self.git {
            GitFolder::None => format!("{} -", self.folder),
            GitFolder::At { stamp } => format!("{} {stamp}", self.folder),
        })
    }

    /// Whether this one's Git folder is `other`'s, whatever folder it's in.
    pub fn shares_git_folder(&self, other: &RepositoryId) -> bool {
        match &self.git {
            GitFolder::None => false,
            GitFolder::At { stamp } => other.0.split_once(' ').is_some_and(|(_, git)| git == stamp.to_string()),
        }
    }

    /// Whether the same repository is at `path`, where this one was, or another path that should lead to it.
    pub fn is_at(&self, path: &Path) -> bool {
        Repository::at(path).is_ok_and(|found| found.goes_on_from(self))
    }

    /// Whether it's the one `earlier` found at the same path: the same folders, and a log that goes on from its mark.
    pub fn continues(&self, earlier: &Repository) -> bool {
        self.path == earlier.path && self.goes_on_from(earlier)
    }

    fn goes_on_from(&self, earlier: &Repository) -> bool {
        self.folder == earlier.folder
            && self.git == earlier.git
            && match &earlier.mark {
                None => true,
                Some(mark) => self.mark.as_ref() == Some(mark) || self.has(mark),
            }
    }

    /// Whether its folder is at `path`, whatever is in it by now.
    pub fn folder_is_at(&self, path: &Path) -> bool {
        Stamp::of(path).is_ok_and(|found| found == self.folder)
    }

    /// Whether the process is in its folder. For the moment between fork and exec, where nothing may be allocated.
    pub fn is_here(&self) -> io::Result<bool> {
        Ok(Stamp::of(Path::new("."))? == self.folder)
    }

    /// The newest entry of its `HEAD` log when it was looked at.
    pub fn mark(&self) -> Option<Mark> {
        self.mark.clone()
    }

    /// Whether its `HEAD` log has the entry `mark` is of. Not when the log can't be read.
    pub fn has(&self, mark: &Mark) -> bool {
        // From the newest: a kept mark is nearly always among the last.
        let log = head_log(&self.path).ok().flatten();
        log.is_some_and(|log| log.lines().rev().any(|entry| Mark::of(entry) == *mark))
    }

    pub fn kept(&self) -> Kept {
        Kept {
            id: self.id(),
            mark: self.mark(),
        }
    }

    /// Whether it's the one `kept` was made of: the same folders, and a log that goes on from its mark. Without that entry,
    /// something else was copied into them, or nobody can tell any more.
    pub fn is(&self, kept: &Kept) -> bool {
        self.id() == kept.id && kept.mark.as_ref().is_none_or(|mark| self.has(mark))
    }

    /// The commits its history begins with. None when that can't be told: a plain folder, no commit yet, or a shallow
    /// clone, whose oldest commits aren't its first.
    pub fn first_commits(&self) -> Option<FirstCommits> {
        let read = |args: &[&str]| super::git::read(&self.path, args).ok();
        match self.git {
            GitFolder::None => return None,
            GitFolder::At { .. } => {}
        }
        if read(&["rev-parse", "--is-shallow-repository"])? != "false" {
            return None;
        }
        let first = read(&["rev-list", "--max-parents=0", "--all"])?;
        FirstCommits::parse(&first)
    }
}

/// One entry of a repository's `HEAD` log, hashed: who, when, and from which commit to which. It goes with the repository
/// wherever it's moved. Another has it only when it's a copy of this one, or a worktree of it made from the same commit in
/// the same second and not used since.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Mark(pub String);

impl Mark {
    fn of(entry: &str) -> Self {
        use sha2::{Digest, Sha256};
        Mark(
            Sha256::digest(entry.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        )
    }
}

/// The commits without a parent that a repository's branches and tags come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstCommits(BTreeSet<String>);

impl FirstCommits {
    /// One per line, or separated by spaces, as [`FirstCommits::text`] writes them. None without any.
    pub fn parse(text: &str) -> Option<Self> {
        let commits: BTreeSet<String> = text.split_whitespace().map(str::to_string).collect();
        (!commits.is_empty()).then_some(Self(commits))
    }

    pub fn text(&self) -> String {
        self.0.iter().map(String::as_str).collect::<Vec<_>>().join(" ")
    }

    /// Whether the two histories have a beginning in common.
    pub fn meets(&self, other: &Self) -> bool {
        !self.0.is_disjoint(&other.0)
    }
}

/// Where the settings of a folder above projects come from: the folder, and every repository that has them, also behind a
/// link (`config::settings_source` finds them). An answer about them holds only while it's all the same.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub struct SettingsSource {
    folder: Stamp,
    /// By path.
    repositories: Vec<Repository>,
}

/// A [`SettingsSource`] as the state database keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptSettings {
    folder: Stamp,
    repositories: BTreeMap<PathBuf, Kept>,
}

impl SettingsSource {
    /// Those of `folder`, which are in the repositories at `repositories`. An error names the one that can't be told.
    pub fn at(folder: &Path, repositories: &BTreeSet<PathBuf>) -> Result<Self, (PathBuf, io::Error)> {
        let at = |path: &Path| Repository::at(path).map_err(|e| (path.to_path_buf(), e));
        Ok(Self {
            folder: Stamp::of(folder).map_err(|e| (folder.to_path_buf(), e))?,
            repositories: repositories.iter().map(|path| at(path)).collect::<Result<_, _>>()?,
        })
    }

    /// Whether they come from where `earlier` found them.
    pub fn continues(&self, earlier: &SettingsSource) -> bool {
        self.folder == earlier.folder
            && self.repositories.len() == earlier.repositories.len()
            && self
                .repositories
                .iter()
                .zip(&earlier.repositories)
                .all(|(now, then)| now.continues(then))
    }

    pub fn kept(&self) -> KeptSettings {
        KeptSettings {
            folder: self.folder,
            repositories: self
                .repositories
                .iter()
                .map(|repository| (repository.path.clone(), repository.kept()))
                .collect(),
        }
    }

    /// Whether they come from where `kept` says.
    pub fn is(&self, kept: &KeptSettings) -> bool {
        self.folder == kept.folder
            && self.repositories.len() == kept.repositories.len()
            && self.repositories.iter().all(|repository| {
                let kept = kept.repositories.get(&repository.path);
                kept.is_some_and(|kept| repository.is(kept))
            })
    }
}

/// The Git folder of the checkout at `path`. In a linked worktree or a submodule `.git` is a file that names it. None when
/// there's no `.git`.
fn git_folder(path: &Path) -> io::Result<Option<PathBuf>> {
    let git = path.join(".git");
    let metadata = match git.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        // A link is followed: what it leads to is the Git folder.
        found => found.and_then(|_| std::fs::metadata(&git))?,
    };
    if metadata.is_dir() {
        return Ok(Some(git));
    }
    let named = io::read_to_string(super::ordinary_file(&git)?)?;
    match named.strip_prefix("gitdir:") {
        Some(folder) => Ok(Some(path.join(folder.trim()))),
        None => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} names no Git folder", git.display()),
        )),
    }
}

/// The log of the checkout's own `HEAD`: a linked worktree has its own. None only when it keeps none: one that's there and
/// can't be read is evidence nobody can look at.
fn head_log(path: &Path) -> io::Result<Option<String>> {
    let Some(git) = git_folder(path)? else {
        return Ok(None);
    };
    let file = git.join("logs/HEAD");
    let mut log = Vec::new();
    match super::ordinary_file(&file).and_then(|mut file| file.read_to_end(&mut log)) {
        Ok(_) => Ok(Some(String::from_utf8_lossy(&log).into_owned())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io::Error::new(e.kind(), format!("{}: {e}", file.display()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::place::tests::Disk;

    /// A log that's there and can't be read isn't the same as none: nobody can tell which repository it is.
    #[test]
    fn a_log_that_cannot_be_read_tells_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let disk = Disk::new();
        let app = disk.repository("app");
        disk.commit(&app, "one");
        let found = Repository::at(&app).unwrap();
        let log = app.join(".git/logs/HEAD");
        let mode = |mode| std::fs::set_permissions(&log, std::fs::Permissions::from_mode(mode)).unwrap();
        mode(0o000);
        let (looked, still) = (Repository::at(&app), found.is_at(&app));
        mode(0o644);
        let refused = looked.unwrap_err().to_string();
        assert!(refused.contains("logs/HEAD"), "{refused}");
        assert!(!still);
        assert!(found.is_at(&app));
    }

    /// Opening one to read it waits for whoever writes to it.
    #[test]
    fn a_pipe_where_git_has_a_file_holds_nobody() {
        let disk = Disk::new();
        let app = disk.repository("app");
        disk.commit(&app, "one");
        let pipe = |path: &Path| {
            std::fs::remove_file(path).unwrap();
            nix::unistd::mkfifo(path, nix::sys::stat::Mode::S_IRWXU).unwrap();
        };
        pipe(&app.join(".git/logs/HEAD"));
        assert!(Repository::at(&app).is_err());
        std::fs::remove_file(app.join(".git/logs/HEAD")).unwrap();
        assert_eq!(Repository::at(&app).unwrap().mark(), None, "it keeps none");
        let tree = disk.root.join("tree");
        std::fs::create_dir(&tree).unwrap();
        std::fs::write(tree.join(".git"), format!("gitdir: {}\n", app.join(".git").display())).unwrap();
        assert!(Repository::at(&tree).is_ok());
        pipe(&tree.join(".git"));
        assert!(Repository::at(&tree).is_err());
    }

    #[test]
    fn work_in_a_repository_leaves_it_the_same() {
        let disk = Disk::new();
        let app = disk.repository("app");
        let empty = Repository::at(&app).unwrap();
        assert_eq!((empty.mark(), empty.first_commits()), (None, None));
        disk.commit(&app, "one");
        let mark = Repository::at(&app).unwrap().mark().unwrap();
        let first = empty.first_commits().unwrap();
        disk.commit(&app, "two");
        for work in [
            &["checkout", "-q", "-b", "other"][..],
            &["config", "a.b", "c"],
            &["gc", "-q", "--prune=now"],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--amend",
                "--allow-empty",
                "-m",
                "x",
            ],
        ] {
            Disk::git(&app, work);
        }
        let now = Repository::at(&app).unwrap();
        assert!(now.id() == empty.id() && now.continues(&empty));
        assert!(now.has(&mark), "an older entry");
        assert_eq!(now.first_commits(), Some(first));
        // Moved away and back.
        std::fs::rename(&app, disk.root.join("away")).unwrap();
        assert!(Repository::at(&app).is_err());
        assert!(!now.is_at(&app));
        assert!(now.is_at(&disk.root.join("away")));
        std::fs::rename(disk.root.join("away"), &app).unwrap();
        assert!(Repository::at(&app).unwrap().continues(&empty));
    }

    #[test]
    fn a_copy_a_clone_and_another_are_others() {
        let disk = Disk::new();
        let app = disk.repository("app");
        disk.commit(&app, "one");
        let kept = Repository::at(&app).unwrap();
        let (mark, first) = (kept.mark().unwrap(), kept.first_commits().unwrap());
        let copied = |to: &str| {
            let to = disk.root.join(to);
            let done = std::process::Command::new("cp").arg("-R").arg(&app).arg(&to).status();
            assert!(done.unwrap().success());
            Repository::at(&to).unwrap()
        };
        let copy = copied("copy");
        assert_ne!(copy.id(), kept.id());
        assert!(copy.has(&mark), "why the log can't tell alone");
        Disk::git(&disk.root, &["clone", "-q", "app", "clone"]);
        let clone = Repository::at(&disk.root.join("clone")).unwrap();
        assert_ne!(clone.id(), kept.id());
        assert!(!clone.has(&mark));
        assert!(clone.first_commits().unwrap().meets(&first));
        let other = disk.repository("other");
        disk.commit(&other, "unrelated");
        let other = Repository::at(&other).unwrap();
        assert!(!other.has(&mark));
        assert!(!other.first_commits().unwrap().meets(&first));
        // Its files copied into the same folders: only the log tells.
        std::fs::remove_file(app.join(".git/logs/HEAD")).unwrap();
        std::fs::copy(other.path().join(".git/logs/HEAD"), app.join(".git/logs/HEAD")).unwrap();
        let replaced = Repository::at(&app).unwrap();
        assert_eq!(replaced.id(), kept.id());
        assert!(!replaced.has(&mark));
        // A Git folder in another folder is still that Git folder.
        let elsewhere = disk.root.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::rename(app.join(".git"), elsewhere.join(".git")).unwrap();
        let moved = Repository::at(&elsewhere).unwrap();
        assert_ne!(moved.id(), kept.id());
        assert!(moved.shares_git_folder(&kept.id()));
        assert!(!clone.shares_git_folder(&kept.id()));
    }

    /// Files and a log copied into the same folders, after it was looked at: only work in it goes on from what was there.
    #[test]
    fn another_log_in_the_same_folders_is_another() {
        let disk = Disk::new();
        let (app, other) = (disk.repository("app"), disk.repository("other"));
        disk.commit(&app, "one");
        disk.commit(&other, "theirs");
        let looked = Repository::at(&app).unwrap();
        disk.commit(&app, "two");
        Disk::git(&app, &["gc", "-q", "--prune=now"]);
        assert!(looked.is_at(&app) && Repository::at(&app).unwrap().continues(&looked));
        std::fs::copy(other.join(".git/logs/HEAD"), app.join(".git/logs/HEAD")).unwrap();
        assert!(!looked.is_at(&app) && !Repository::at(&app).unwrap().continues(&looked));
        assert_eq!(
            Repository::at(&app).unwrap().id(),
            looked.id(),
            "the folders are the same"
        );
        std::fs::remove_file(app.join(".git/logs/HEAD")).unwrap();
        assert!(!looked.is_at(&app), "the evidence is gone");
    }

    #[test]
    fn a_shallow_clone_cannot_be_compared() {
        let disk = Disk::new();
        let app = disk.repository("app");
        disk.commit(&app, "one");
        disk.commit(&app, "two");
        let from = format!("file://{}", app.display());
        Disk::git(&disk.root, &["clone", "-q", "--depth", "1", &from, "shallow"]);
        assert_eq!(
            Repository::at(&disk.root.join("shallow")).unwrap().first_commits(),
            None
        );
    }

    #[test]
    fn a_plain_folder_is_one_too_and_an_unreadable_git_is_not_none() {
        let disk = Disk::new();
        let path = disk.root.join("plain");
        std::fs::create_dir(&path).unwrap();
        let plain = Repository::at(&path).unwrap();
        assert_eq!(plain, Repository::at(&path).unwrap());
        assert_eq!((plain.mark(), plain.first_commits()), (None, None));
        assert!(!plain.shares_git_folder(&plain.id()), "none isn't one in common");
        std::fs::rename(&path, disk.root.join("away")).unwrap();
        std::fs::create_dir(&path).unwrap();
        let other = Repository::at(&path).unwrap();
        assert_ne!(other.id(), plain.id());
        Disk::git(&path, &["init", "-q"]);
        assert_ne!(Repository::at(&path).unwrap().id(), other.id());
        let broken = disk.root.join("broken");
        std::fs::create_dir(&broken).unwrap();
        std::fs::write(broken.join(".git"), "no folder").unwrap();
        assert!(Repository::at(&broken).is_err());
        std::fs::write(broken.join(".git"), "gitdir: nowhere").unwrap();
        assert!(Repository::at(&broken).is_err());
    }

    #[test]
    fn a_worktree_has_a_git_folder_of_its_own() {
        let disk = Disk::new();
        let main = disk.repository("main");
        disk.commit(&main, "one");
        for name in ["a", "b"] {
            Disk::git(
                &main,
                &["worktree", "add", "-q", &disk.root.join(name).to_string_lossy()],
            );
        }
        let [a, b] = ["a", "b"].map(|name| Repository::at(&disk.root.join(name)).unwrap());
        assert!(!a.shares_git_folder(&b.id()));
        // The `.git` file of one, in the other's place.
        std::fs::copy(b.path().join(".git"), a.path().join(".git")).unwrap();
        assert_ne!(Repository::at(a.path()).unwrap(), a);
    }
}
