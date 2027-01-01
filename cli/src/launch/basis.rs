//! What a program's start was decided from: the place, whose settings and answers count there, and fnox's files. Deciding
//! takes a while, and so does what comes after it (environment tools, a model's name, secrets). So pi, a
//! one-off run, an environment tool on the host, and fnox for a secret are started only by [`Fresh::start`], and only a new
//! look makes a [`Fresh`] ([`Basis::look`]). Fnox for the token of a server the user agreed to is for no checkout
//! (`Proxy::get_own`).
//!
//! A [`Fresh`] is used up by its start and isn't `Send`: a task that would hold one over an `await` doesn't compile.

use std::{marker::PhantomData, path::Path, sync::Arc};

use tokio::process::{Child, Command};

use super::{
    LaunchError,
    fnox::Proxy,
    folder_check::{self, FolderCheck},
};
use crate::{
    project::{
        place::{CheckoutPlace, PlaceRefusal},
        repository::Repository,
    },
    trust::WorkspaceTrust,
};

pub struct Basis {
    place: CheckoutPlace,
    folder: FolderCheck,
    trust: WorkspaceTrust,
    /// fnox, when the program starts behind it.
    proxy: Option<Proxy>,
}

impl std::fmt::Debug for Basis {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Basis({})", self.place.checkout().display())
    }
}

fn stays(repository: &Repository) -> Result<(), PlaceRefusal> {
    match repository.folder_is_at(repository.path()) {
        true => Ok(()),
        false => Err(PlaceRefusal::Replaced {
            path: repository.path().into(),
        }),
    }
}

/// That a [`Basis`] held a moment ago.
#[derive(Debug)]
#[must_use]
pub struct Fresh {
    basis: Arc<Basis>,
    moment: PhantomData<*const ()>,
}

impl Basis {
    /// A start in `place` under `trust`, which was read for it, with what its helper compares.
    pub fn of(place: &CheckoutPlace, trust: &WorkspaceTrust, folder: FolderCheck, proxy: Option<Proxy>) -> Arc<Self> {
        Arc::new(Self {
            place: place.clone(),
            folder,
            trust: trust.clone(),
            proxy,
        })
    }

    /// What its helper compares as its last step.
    pub fn folder(&self) -> &FolderCheck {
        &self.folder
    }

    pub fn proxy(&self) -> Option<&Proxy> {
        self.proxy.as_ref()
    }

    /// Looks again at all of it.
    pub async fn look(self: &Arc<Self>) -> Result<Fresh, LaunchError> {
        if let Some(proxy) = &self.proxy {
            proxy.check_files().await?;
        }
        self.may_start()?;
        Ok(Fresh {
            basis: self.clone(),
            moment: PhantomData,
        })
    }

    /// What the environment tools run for, before fnox is known: a start in `place` under `trust`.
    pub fn before_fnox(place: &CheckoutPlace, trust: &WorkspaceTrust, home: &Path) -> Result<Arc<Self>, LaunchError> {
        Ok(Self::of(place, trust, FolderCheck::of(place, trust, home)?, None))
    }

    /// For a session that runs: whether its checkout is still the folder it was launched in.
    pub fn checkout_stays(&self) -> Result<(), PlaceRefusal> {
        stays(self.place.repository())
    }

    /// The same, with its source: where "this project" saves.
    pub fn folders_stay(&self) -> Result<(), PlaceRefusal> {
        self.checkout_stays()?;
        stays(self.place.source_repository()?)
    }

    /// Whether a program may start, or go on once it loaded: [`Basis::stands`], and nothing for pi to load came to a place
    /// where there was nothing to ask about.
    pub fn may_start(&self) -> Result<(), LaunchError> {
        self.stands()?;
        match self.trust.gained() {
            false => Ok(()),
            true => Err(LaunchError::NotAsked {
                path: self.place.source().into(),
            }),
        }
    }

    /// Whether the repositories are where they were, and the user's answers what they were: for what starts no pi. fnox's
    /// files are left to [`Basis::look`]: reading them runs fnox.
    pub fn stands(&self) -> Result<(), LaunchError> {
        self.place.confirm()?;
        self.folder.passes()?;
        match self.trust.stands().map_err(LaunchError::State)? {
            true => Ok(()),
            false => Err(LaunchError::AnswerChanged {
                path: self.place.source().into(),
            }),
        }
    }
}

impl Fresh {
    pub fn basis(&self) -> &Arc<Basis> {
        &self.basis
    }

    /// Starts `command` in `folder`, the checkout or the one fnox runs in.
    pub fn start(self, command: &mut Command, folder: &Path) -> Result<Child, LaunchError> {
        let program = command.as_std().get_program().to_string_lossy().into_owned();
        // What was prepared since took a moment.
        self.basis.may_start()?;
        let place = &self.basis.place;
        folder_check::start_in(command, folder, place)
            .spawn()
            .map_err(|source| match folder_check::refused(&source, place.checkout()) {
                Some(refusal) => LaunchError::Place(refusal),
                None => LaunchError::Spawn { program, source },
            })
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::project::place::tests::Disk;

    /// A start in the checkout at `app` with nothing to trust.
    pub fn basis(app: &Path, proxy: Option<Proxy>) -> Arc<Basis> {
        let (place, trust) = (CheckoutPlace::at(app).unwrap(), WorkspaceTrust::nothing());
        let folder = FolderCheck::of(&place, &trust, Path::new("/h")).unwrap();
        Basis::of(&place, &trust, folder, proxy)
    }

    /// The user takes back what they trust while the program is prepared, or while fnox reads its secrets.
    #[tokio::test]
    async fn a_start_needs_the_answer_it_was_decided_by() {
        use crate::{state::TrustAnswer, trust::tests::OneAnswer};
        let disk = Disk::new();
        let app = disk.repository("app");
        std::fs::create_dir(app.join(".pi")).unwrap();
        std::fs::write(app.join(".pi/settings.json"), "{}").unwrap();
        let place = CheckoutPlace::at(&app).unwrap();
        let answers = Arc::new(OneAnswer::default());
        let trust = answers.trust(&app);
        let folder = FolderCheck::of(&place, &trust, Path::new("/h")).unwrap();
        let basis = Basis::of(&place, &trust, folder, None);
        let tokens = Arc::new(crate::agent::Tokens::default());
        let run = tokens.issue_run(basis.clone()).unwrap();
        let fresh = basis.look().await.unwrap();
        // As it's told for a clone Piton doesn't know: another decision than the one it was made from.
        answers.set(TrustAnswer::UnknownClone);
        let started = fresh.start(&mut Command::new("/usr/bin/true"), &app);
        assert!(matches!(started, Err(LaunchError::AnswerChanged { .. })), "{started:?}");
        assert!(matches!(basis.look().await, Err(LaunchError::AnswerChanged { .. })));
        assert!(!tokens.run_launched(run.run, None), "its helper doesn't start it");
        answers.set(TrustAnswer::Never);
        assert!(basis.look().await.is_ok());
    }

    /// What pi would load comes to the checkout while the start is prepared. Nobody was asked about it only where there was
    /// nothing before; a yes or a no covers it.
    #[tokio::test]
    async fn a_start_ends_when_there_is_something_to_ask_about() {
        use crate::{
            state::{Decision, TrustAnswer, TrustRecord},
            trust::tests::OneAnswer,
        };
        let given = |decision| {
            TrustAnswer::Given(TrustRecord {
                decision,
                grants: Default::default(),
                decided_at: 1,
            })
        };
        for (answer, starts) in [
            (TrustAnswer::Never, false),
            (given(Decision::Trusted), true),
            (given(Decision::Declined), true),
        ] {
            let disk = Disk::new();
            let app = disk.repository("app");
            let place = CheckoutPlace::at(&app).unwrap();
            let answers = Arc::new(OneAnswer::default());
            answers.set(answer.clone());
            let trust = answers.trust(&app);
            let folder = FolderCheck::of(&place, &trust, Path::new("/h")).unwrap();
            let basis = Basis::of(&place, &trust, folder, None);
            let fresh = basis.look().await.unwrap();
            std::fs::create_dir_all(app.join(".pi/extensions")).unwrap();
            assert!(basis.stands().is_ok(), "{answer:?}: the answer is the same");
            let started = fresh.start(&mut Command::new("/usr/bin/true"), &app);
            match starts {
                true => assert!(started.unwrap().wait().await.unwrap().success(), "{answer:?}"),
                false => assert!(matches!(started, Err(LaunchError::NotAsked { .. })), "{started:?}"),
            }
            assert_eq!(basis.look().await.is_ok(), starts, "{answer:?}");
        }
    }

    /// Work in a running session's checkout leaves it that session's, a new Git folder included. Another folder isn't.
    #[test]
    fn a_running_sessions_checkout_is_its_folder() {
        let disk = Disk::new();
        let app = disk.repository("app");
        let basis = basis(&app, None);
        disk.commit(&app, "one");
        std::fs::remove_dir_all(app.join(".git")).unwrap();
        disk.repository("app");
        assert_eq!(basis.folders_stay(), Ok(()));
        std::fs::rename(&app, disk.root.join("away")).unwrap();
        assert!(basis.checkout_stays().is_err());
        disk.repository("app");
        assert!(basis.folders_stay().is_err());
    }

    /// Between the look and the start, too.
    #[tokio::test]
    async fn a_look_gives_no_start_in_what_came_after_it() {
        let disk = Disk::new();
        let app = disk.repository("app");
        let start = |fresh: Fresh| fresh.start(&mut Command::new("/usr/bin/true"), &app);
        let basis = basis(&app, None);
        assert!(
            start(basis.look().await.unwrap())
                .unwrap()
                .wait()
                .await
                .unwrap()
                .success()
        );
        let fresh = basis.look().await.unwrap();
        std::fs::rename(&app, disk.root.join("away")).unwrap();
        disk.repository("app");
        assert!(matches!(start(fresh), Err(LaunchError::Place(_))));
        assert!(matches!(basis.look().await, Err(LaunchError::Place(_))));
    }
}
