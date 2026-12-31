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

    /// The worker Piton kept as `source`'s `name`, if that's still what is there.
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
        let found = resolve(&real).map_err(|_| not_its())?;
        match &found.relation {
            Relation::Worker { source: its, .. } if its == source && real == path && found.checkout == path => {
                Ok(CheckoutPlace {
                    checkout: found.checkout,
                    relation: found.relation,
                })
            }
            Relation::Worker { .. } | Relation::Source => Err(not_its()),
        }
    }

    /// Looks again: what was checked is still there. For the last moment before it's used.
    pub fn confirm(&self) -> Result<()> {
        match &self.relation {
            Relation::Source => CheckoutPlace::kept_source(&self.checkout).map(drop),
            Relation::Worker { source, name } => CheckoutPlace::kept_worker(source, name).map(drop),
        }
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
            let done = std::process::Command::new("git")
                .arg("-C")
                .arg(path)
                .args(args)
                .status();
            assert!(done.unwrap().success());
        }

        pub fn repository(&self, name: &str) -> PathBuf {
            let path = self.root.join(name);
            std::fs::create_dir_all(&path).unwrap();
            Self::git(&path, &["init", "-q"]);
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
