//! A checkout found where a path says it is: the only way the daemon goes from a path to a project. A [`CheckoutPlace`] can't be
//! made from a path without looking at the disk, so whatever takes one (a launch, its trust and settings, a lookup)
//! knows whose checkout it is. `daemon/places.rs` decides which of the two ways a path is read:
//!
//! - **found now** ([`CheckoutPlace::at`], [`CheckoutPlace::containing`]): what the user points at. It's made canonical here, once.
//! - **kept** ([`CheckoutPlace::kept_source`], [`CheckoutPlace::kept_worker`]): a path Piton made canonical earlier and kept, in a record,
//!   a draft, or an app. It has to be exactly what it was: a link anywhere in it now, another project's checkout, or a
//!   folder that can't be read is refused, never followed.

use std::path::{Path, PathBuf};

use super::{ProjectError, Relation, Workspace, resolve, workers_dir};

/// A checkout, looked at: its canonical path and what it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckoutPlace {
    checkout: PathBuf,
    relation: Relation,
}

/// Why a path isn't the project folder it's taken for.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlaceRefusal {
    /// Nothing is there, or no folder.
    #[error("workspace {} is not a directory", path.display())]
    Gone { path: PathBuf },
    /// It can't be looked at, so nobody can say what it is.
    #[error("can't look at {}: {message}", path.display())]
    Unreadable { path: PathBuf, message: String },
    #[error("{} is a folder inside a checkout: open its checkout", path.display())]
    Inside { path: PathBuf },
    /// A kept path where another checkout is by now, `found`'s.
    #[error("{} is a checkout of {} now", path.display(), found.display())]
    Another { path: PathBuf, found: PathBuf },
    /// A kept worker whose place has something else, or a link.
    #[error("{} isn't a worker of {} any more", path.display(), source_checkout.display())]
    NotItsWorker { path: PathBuf, source_checkout: PathBuf },
    /// A kept worker whose project's source isn't there: nobody can say whose trust and settings it runs with.
    #[error("the project of this worker isn't at {} any more", source_checkout.display())]
    SourceGone { source_checkout: PathBuf },
    #[error("{} has no workers", source_checkout.display())]
    NoWorkers { source_checkout: PathBuf },
    #[error("{message}")]
    Misplaced { message: String },
}

impl From<ProjectError> for PlaceRefusal {
    fn from(e: ProjectError) -> Self {
        PlaceRefusal::Misplaced { message: e.to_string() }
    }
}

/// One entry of a repository's `HEAD` log, hashed: who, when, and from which commit to which. It goes with the repository
/// wherever it's moved. Another has it only when it's a copy of this one, or a worktree of it made from the same commit in
/// the same second and not used since.
#[derive(Debug, Clone, PartialEq, Eq)]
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

/// The log of the checkout's own `HEAD`. In a linked worktree or a submodule `.git` is a file that names its Git folder,
/// which has its own log.
fn head_log(source: &Path) -> Option<String> {
    let git = source.join(".git");
    let folder = match git.is_dir() {
        true => git,
        false => source.join(std::fs::read_to_string(git).ok()?.strip_prefix("gitdir:")?.trim()),
    };
    let log = std::fs::read(folder.join("logs/HEAD")).ok()?;
    Some(String::from_utf8_lossy(&log).into_owned())
}

type Result<T> = std::result::Result<T, PlaceRefusal>;

/// `path` with every link in it followed. A folder, or why it isn't one.
fn canonical(path: &Path) -> Result<PathBuf> {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    let failed = |e: std::io::Error| match matches!(e.kind(), NotFound | NotADirectory) {
        true => PlaceRefusal::Gone { path: path.into() },
        false => PlaceRefusal::Unreadable {
            path: path.into(),
            message: e.to_string(),
        },
    };
    let canonical = std::fs::canonicalize(path).map_err(failed)?;
    match std::fs::metadata(&canonical).map_err(failed)?.is_dir() {
        true => Ok(canonical),
        false => Err(PlaceRefusal::Gone { path: path.into() }),
    }
}

impl CheckoutPlace {
    /// The checkout `path` is in now, however the path is written.
    pub fn containing(path: &Path) -> Result<CheckoutPlace> {
        let Workspace { checkout, relation, .. } = resolve(&canonical(path)?)?;
        Ok(CheckoutPlace { checkout, relation })
    }

    /// The checkout at `path` now, however the path is written: never a folder inside one.
    pub fn at(path: &Path) -> Result<CheckoutPlace> {
        let path = canonical(path)?;
        let Workspace { checkout, relation, .. } = resolve(&path)?;
        match checkout == path {
            true => Ok(CheckoutPlace { checkout, relation }),
            false => Err(PlaceRefusal::Inside { path }),
        }
    }

    /// This place, once its project's source is a source too: for reading its trust or settings. A worker is found without it,
    /// so one whose project is gone or broken can still be named and deleted.
    pub fn of_its_project(self) -> Result<CheckoutPlace> {
        CheckoutPlace::kept_source(self.source())?;
        Ok(self)
    }

    /// The source checkout Piton kept as `source`, if that's still what is there.
    pub fn kept_source(source: &Path) -> Result<CheckoutPlace> {
        let real = canonical(source)?;
        let found = resolve(&real)?;
        match (&found.relation, real == source && found.checkout == source) {
            (Relation::Source, true) => Ok(CheckoutPlace {
                checkout: found.checkout,
                relation: found.relation,
            }),
            (Relation::Source | Relation::Worker { .. }, _) => Err(PlaceRefusal::Another {
                path: source.into(),
                found: found.source().into(),
            }),
        }
    }

    /// The worker Piton kept as `source`'s `name`, if that's still what is there, and `source` is still its source: the
    /// worker's trust and settings are read there.
    pub fn kept_worker(source: &Path, name: &str) -> Result<CheckoutPlace> {
        let path = workers_dir(source)
            .ok_or_else(|| PlaceRefusal::NoWorkers {
                source_checkout: source.into(),
            })?
            .join(name);
        let real = canonical(&path)?;
        let not_its = || PlaceRefusal::NotItsWorker {
            path: path.clone(),
            source_checkout: source.into(),
        };
        let found = resolve(&real).map_err(|e| match e {
            ProjectError::BadWorker { .. } => not_its(),
            ProjectError::Unknown { .. } => e.into(),
        })?;
        let worker = match &found.relation {
            Relation::Worker { source: its, .. } if its == source && real == path && found.checkout == path => {
                CheckoutPlace {
                    checkout: found.checkout,
                    relation: found.relation,
                }
            }
            Relation::Worker { .. } | Relation::Source => return Err(not_its()),
        };
        match CheckoutPlace::kept_source(source) {
            Ok(_) => Ok(worker),
            Err(PlaceRefusal::Gone { .. }) => Err(PlaceRefusal::SourceGone {
                source_checkout: source.into(),
            }),
            Err(refusal) => Err(refusal),
        }
    }

    /// The source checkout Piton kept as `source`, moved elsewhere with a link left in its place or above it, when it's the
    /// same repository: its `HEAD`'s log has the entry `mark` is of. Another clone of it hasn't, nor any other repository.
    pub fn moved_source(source: &Path, mark: &Mark) -> Result<CheckoutPlace> {
        let real = canonical(source)?;
        let found = CheckoutPlace::kept_source(&real)?;
        match real != source && head_log(&real).is_some_and(|log| log.lines().any(|entry| Mark::of(entry) == *mark)) {
            true => Ok(found),
            false => Err(PlaceRefusal::Another {
                path: source.into(),
                found: real,
            }),
        }
    }

    /// What tells this project's source from every other repository, as it is now. None without a log of its `HEAD`.
    pub fn mark(&self) -> Option<Mark> {
        head_log(self.source())?.lines().last().map(Mark::of)
    }

    /// Looks again: what was checked is still there. For the last moment before it's used.
    pub fn confirm(&self) -> Result<()> {
        match &self.relation {
            Relation::Source => CheckoutPlace::kept_source(&self.checkout).map(drop),
            Relation::Worker { source, name } => CheckoutPlace::kept_worker(source, name).map(drop),
        }
    }

    /// Whether `folder`, however it's written, is this checkout.
    pub fn is_at(&self, folder: &Path) -> bool {
        canonical(folder).is_ok_and(|folder| folder == self.checkout)
    }

    pub fn checkout(&self) -> &Path {
        &self.checkout
    }

    /// The source checkout whose project this is.
    pub fn source(&self) -> &Path {
        match &self.relation {
            Relation::Source => &self.checkout,
            Relation::Worker { source, .. } => source,
        }
    }

    pub fn relation(&self) -> &Relation {
        &self.relation
    }

    /// What a launch, its trust, and its settings read.
    pub fn workspace(&self) -> Workspace {
        Workspace {
            path: self.checkout.clone(),
            checkout: self.checkout.clone(),
            relation: self.relation.clone(),
        }
    }

    /// This checkout as seen from `folder`, however it's written, for what depends on the folder a program starts in. It has to
    /// be in this checkout.
    pub fn workspace_at(&self, folder: &Path) -> Result<Workspace> {
        let path = canonical(folder)?;
        let CheckoutPlace { checkout, relation } = CheckoutPlace::containing(&path)?;
        match checkout == self.checkout {
            true => Ok(Workspace {
                path,
                checkout,
                relation,
            }),
            false => Err(PlaceRefusal::Another { path, found: checkout }),
        }
    }
}

#[cfg(test)]
pub mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    /// A canonical folder with repositories, and workers as Piton makes them.
    pub struct Disk {
        _dir: tempfile::TempDir,
        pub root: PathBuf,
    }

    impl Disk {
        pub fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(dir.path()).unwrap();
            Self { _dir: dir, root }
        }

        fn git(path: &Path, args: &[&str]) {
            let done = crate::project::git::command(path, args).unwrap().status();
            assert!(done.unwrap().success());
        }

        pub fn git_init(path: &Path) {
            Self::git(path, &["init", "-q"]);
        }

        pub fn repository(&self, name: &str) -> PathBuf {
            let path = self.root.join(name);
            std::fs::create_dir_all(&path).unwrap();
            Self::git_init(&path);
            path
        }

        pub fn worker(&self, source: &Path, name: &str) -> PathBuf {
            let path = workers_dir(source).unwrap().join(name);
            std::fs::create_dir_all(&path).unwrap();
            Self::git(&path, &["init", "-q"]);
            Self::git(&path, &["config", "agent.source", &source.to_string_lossy()]);
            path
        }
    }

    #[test]
    fn what_was_kept_is_found_while_it_is_there() {
        let disk = Disk::new();
        let app = disk.repository("team/app");
        let fix = disk.worker(&app, "fix");
        let source = CheckoutPlace::kept_source(&app).unwrap();
        assert_eq!((source.checkout(), source.source()), (app.as_path(), app.as_path()));
        let worker = CheckoutPlace::kept_worker(&app, "fix").unwrap();
        assert_eq!((worker.checkout(), worker.source()), (fix.as_path(), app.as_path()));
        assert_eq!(CheckoutPlace::at(&fix).unwrap(), worker);
        assert_eq!(worker.confirm(), Ok(()));
        // A folder without Git is one too, as it always was.
        let loose = disk.root.join("loose");
        std::fs::create_dir(&loose).unwrap();
        assert!(CheckoutPlace::kept_source(&loose).is_ok());
        // The worker's shared folder is a link, which says nothing about where the worker is.
        std::fs::create_dir_all(app.join(".piton/.local")).unwrap();
        std::fs::create_dir(fix.join(".piton")).unwrap();
        symlink(app.join(".piton/.local"), fix.join(".piton/.local")).unwrap();
        assert!(CheckoutPlace::kept_worker(&app, "fix").is_ok());
        // Deleted and made again, it's the project's worker at that place.
        std::fs::remove_dir_all(&fix).unwrap();
        assert_eq!(
            CheckoutPlace::kept_worker(&app, "fix"),
            Err(PlaceRefusal::Gone { path: fix.clone() })
        );
        disk.worker(&app, "fix");
        assert!(CheckoutPlace::kept_worker(&app, "fix").is_ok());
    }

    #[test]
    fn a_path_from_outside_is_made_canonical_once() {
        let disk = Disk::new();
        let app = disk.repository("team/app");
        std::fs::create_dir(app.join("src")).unwrap();
        // As `/var` is on macOS.
        symlink(disk.root.join("team"), disk.root.join("alias")).unwrap();
        let written = disk.root.join("alias/app");
        assert_eq!(CheckoutPlace::at(&written).unwrap().checkout(), app);
        assert_eq!(CheckoutPlace::containing(&written.join("src")).unwrap().checkout(), app);
        assert_eq!(
            CheckoutPlace::at(&written.join("src")),
            Err(PlaceRefusal::Inside { path: app.join("src") })
        );
        // Seen from the folder, it's the same checkout; from another's, none of this one.
        let place = CheckoutPlace::at(&written).unwrap();
        let seen = place.workspace_at(&written.join("src")).unwrap();
        assert_eq!((seen.path, seen.checkout), (app.join("src"), app.clone()));
        let fix = disk.worker(&app, "fix");
        assert_eq!(
            place.workspace_at(&fix).map(|seen| seen.path),
            Err(PlaceRefusal::Another {
                path: fix.clone(),
                found: fix
            })
        );
        // Nothing keeps such a path: as a kept one it's refused.
        assert!(matches!(
            CheckoutPlace::kept_source(&written),
            Err(PlaceRefusal::Another { .. })
        ));
    }

    #[test]
    fn a_kept_path_never_leads_to_something_else() {
        let disk = Disk::new();
        let app = disk.repository("team/app");
        let kept = CheckoutPlace::kept_source(&app).unwrap();
        // The folder above it is a link to a place with a repository of its name.
        let other = disk.repository("place/app");
        std::fs::rename(disk.root.join("team"), disk.root.join("away")).unwrap();
        assert_eq!(kept.confirm(), Err(PlaceRefusal::Gone { path: app.clone() }));
        symlink(disk.root.join("place"), disk.root.join("team")).unwrap();
        let another = |found: &Path| PlaceRefusal::Another {
            path: app.clone(),
            found: found.into(),
        };
        assert_eq!(CheckoutPlace::kept_source(&app), Err(another(&other)));
        assert_eq!(kept.confirm(), Err(another(&other)), "changed since it was checked");
        // The folder itself is one.
        std::fs::remove_file(disk.root.join("team")).unwrap();
        std::fs::create_dir(disk.root.join("team")).unwrap();
        symlink(&other, &app).unwrap();
        assert_eq!(CheckoutPlace::kept_source(&app), Err(another(&other)));
        // Another project's worker is there: a source's path that looks like a worker's.
        let host = disk.repository("host");
        let place = disk.worker(&host, "fix");
        assert_eq!(
            CheckoutPlace::kept_source(&place),
            Err(PlaceRefusal::Another {
                path: place.clone(),
                found: host.clone()
            })
        );
        // Its folder became one inside another checkout.
        let loose = disk.root.join("outer/loose");
        std::fs::create_dir_all(&loose).unwrap();
        assert!(CheckoutPlace::kept_source(&loose).is_ok());
        disk.repository("outer");
        assert!(matches!(
            CheckoutPlace::kept_source(&loose),
            Err(PlaceRefusal::Another { .. })
        ));
    }

    #[test]
    fn a_kept_worker_never_becomes_another() {
        let disk = Disk::new();
        let (app, other) = (disk.repository("app"), disk.repository("other"));
        let (one, two) = (disk.worker(&app, "one"), disk.worker(&app, "two"));
        let theirs = disk.worker(&other, "one");
        let refused = Err(PlaceRefusal::NotItsWorker {
            path: one.clone(),
            source_checkout: app.clone(),
        });
        // A link to another worker of the project, and to another project's.
        for target in [&two, &theirs] {
            let _ = std::fs::remove_dir_all(&one);
            let _ = std::fs::remove_file(&one);
            symlink(target, &one).unwrap();
            assert_eq!(CheckoutPlace::kept_worker(&app, "one"), refused);
        }
        // Another repository, and one that claims a source it isn't laid out for.
        std::fs::remove_file(&one).unwrap();
        disk.repository("app.workers/one");
        assert_eq!(CheckoutPlace::kept_worker(&app, "one"), refused);
        Disk::git(&one, &["config", "agent.source", &other.to_string_lossy()]);
        assert_eq!(CheckoutPlace::kept_worker(&app, "one"), refused);
        assert!(CheckoutPlace::kept_worker(&app, "two").is_ok());
    }

    #[test]
    fn a_worker_is_only_its_projects_while_the_project_is_there() {
        let disk = Disk::new();
        // A source that is itself where another project's worker can be.
        let host = disk.repository("host");
        let source = disk.repository("host.workers/app");
        disk.worker(&source, "fix");
        let kept = CheckoutPlace::kept_worker(&source, "fix").unwrap();
        std::fs::rename(&source, disk.root.join("away")).unwrap();
        let gone = Err(PlaceRefusal::SourceGone {
            source_checkout: source.clone(),
        });
        assert_eq!(kept.confirm(), gone, "not `Gone`: its session isn't archived");
        disk.worker(&host, "app");
        assert_eq!(
            kept.confirm(),
            Err(PlaceRefusal::Another {
                path: source.clone(),
                found: host
            })
        );
    }

    #[test]
    fn a_moved_source_is_followed_only_when_it_is_the_same_repository() {
        let disk = Disk::new();
        let commit = |path: &Path| {
            Disk::git(
                path,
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
        };
        let app = disk.repository("team/app");
        assert_eq!(CheckoutPlace::at(&app).unwrap().mark(), None, "no log yet");
        commit(&app);
        let mark = CheckoutPlace::at(&app).unwrap().mark().unwrap();
        assert!(CheckoutPlace::moved_source(&app, &mark).is_err(), "it's at home");
        // A clone of it: the same commits, another log.
        std::fs::create_dir(disk.root.join("clones")).unwrap();
        Disk::git(&disk.root, &["clone", "-q", "team/app", "clones/app"]);
        std::fs::rename(disk.root.join("team"), disk.root.join("disk")).unwrap();
        let link = |to: &str| {
            let _ = std::fs::remove_file(disk.root.join("team"));
            symlink(disk.root.join(to), disk.root.join("team")).unwrap();
        };
        link("clones");
        assert!(CheckoutPlace::moved_source(&app, &mark).is_err());
        link("disk");
        // Work goes on in it before Piton looks again.
        commit(&disk.root.join("disk/app"));
        let moved = CheckoutPlace::moved_source(&app, &mark).unwrap();
        assert_eq!(moved.checkout(), disk.root.join("disk/app"));
        assert!(
            CheckoutPlace::kept_source(&app).is_err(),
            "only who asks for it follows"
        );
    }

    /// A linked worktree's `.git` is a file, and its `HEAD` has a log of its own.
    #[test]
    fn a_moved_worktree_is_told_from_its_repositorys_others() {
        let disk = Disk::new();
        let main = disk.repository("main");
        Disk::git(
            &main,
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
        for (folder, branch) in [("work", "one"), ("others", "two")] {
            std::fs::create_dir(disk.root.join(folder)).unwrap();
            let path = disk.root.join(folder).join("app");
            Disk::git(&main, &["worktree", "add", "-q", "-b", branch, &path.to_string_lossy()]);
            // Made in the same second, from the same commit: what's done in each tells them apart.
            Disk::git(
                &path,
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "commit",
                    "-q",
                    "--allow-empty",
                    "-m",
                    branch,
                ],
            );
        }
        let app = disk.root.join("work/app");
        let mark = CheckoutPlace::kept_source(&app).unwrap().mark().unwrap();
        std::fs::rename(disk.root.join("work"), disk.root.join("disk")).unwrap();
        symlink(disk.root.join("others"), disk.root.join("work")).unwrap();
        assert!(
            CheckoutPlace::moved_source(&app, &mark).is_err(),
            "another worktree of it"
        );
        std::fs::remove_file(disk.root.join("work")).unwrap();
        symlink(disk.root.join("disk"), disk.root.join("work")).unwrap();
        let moved = CheckoutPlace::moved_source(&app, &mark).unwrap();
        assert_eq!(moved.checkout(), disk.root.join("disk/app"));
    }

    #[test]
    fn a_git_configuration_that_cannot_be_read_says_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let disk = Disk::new();
        let app = disk.repository("app");
        let config = app.join(".git/config");
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = CheckoutPlace::kept_source(&app);
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            matches!(unreadable, Err(PlaceRefusal::Misplaced { .. })),
            "{unreadable:?}"
        );
        assert!(CheckoutPlace::kept_source(&app).is_ok());
        std::fs::write(&config, "[[bad").unwrap();
        assert!(CheckoutPlace::at(&app).is_err());
    }

    #[test]
    fn what_cannot_be_looked_at_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let disk = Disk::new();
        let app = disk.repository("closed/app");
        let closed = disk.root.join("closed");
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let found = CheckoutPlace::kept_source(&app);
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(found, Err(PlaceRefusal::Unreadable { .. })), "{found:?}");
    }
}
