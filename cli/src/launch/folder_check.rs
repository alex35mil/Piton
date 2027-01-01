//! The last look at a launch's folder, and at the others its trust and settings came from, by the process that is about to become its program. Trust, settings, and sandbox were
//! decided for the repository the daemon looked at, and fnox may read secrets for a while after that. So the daemon tells
//! its helpers (`sandbox-exec`, `launch-exec`) which repository it was and which paths have to lead to it, and they compare
//! right before they start the program. A host launch without fnox has no helper: the daemon looks right before it starts
//! the program, which [`start_in`] holds to the folder.

use std::{
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use super::{Env, LaunchError};
use crate::{
    project::{
        Relation,
        place::{CheckoutPlace, PlaceRefusal},
        repository::{Repository, SettingsSource},
    },
    trust::WorkspaceTrust,
};

/// The helpers' variable: a [`FolderCheck`], as JSON. Never the program's.
const FOLDER_ENV: &str = "PITON_LAUNCH_FOLDER";

/// Which repository a launch is for, and every path its program may find it by.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub struct FolderCheck {
    repository: Repository,
    /// The checkout's own, and the one a resumed session's file names, which can lead there through a link.
    paths: Vec<PathBuf>,
    /// A worker's source, whose trust and settings it has.
    source: Option<Repository>,
    /// The repositories a repository's fnox files were read in (`crate::trust`): fnox reads the files again by their path.
    fnox: Vec<Repository>,
    /// The folders above whose settings were read, with the repositories those come from.
    above: Vec<(PathBuf, Option<SettingsSource>)>,
    home: PathBuf,
}

impl FolderCheck {
    /// A launch in `place` under `trust`, which was read for it.
    pub fn of(place: &CheckoutPlace, trust: &WorkspaceTrust, home: &Path) -> Result<Self, PlaceRefusal> {
        Ok(Self {
            repository: place.repository().clone(),
            paths: vec![place.checkout().to_path_buf()],
            source: match place.relation() {
                Relation::Source => None,
                Relation::Worker { .. } => Some(place.source_repository()?.clone()),
            },
            fnox: trust.fnox_from.clone(),
            above: trust.above.clone(),
            home: home.to_path_buf(),
        })
    }

    /// The checkout it's for, where the program starts.
    pub fn checkout(&self) -> &Path {
        self.repository.path()
    }

    /// With `path`, which has to lead to it too.
    pub fn also(mut self, path: PathBuf) -> Self {
        self.paths.push(path);
        self
    }

    /// Whether every path still leads to it, and its settings still come from where they were read.
    pub fn passes(&self) -> Result<(), PlaceRefusal> {
        let replaced = |path: &Path| Err(PlaceRefusal::Replaced { path: path.into() });
        if let Some(path) = self.paths.iter().find(|path| !self.repository.is_at(path)) {
            return replaced(path);
        }
        let others = self.source.iter().chain(&self.fnox);
        if let Some(repository) = others.into_iter().find(|other| !other.is_at(other.path())) {
            return replaced(repository.path());
        }
        let there = |folder: &Path, then: &Option<SettingsSource>| match (
            crate::config::settings_source(folder, &self.home),
            then,
        ) {
            (Some(Ok(now)), Some(then)) => now.continues(then),
            (None, None) => true,
            (Some(_), None) | (Some(Err(_)) | None, Some(_)) => false,
        };
        match self.above.iter().find(|(folder, source)| !there(folder, source)) {
            None => Ok(()),
            Some((folder, _)) => replaced(folder),
        }
    }

    /// Adds it to a helper's own variables.
    pub(super) fn tell(&self, helper: &mut Env) -> Result<(), LaunchError> {
        let check = serde_json::to_string(self).map_err(|e| LaunchError::Spawn {
            program: "launch environment".into(),
            source: io::Error::other(e),
        })?;
        helper.insert(FOLDER_ENV.into(), check);
        Ok(())
    }
}

/// For a helper, right before it starts the program: the check the daemon told it, if this is a launch's. A command the
/// daemon runs for a session has none.
pub fn check_told() -> Result<(), String> {
    let Ok(text) = std::env::var(FOLDER_ENV) else {
        return Ok(());
    };
    let check: FolderCheck = serde_json::from_str(&text).map_err(|e| format!("invalid {FOLDER_ENV}: {e}"))?;
    check.passes().map_err(|e| e.to_string())?;
    // Behind fnox, which may run elsewhere, the helper went to the folder by its path: it has to be in the same one.
    match check.repository.is_here() {
        Ok(true) => Ok(()),
        Ok(false) => Err(PlaceRefusal::Replaced {
            path: check.repository.path().into(),
        }
        .to_string()),
        Err(e) => Err(format!("can't look at the folder it starts in: {e}")),
    }
}

/// Takes the helpers' variable out of the program's environment.
pub fn forget(env: &mut Env) {
    env.remove(FOLDER_ENV);
}

/// Starts `command` in `folder`: `place`'s checkout, and then not at all when that's another folder by then, or the one
/// fnox runs in without a repository's files, whose helper goes on to the checkout and looks there ([`check_told`]).
#[allow(unsafe_code)]
pub(super) fn start_in<'a>(
    command: &'a mut tokio::process::Command,
    folder: &Path,
    place: &CheckoutPlace,
) -> &'a mut tokio::process::Command {
    command.current_dir(folder);
    if folder != place.checkout() {
        return command;
    }
    let repository = place.repository().clone();
    // SAFETY: the closure runs between fork and exec, after the change of folder, where only async-signal-safe calls are
    // allowed: `is_here` is one `stat` of a path short enough to need no memory, and neither error allocates.
    unsafe {
        command.pre_exec(move || match repository.is_here()? {
            true => Ok(()),
            false => Err(io::Error::from_raw_os_error(libc::ESTALE)),
        })
    }
}

/// Whether `error`, from a start, is [`start_in`]'s refusal.
pub(super) fn refused(error: &io::Error, folder: &Path) -> Option<PlaceRefusal> {
    (error.raw_os_error() == Some(libc::ESTALE)).then(|| PlaceRefusal::Replaced { path: folder.into() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::place::tests::Disk;

    #[test]
    fn every_path_has_to_lead_to_it() {
        let disk = Disk::new();
        let app = disk.repository("app");
        let link = disk.root.join("link");
        std::os::unix::fs::symlink(&app, &link).unwrap();
        let place = CheckoutPlace::at(&app).unwrap();
        let check = FolderCheck::of(&place, &WorkspaceTrust::nothing(), &disk.root)
            .unwrap()
            .also(link.clone());
        let mut env = Env::new();
        check.tell(&mut env).unwrap();
        assert_eq!(serde_json::from_str::<FolderCheck>(&env[FOLDER_ENV]).unwrap(), check);
        assert_eq!(check.passes(), Ok(()));
        let other = disk.repository("other");
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&other, &link).unwrap();
        assert_eq!(check.passes(), Err(PlaceRefusal::Replaced { path: link }));
    }

    #[test]
    fn its_settings_have_to_come_from_where_they_were_read() {
        let disk = Disk::new();
        let app = disk.repository("work/app");
        disk.commit(&app, "one");
        let worker = disk.worker(&app, "fix");
        let work = disk.root.join("work");
        let dotfiles = disk.repository("dotfiles");
        std::os::unix::fs::symlink(&dotfiles, work.join(".piton")).unwrap();
        let mut trust = WorkspaceTrust::nothing();
        let source = crate::config::settings_source(&work, &disk.root).unwrap().unwrap();
        trust.above = vec![(work, Some(source))];
        let check = || FolderCheck::of(&CheckoutPlace::at(&worker).unwrap(), &trust, &disk.root).unwrap();
        let first = check();
        assert_eq!(first.passes(), Ok(()));
        std::fs::rename(&dotfiles, disk.root.join("away")).unwrap();
        disk.repository("dotfiles");
        assert!(matches!(first.passes(), Err(PlaceRefusal::Replaced { .. })));
        std::fs::remove_dir_all(&dotfiles).unwrap();
        std::fs::rename(disk.root.join("away"), &dotfiles).unwrap();
        assert_eq!(first.passes(), Ok(()));
        std::fs::rename(&app, disk.root.join("away")).unwrap();
        disk.repository("work/app");
        assert_eq!(first.passes(), Err(PlaceRefusal::Replaced { path: app }));
    }

    #[tokio::test]
    async fn a_program_starts_only_in_its_folder() {
        let disk = Disk::new();
        let app = disk.repository("app");
        let place = CheckoutPlace::at(&app).unwrap();
        let start = || {
            let mut command = tokio::process::Command::new("/usr/bin/true");
            start_in(&mut command, place.checkout(), &place).spawn()
        };
        assert!(start().unwrap().wait().await.unwrap().success());
        std::fs::rename(&app, disk.root.join("away")).unwrap();
        disk.repository("app");
        let error = start().unwrap_err();
        assert_eq!(
            refused(&error, &app),
            Some(PlaceRefusal::Replaced { path: app.clone() })
        );
    }
}
