//! A project that goes to another folder, with its workers folder beside it: moving the two, unless the user did by hand,
//! where each of its paths is then, and having its workers name the new source. Who may be moved, and when, is
//! `daemon/project_moves.rs`'s; what's kept about it, `state/project_moves.rs`'s; its conversations, `pi/relocated.rs`'s.

use std::path::{Path, PathBuf};

use super::{
    git,
    repository::{Repository, RepositoryId},
    worker, workers_dir,
};

/// From where to where a source went, canonical both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relocation {
    from: PathBuf,
    to: PathBuf,
}

/// A clone that's kept for the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptClone {
    pub path: PathBuf,
    /// Which one Piton made there; none for one it has no record of making.
    pub made: Option<RepositoryId>,
}

/// What became of a worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerNow {
    /// It's beside the new source.
    Along { path: PathBuf },
    /// It's at neither place: removed by hand.
    Gone,
}

/// Folders that were moved, each from where to where: none that the user had moved.
#[derive(Debug, Default)]
pub struct Brought(Vec<(PathBuf, PathBuf)>);

impl Brought {
    /// Puts them back, the last one first. Where one is that couldn't be, for the user.
    pub fn back(self) -> Result<(), String> {
        let mut failed = Vec::new();
        for (from, to) in self.0.iter().rev() {
            if let Err(e) = rename(to, from) {
                failed.push(format!(
                    "{} couldn't be put back to {}: {e}",
                    to.display(),
                    from.display()
                ));
            }
        }
        match failed.is_empty() {
            true => Ok(()),
            false => Err(failed.join(". ")),
        }
    }
}

/// Whether two names are one folder: where a disk takes big and small letters for the same, and only those differ.
fn same_folder(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let is = |path: &Path| path.symlink_metadata().map(|meta| (meta.dev(), meta.ino()));
    matches!((is(a), is(b)), (Ok(a), Ok(b)) if a == b)
}

/// Moves a folder to where nothing is, or changes the letters of its name.
fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    match there(to)? && !same_folder(from, to) {
        true => Err(std::io::ErrorKind::AlreadyExists.into()),
        false => std::fs::rename(from, to),
    }
}

/// Whether anything is at `path`, a link included.
fn there(path: &Path) -> std::io::Result<bool> {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if matches!(e.kind(), NotFound | NotADirectory) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Why the project's folders, or a worker, keep it from being moved.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotAlong {
    /// The message is the whole answer: what to run.
    #[error(
        "{} is on another disk, where Piton doesn't copy projects to. Move it yourself, then run this again:\n  mv {} {}",
        to.display(),
        quoted(from),
        quoted(to)
    )]
    AnotherDisk { from: PathBuf, to: PathBuf },
    #[error("can't move {} to {}: {message}", from.display(), to.display())]
    Folder {
        from: PathBuf,
        to: PathBuf,
        message: String,
    },
    /// Both workers folders are there: Piton joins no folders.
    #[error(
        "its workers are in {}, and {} is there already. Move what's yours into one of them, remove the other, then run \
         this again",
        from.display(),
        to.display()
    )]
    TwoFolders { from: PathBuf, to: PathBuf },
    #[error("can't bring its worker {} along", path.display())]
    LeftBehind { path: PathBuf },
    #[error(
        "what is at {} isn't the worker Piton made for this project. Put that one there, or move this one away",
        path.display()
    )]
    Another { path: PathBuf },
    #[error("can't look at the worker at {}: {message}", path.display())]
    Unreadable { path: PathBuf, message: String },
}

/// `path` as a shell takes it.
fn quoted(path: &Path) -> String {
    let text = path.to_string_lossy();
    let plain = |c: char| c.is_alphanumeric() || "/._-+@%".contains(c);
    match text.chars().all(plain) {
        true => text.into_owned(),
        false => format!("'{}'", text.replace('\'', r"'\''")),
    }
}

impl Relocation {
    /// None when it's no move: the same folder, or one that can't have workers beside it.
    pub fn new(from: &Path, to: &Path) -> Option<Self> {
        workers_dir(from).and(workers_dir(to)).filter(|_| from != to)?;
        Some(Self {
            from: from.into(),
            to: to.into(),
        })
    }

    pub fn from(&self) -> &Path {
        &self.from
    }

    pub fn to(&self) -> &Path {
        &self.to
    }

    /// Where `path`, in the source or its workers folder, is now. None for any other.
    pub fn of(&self, path: &Path) -> Option<PathBuf> {
        let moved = |from: &Path, to: &Path| match path.strip_prefix(from) {
            Ok(rest) if rest.as_os_str().is_empty() => Some(to.to_path_buf()),
            Ok(rest) => Some(to.join(rest)),
            Err(_) => None,
        };
        moved(&self.from, &self.to).or_else(|| moved(&workers_dir(&self.from)?, &workers_dir(&self.to)?))
    }

    /// Moves the source, when `source` says it's still in its old place, and the workers folder, when only the old one is
    /// there. Both, or none.
    pub fn bring(&self, source: bool) -> Result<Brought, NotAlong> {
        let mut brought = Brought::default();
        let workers = match workers_dir(&self.from).zip(workers_dir(&self.to)) {
            // One the user moved, maybe with a link left in its place, or none.
            Some((from, _)) if !std::fs::canonicalize(&from).is_ok_and(|real| real == from) => None,
            Some((from, to)) => match there(&to) {
                Ok(false) => Some((from, to)),
                Ok(true) if same_folder(&from, &to) => Some((from, to)),
                // Nothing is in the old one.
                Ok(true) if std::fs::read_dir(&from).is_ok_and(|mut left| left.next().is_none()) => None,
                Ok(true) => return Err(NotAlong::TwoFolders { from, to }),
                Err(e) => {
                    return Err(NotAlong::Unreadable {
                        path: to,
                        message: e.to_string(),
                    });
                }
            },
            None => None,
        };
        let folders = source
            .then(|| (self.from.clone(), self.to.clone()))
            .into_iter()
            .chain(workers);
        for (from, to) in folders {
            match rename(&from, &to) {
                Ok(()) => brought.0.push((from, to)),
                Err(e) => {
                    let back = brought.back().err();
                    return Err(match (e.kind(), back) {
                        (std::io::ErrorKind::CrossesDevices, None) => NotAlong::AnotherDisk { from, to },
                        (_, back) => NotAlong::Folder {
                            from,
                            to,
                            message: [Some(e.to_string()), back]
                                .into_iter()
                                .flatten()
                                .collect::<Vec<_>>()
                                .join(". "),
                        },
                    });
                }
            }
        }
        Ok(brought)
    }

    /// What became of `clone`. Looks at the disk.
    pub fn worker(&self, clone: &KeptClone) -> Result<WorkerNow, NotAlong> {
        let Some(path) = self.of(&clone.path) else {
            return Ok(WorkerNow::Gone);
        };
        let there = |path: &Path| {
            there(path).map_err(|e| NotAlong::Unreadable {
                path: path.into(),
                message: e.to_string(),
            })
        };
        if !there(&path)? {
            return match there(&clone.path)? {
                false => Ok(WorkerNow::Gone),
                true => Err(NotAlong::LeftBehind {
                    path: clone.path.clone(),
                }),
            };
        }
        let another = || NotAlong::Another { path: path.clone() };
        let real = std::fs::canonicalize(&path).map_err(|e| NotAlong::Unreadable {
            path: path.clone(),
            message: e.to_string(),
        })?;
        if real != path || !path.join(".git").is_dir() {
            return Err(another());
        }
        let repository = Repository::at(&path).map_err(|e| NotAlong::Unreadable {
            path: path.clone(),
            message: e.to_string(),
        })?;
        if clone.made.as_ref().is_some_and(|made| *made != repository.id()) {
            return Err(another());
        }
        // An interrupted move may have changed it already.
        let claims = git::read(&path, &["config", "--local", "--get", "agent.source"]).ok();
        let claims = claims.as_deref().map(Path::new);
        match claims == Some(self.from.as_path()) || claims == Some(self.to.as_path()) {
            true => Ok(WorkerNow::Along { path }),
            false => Err(another()),
        }
    }

    /// The workers beside the new source that still name the old one and aren't among `known`: clones the user made by hand, which
    /// Piton never listed. Anything else in that folder is no worker, and stays as it is.
    pub fn unrecorded(&self, known: &[PathBuf]) -> Vec<PathBuf> {
        let Some(Ok(entries)) = workers_dir(&self.to).map(std::fs::read_dir) else {
            return Vec::new();
        };
        let mut found: Vec<PathBuf> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .filter(|path| !known.contains(path) && path.join(".git").is_dir())
            .filter(|path| {
                let claims = git::read(path, &["config", "--local", "--get", "agent.source"]);
                claims.is_ok_and(|source| Path::new(&source) == self.from)
            })
            .collect();
        found.sort();
        found
    }

    /// Has the worker at `path` name the new source, and its work files lead there. Doing it again changes nothing.
    pub fn take_over(&self, path: &Path) -> Result<(), String> {
        worker::rename_source(path, &self.from, &self.to)
    }

    /// Undoes [`Relocation::take_over`].
    pub fn give_back(&self, path: &Path) -> Result<(), String> {
        worker::rename_source(path, &self.to, &self.from)
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::project::place::{CheckoutPlace, tests::Disk};

    fn kept(path: &Path) -> KeptClone {
        KeptClone {
            path: path.into(),
            made: Some(Repository::at(path).unwrap().id()),
        }
    }

    /// A source with a shared folder and a worker linked to it, both moved.
    fn moved(disk: &Disk) -> (Relocation, KeptClone) {
        let app = disk.repository("old/app");
        std::fs::create_dir_all(app.join(".piton/.local")).unwrap();
        let fix = disk.worker(&app, "fix");
        std::fs::create_dir(fix.join(".piton")).unwrap();
        symlink(app.join(".piton/.local"), fix.join(".piton/.local")).unwrap();
        let clone = kept(&fix);
        let to = disk.root.join("new/renamed");
        std::fs::create_dir(disk.root.join("new")).unwrap();
        std::fs::rename(&app, &to).unwrap();
        std::fs::rename(disk.root.join("old/app.workers"), disk.root.join("new/renamed.workers")).unwrap();
        (Relocation::new(&app, &to).unwrap(), clone)
    }

    #[test]
    fn paths_follow_the_source_and_its_workers_folder() {
        let moved = Relocation::new(Path::new("/p/app"), Path::new("/q/web")).unwrap();
        let of = |path: &str| {
            moved
                .of(Path::new(path))
                .map(|path| path.to_string_lossy().into_owned())
        };
        assert_eq!(of("/p/app").as_deref(), Some("/q/web"));
        assert_eq!(of("/p/app/.piton/x").as_deref(), Some("/q/web/.piton/x"));
        assert_eq!(of("/p/app.workers/fix").as_deref(), Some("/q/web.workers/fix"));
        assert_eq!((of("/p/app2"), of("/p/app.workers2/fix"), of("/p")), (None, None, None));
        assert_eq!(Relocation::new(Path::new("/p/app"), Path::new("/p/app")), None);
        assert_eq!(quoted(Path::new("/p/it's here")), r"'/p/it'\''s here'");
    }

    #[test]
    fn folders_go_together_and_never_onto_another() {
        let disk = Disk::new();
        let app = disk.repository("old/app");
        disk.worker(&app, "fix");
        let to = disk.root.join("web");
        let relocation = Relocation::new(&app, &to).unwrap();
        let (old, new) = (disk.root.join("old/app.workers"), disk.root.join("web.workers"));
        relocation.bring(true).unwrap().back().unwrap();
        assert!(app.exists() && old.exists() && !to.exists() && !new.exists());
        // An empty folder would be replaced by a plain rename.
        std::fs::create_dir(&to).unwrap();
        assert!(matches!(relocation.bring(true), Err(NotAlong::Folder { .. })));
        assert!(app.exists() && old.exists() && !new.exists());
        std::fs::remove_dir(&to).unwrap();
        // Something took the old place before it could be put back: the message says where the project is.
        let brought = relocation.bring(true).unwrap();
        std::fs::create_dir(&app).unwrap();
        let told = brought.back().unwrap_err();
        assert!(told.contains(&*to.to_string_lossy()), "{told}");
        assert!(to.exists() && old.exists());
    }

    /// The user changed only the letters of the source's name, in Finder: its workers folder is one, whatever it's called.
    #[test]
    fn a_name_in_other_letters_is_the_same_folder() {
        let disk = Disk::new();
        let app = disk.repository("app");
        let clone = kept(&disk.worker(&app, "fix"));
        let to = disk.root.join("App");
        std::fs::rename(&app, &to).unwrap();
        let names = || {
            let entries = std::fs::read_dir(&disk.root).unwrap();
            let mut names: Vec<_> = entries
                .map(|one| one.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };
        let relocation = Relocation::new(&app, &to).unwrap();
        let brought = relocation.bring(false).unwrap();
        assert_eq!(names(), ["App", "App.workers"]);
        let path = disk.root.join("App.workers/fix");
        assert_eq!(relocation.worker(&clone), Ok(WorkerNow::Along { path }));
        brought.back().unwrap();
        assert_eq!(names(), ["App", "app.workers"]);
    }

    #[test]
    fn a_worker_that_came_along_names_the_new_source_and_back() {
        let disk = Disk::new();
        let (relocation, clone) = moved(&disk);
        let WorkerNow::Along { path } = relocation.worker(&clone).unwrap() else {
            panic!("it came along")
        };
        assert!(CheckoutPlace::kept_worker(relocation.to(), "fix").is_err());
        for _ in 0..2 {
            relocation.take_over(&path).unwrap();
            assert!(CheckoutPlace::kept_worker(relocation.to(), "fix").is_ok());
            let link = std::fs::read_link(path.join(".piton/.local")).unwrap();
            assert_eq!(link, relocation.to().join(".piton/.local"));
            assert_eq!(relocation.worker(&clone), Ok(WorkerNow::Along { path: path.clone() }));
        }
        relocation.give_back(&path).unwrap();
        let link = std::fs::read_link(path.join(".piton/.local")).unwrap();
        assert_eq!(link, relocation.from().join(".piton/.local"));
        assert!(CheckoutPlace::kept_worker(relocation.to(), "fix").is_err());
    }

    #[test]
    fn a_worker_made_by_hand_comes_along() {
        let disk = Disk::new();
        let (relocation, clone) = moved(&disk);
        let known = [relocation.of(&clone.path).unwrap()];
        let own = disk.repository("new/renamed.workers/own");
        let of_another = disk.repository("new/renamed.workers/other");
        disk.repository("new/renamed.workers/none");
        Disk::git(&own, &["config", "agent.source", &relocation.from().to_string_lossy()]);
        Disk::git(&of_another, &["config", "agent.source", "/p/other"]);
        assert_eq!(relocation.unrecorded(&known), std::slice::from_ref(&own));
        relocation.take_over(&own).unwrap();
        assert!(CheckoutPlace::kept_worker(relocation.to(), "own").is_ok());
    }

    #[test]
    fn a_worker_left_behind_or_replaced_is_told() {
        let disk = Disk::new();
        let (relocation, clone) = moved(&disk);
        let (old, new) = (disk.root.join("old/app.workers"), disk.root.join("new/renamed.workers"));
        std::fs::rename(&new, &old).unwrap();
        let left = relocation.worker(&clone).unwrap_err();
        assert!(matches!(left, NotAlong::LeftBehind { .. }), "{left}");
        // Only the old workers folder is there: it's brought, and put back when the move fails.
        relocation.bring(false).unwrap().back().unwrap();
        assert!(old.exists() && !new.exists());
        // Another one is there: nothing is joined.
        std::fs::create_dir(&new).unwrap();
        assert!(matches!(relocation.bring(false), Err(NotAlong::TwoFolders { .. })));
        // Also before the source is moved, whoever made what's in the old one.
        std::fs::rename(relocation.to(), relocation.from()).unwrap();
        assert!(matches!(relocation.bring(true), Err(NotAlong::TwoFolders { .. })));
        assert!(relocation.from().exists() && !relocation.to().exists());
        std::fs::rename(relocation.from(), relocation.to()).unwrap();
        std::fs::remove_dir(&new).unwrap();
        std::fs::remove_dir_all(&old).unwrap();
        assert_eq!(relocation.worker(&clone), Ok(WorkerNow::Gone));
        // Another repository has its name, whatever it claims.
        let other = disk.repository("new/renamed.workers/fix");
        Disk::git(
            &other,
            &["config", "agent.source", &relocation.from().to_string_lossy()],
        );
        assert_eq!(
            relocation.worker(&clone),
            Err(NotAlong::Another { path: other.clone() })
        );
        std::fs::rename(&other, disk.root.join("elsewhere")).unwrap();
        symlink(disk.root.join("elsewhere"), &other).unwrap();
        let unrecorded = KeptClone { made: None, ..clone };
        assert_eq!(relocation.worker(&unrecorded), Err(NotAlong::Another { path: other }));
    }

    /// What an agent can do to its own worker: nothing outside is written or removed through it.
    #[test]
    fn a_link_in_a_worker_leads_nothing_astray() {
        let disk = Disk::new();
        let (relocation, clone) = moved(&disk);
        let path = relocation.of(&clone.path).unwrap();
        let outside = disk.root.join("outside");
        std::fs::create_dir(&outside).unwrap();
        symlink(relocation.from().join(".piton/.local"), outside.join(".local")).unwrap();
        std::fs::remove_dir_all(path.join(".piton")).unwrap();
        symlink(&outside, path.join(".piton")).unwrap();
        assert!(relocation.take_over(&path).is_err());
        let link = std::fs::read_link(outside.join(".local")).unwrap();
        assert_eq!(link, relocation.from().join(".piton/.local"), "untouched");
        // A folder of its own in the link's place stays.
        std::fs::remove_file(path.join(".piton")).unwrap();
        std::fs::create_dir_all(path.join(".piton/.local/own")).unwrap();
        relocation.take_over(&path).unwrap();
        assert!(path.join(".piton/.local/own").is_dir());
    }
}
