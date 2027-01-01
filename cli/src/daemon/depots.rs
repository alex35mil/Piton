//! The depots the daemon talks to projects' remotes from (`project/depot`): where each one is, opening it with the login the
//! user's Git has, and remembering a project's address as soon as the project is known.

use std::path::{Path, PathBuf};

use super::{Daemon, workers::blocking};
use crate::{
    config::KeptGrants,
    launch::{
        LaunchError,
        git::{CheckoutGit, policy_before_tools},
        sandbox::Access,
    },
    project::{
        WorkerRefusal,
        depot::{Depot, DepotRefusal, Login, Operation, Origin, is_remembered, surely_no_remote},
        identity::ProjectId,
        place::{CheckoutPlace, PlaceRefusal},
        update::GitRunner,
    },
    trust::WorkspaceTrust,
};

/// The folder of the depots in the daemon's state folder, by project number.
const FOLDER: &str = "git";

/// A project's depot, and what it signs in with.
pub(super) struct OpenDepot {
    pub depot: Depot,
    pub login: Login,
}

fn unsandboxed(checkout: &Path, error: LaunchError) -> WorkerRefusal {
    WorkerRefusal::InvalidConfiguration {
        message: format!("can't sandbox Git for {}: {error}", checkout.display()),
    }
}

/// The folder of `project`'s depot in the state folder `state`.
pub fn folder(state: &Path, project: ProjectId) -> PathBuf {
    state.join(FOLDER).join(project.to_string())
}

/// The source of `place`, looked at again, while it's still the repository `place` was found with.
fn source_now(place: &CheckoutPlace) -> Result<CheckoutPlace, PlaceRefusal> {
    CheckoutPlace::kept_source(place.source())?.still(place.source_repository()?)
}

impl Daemon {
    /// Opens the depot of the project whose repository `place` was found with, before anything of the project runs: another
    /// one that's there by now has its own. The caller holds the source's lock.
    pub(super) async fn open_depot(&self, place: &CheckoutPlace) -> Result<OpenDepot, WorkerRefusal> {
        let failed = |message: String| WorkerRefusal::Failed { message };
        let source = source_now(place)?;
        let project = self
            .project_of(&source)?
            .project
            .ok_or_else(|| failed(format!("{} is no project's", source.source().display())))?;
        let config = self.config();
        let writable = self.agents_may_write(&source)?;
        let (home, user) = (folder(&config.state_dir(), project), config.paths.home.clone());
        let env = self.base_env.clone();
        blocking(move || {
            let mut depot = Origin {
                source: source.repository(),
                home: &home,
                env: &env,
                writable: &writable,
            }
            .open()?;
            let login = depot.login(&user, &writable, Operation::Fetch)?;
            Ok(OpenDepot { depot, login })
        })
        .await
    }

    /// What agents in the project whose source is at `source` may write: by a launch's sandbox there, resolved now, and in
    /// every worker. By the user's answer for the very repository `source` was found with. Refused when that can't be read:
    /// as if nothing was granted, a file agents may write would count as the user's.
    fn agents_may_write(
        &self,
        source: &CheckoutPlace,
    ) -> Result<impl Fn(&Path) -> bool + Send + 'static + use<>, WorkerRefusal> {
        let workspace = source.workspace();
        let trust = self.place_files_trust(source).map_err(|e| WorkerRefusal::Failed {
            message: format!("can't tell what agents may write in {}: {e}", source.source().display()),
        })?;
        let filter = trust.filter();
        let policy = policy_before_tools(&self.config(), &self.base_env, &workspace, &filter)
            .map_err(|e| unsandboxed(&workspace.checkout, e))?;
        let workers = crate::project::workers_dir(source.source());
        Ok(move |file: &Path| {
            let worker = workers.as_ref().is_some_and(|workers| file.starts_with(workers));
            worker || policy.decide(file, Access::Write).allowed
        })
    }

    /// Git for a checkout of the project (a new worker, or the source after shipping), in the sandbox a launch there gets,
    /// with the source's trust decision, and `opened`'s login closed to it. With what of its settings that decision keeps.
    pub(super) async fn checkout_git(
        &self,
        place: &CheckoutPlace,
        opened: OpenDepot,
    ) -> Result<(CheckoutGit, Depot, KeptGrants), WorkerRefusal> {
        let workspace = &place.workspace();
        // One look for both sandboxes. Without one nothing is granted, which is the stricter answer here.
        let trust = self.source_trust(place);
        let filter = trust.as_ref().map_or_else(KeptGrants::none, WorkspaceTrust::filter);
        let (tools, base, config) = (&self.integrations, &self.base_env, self.config());
        let refused = |e| unsandboxed(&workspace.checkout, e);
        // Whether a login is in reach there, before the project's tools run, and after: they may have opened more.
        let before =
            CheckoutGit::before_tools(&config, base, workspace, trust.clone(), &opened.login).map_err(refused)?;
        let opened = blocking(move || {
            before.check_login(&opened.login).map_err(DepotRefusal::from)?;
            // A helper may have waited for the user. The project's tools run next.
            before.stands().map_err(|message| WorkerRefusal::Failed { message })?;
            Ok(opened)
        })
        .await?;
        place.confirm()?;
        let git = CheckoutGit::for_workspace(&config, tools, base, workspace, trust, &opened.login)
            .await
            .map_err(refused)?;
        blocking(move || {
            opened.depot.check_closed(&opened.login, &|file| git.writable(file))?;
            git.check_login(&opened.login).map_err(DepotRefusal::from)?;
            Ok((git, opened.depot, filter))
        })
        .await
    }

    /// Remembers the address of the project whose repository `place` was found with, before an agent works there. One that's
    /// remembered already stays: another one is refused when it's used ([`Daemon::open_depot`]). When Git may be an
    /// agent's, or that can't be told, nothing runs and nothing is remembered, and what comes next goes on. Blocking: Git.
    pub(super) fn remember_address(&self, place: &CheckoutPlace) {
        let source = place.source();
        let project = match self.project_of(place).map(|found| found.project) {
            Ok(Some(project)) => project,
            // The Assistant's folder.
            Ok(None) => return,
            Err(e) => return crate::log!("{}: can't remember its remote's address: {e}", source.display()),
        };
        let home = folder(&self.config().state_dir(), project);
        // Every launch comes here: what follows takes longer than the rest of it.
        if is_remembered(&home) || surely_no_remote(source) {
            return;
        }
        let looked = source_now(place).map_err(WorkerRefusal::from);
        let (looked, writable) = match looked.and_then(|looked| Ok((looked.clone(), self.agents_may_write(&looked)?))) {
            Ok(found) => found,
            Err(e) => return crate::log!("{}: can't remember its remote's address: {e}", source.display()),
        };
        let origin = Origin {
            source: looked.repository(),
            home: &home,
            env: &self.base_env,
            writable: &writable,
        };
        match origin.addresses() {
            Ok(_) | Err(DepotRefusal::NoOrigin { .. }) => {}
            Err(
                e @ (DepotRefusal::Address(_)
                | DepotRefusal::Settings(_)
                | DepotRefusal::Setup(_)
                | DepotRefusal::WritableSettings { .. }
                | DepotRefusal::WritableProgram { .. }
                | DepotRefusal::StandIn { .. }
                | DepotRefusal::Changed { .. }
                | DepotRefusal::Redirected { .. }
                | DepotRefusal::Submodule { .. }
                | DepotRefusal::Reachable(_)
                | DepotRefusal::Place(_)
                | DepotRefusal::Failed { .. }),
            ) => crate::log!("{}: can't remember its remote's address: {e}", source.display()),
        }
    }
}
