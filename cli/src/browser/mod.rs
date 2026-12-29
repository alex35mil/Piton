//! The browser agents look at web pages with: Chrome Headless Shell, which Piton downloads. Which versions there are is
//! here, getting one is [`install`] (of a [`release`]), and running it is [`process`].
//!
//! It's in the daemon's state folder, one folder per version, so no session can change what other sessions run. A
//! folder with a version's name is always whole: it gets that name once everything in it is there and it started once.

pub mod install;
pub mod process;
pub mod release;

use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use crate::processes::{Table, executable};

/// The program's name, in a version's folder and as a process.
pub const PROGRAM: &str = "chrome-headless-shell";

/// How long until Chrome's releases are looked at again.
const CHECKED_FOR: Duration = Duration::from_secs(24 * 60 * 60);
/// The file whose time says when they were.
const CHECKED: &str = "checked";
/// What an unfinished download's folder starts with.
const UNFINISHED: &str = ".new-";

/// A Chrome version, `159.0.8154.112`: a later one is greater.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version([u32; 4]);

impl std::str::FromStr for Version {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let mut parts = text.split('.').map(|part| {
            let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
            digits.then(|| part.parse().ok()).flatten().ok_or(())
        });
        let mut next = || parts.next().ok_or(())?;
        let version = [next()?, next()?, next()?, next()?];
        match parts.next() {
            None => Ok(Self(version)),
            Some(_) => Err(()),
        }
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [a, b, c, d] = self.0;
        write!(f, "{a}.{b}.{c}.{d}")
    }
}

/// A version that's ready to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub version: Version,
    folder: PathBuf,
}

impl Installed {
    pub fn program(&self) -> PathBuf {
        self.folder.join(PROGRAM)
    }
}

/// The versions on this Mac.
#[derive(Debug, Clone)]
pub struct Versions {
    folder: PathBuf,
}

impl Versions {
    pub fn new(state_dir: &Path) -> Self {
        Self {
            folder: folder(state_dir),
        }
    }

    /// Every version there is, the newest first.
    fn all(&self) -> Vec<Installed> {
        let entries = std::fs::read_dir(&self.folder).into_iter().flatten().flatten();
        let mut all: Vec<Installed> = entries
            .filter_map(|entry| {
                Some(Installed {
                    version: entry.file_name().to_str()?.parse().ok()?,
                    folder: entry.path(),
                })
            })
            .collect();
        all.sort_by_key(|installed| std::cmp::Reverse(installed.version));
        all
    }

    pub fn newest(&self) -> Option<Installed> {
        self.all().into_iter().next()
    }

    /// Whether Chrome's releases are due for a look.
    pub fn due(&self) -> bool {
        let checked = std::fs::metadata(self.folder.join(CHECKED)).and_then(|m| m.modified());
        match checked.map(|at| SystemTime::now().duration_since(at)) {
            Ok(Ok(since)) => since >= CHECKED_FOR,
            // Never looked at, or in the future: the clock was changed.
            Ok(Err(_)) | Err(_) => true,
        }
    }

    /// Chrome's releases were looked at now.
    fn checked(&self) {
        if let Err(e) = std::fs::write(self.folder.join(CHECKED), "") {
            crate::log!("browser: can't note when Chrome's releases were looked at: {e}");
        }
    }

    /// Deletes every version but the newest, unless it still runs.
    pub fn remove_old(&self) {
        let old: Vec<Installed> = self.all().into_iter().skip(1).collect();
        if old.is_empty() {
            return;
        }
        let running: Vec<PathBuf> = Table::read()
            .iter()
            .filter(|process| process.name.starts_with(PROGRAM))
            .filter_map(|process| executable(process.pid))
            .collect();
        self.remove(old, &running);
    }

    fn remove(&self, old: Vec<Installed>, running: &[PathBuf]) {
        for Installed { version, folder } in old {
            // As the kernel names it.
            let real = std::fs::canonicalize(&folder).unwrap_or_else(|_| folder.clone());
            if running.iter().any(|program| program.starts_with(&real)) {
                continue;
            }
            match std::fs::remove_dir_all(&folder) {
                Ok(()) => crate::log!("browser: removed version {version}"),
                Err(e) => crate::log!("browser: can't remove version {version}: {e}"),
            }
        }
    }

    /// Deletes what a daemon that was killed while it downloaded left.
    pub fn remove_unfinished(&self) {
        let entries = std::fs::read_dir(&self.folder).into_iter().flatten().flatten();
        for entry in entries.filter(|entry| entry.file_name().to_string_lossy().starts_with(UNFINISHED)) {
            if let Err(e) = std::fs::remove_dir_all(entry.path()) {
                crate::log!("browser: can't remove {}: {e}", entry.path().display());
            }
        }
    }
}

/// Where the versions are: a browser's sandbox can read it.
pub fn folder(state_dir: &Path) -> PathBuf {
    state_dir.join("browser")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn versions(names: &[&str]) -> (tempfile::TempDir, Versions) {
        let state = tempfile::tempdir().unwrap();
        for name in names {
            std::fs::create_dir_all(folder(state.path()).join(name)).unwrap();
        }
        let versions = Versions::new(state.path());
        (state, versions)
    }

    #[test]
    fn a_later_version_is_greater() {
        let version = |text: &str| text.parse::<Version>();
        assert!(version("159.0.8154.112").unwrap() > version("159.0.8154.60").unwrap());
        assert!(version("160.0.1.1").unwrap() > version("159.0.8154.112").unwrap());
        assert_eq!(version("159.0.8154.112").unwrap().to_string(), "159.0.8154.112");
        for wrong in [
            "159.0.8154",
            "159.0.8154.1.2",
            "159.0.+1.2",
            "",
            "../../../x",
            "a.b.c.d",
        ] {
            assert!(version(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_newest_whole_version_runs() {
        let (_state, versions) = versions(&["159.0.1.9", "159.0.1.10", ".new-abc", "checked-not"]);
        let newest = versions.newest().unwrap();
        assert_eq!(newest.version.to_string(), "159.0.1.10");
        assert!(newest.program().ends_with("browser/159.0.1.10/chrome-headless-shell"));
        versions.remove_unfinished();
        assert!(!versions.folder.join(".new-abc").exists());
    }

    #[test]
    fn old_versions_go_unless_they_run() {
        let (_state, versions) = versions(&["157.0.0.1", "158.0.0.1", "159.0.0.1"]);
        let running = std::fs::canonicalize(versions.folder.join("157.0.0.1"))
            .unwrap()
            .join(PROGRAM);
        versions.remove(versions.all().into_iter().skip(1).collect(), &[running]);
        let left: Vec<String> = versions.all().iter().map(|i| i.version.to_string()).collect();
        assert_eq!(left, ["159.0.0.1", "157.0.0.1"]);
        versions.remove_old();
        assert_eq!(versions.all().len(), 1, "it no longer runs");
    }

    #[test]
    fn releases_are_looked_at_once_a_day() {
        let (_state, versions) = versions(&["159.0.0.1"]);
        assert!(versions.due());
        versions.checked();
        assert!(!versions.due());
        let file = std::fs::File::options()
            .write(true)
            .open(versions.folder.join(CHECKED))
            .unwrap();
        file.set_modified(SystemTime::now() - CHECKED_FOR).unwrap();
        assert!(versions.due());
    }
}
