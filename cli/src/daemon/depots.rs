//! The depots the daemon talks to projects' remotes from (`project/depot`): where each one is, opening it with the login the
//! user's Git has, and remembering a project's address as soon as the project is known.

use std::path::{Path, PathBuf};

use super::{Daemon, workers::blocking};
use crate::{
    launch::{
        LaunchError,
        git::{CheckoutGit, policy_before_tools},
        sandbox::Access,
    },
    project::{
        WorkerRefusal,
        depot::{Depot, DepotRefusal, Login, Operation, Origin, is_remembered, surely_no_remote},
        identity::ProjectId,
        place::CheckoutPlace,
    },
    session::lock,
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

impl Daemon {
    /// Opens the depot of the project whose source is at `place`, before anything of the project runs. The caller holds the
    /// source's lock.
    pub(super) async fn open_depot(&self, place: &CheckoutPlace) -> Result<OpenDepot, WorkerRefusal> {
        let failed = |message: String| WorkerRefusal::Failed { message };
        let source = CheckoutPlace::kept_source(place.source())?;
        let project = lock(&self.state)
            .project_at(source.source())
            .map_err(|e| failed(e.to_string()))?
            .ok_or_else(|| failed(format!("{} is no project's", source.source().display())))?;
        let config = self.config();
        let writable = self.agents_may_write(&source)?;
        let (home, user) = (folder(&config.state_dir(), project.id), config.paths.home.clone());
        let env = self.base_env.clone();
        blocking(move || {
            let mut depot = Origin {
                source: source.source(),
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
    /// every worker.
    fn agents_may_write(
        &self,
        source: &CheckoutPlace,
    ) -> Result<impl Fn(&Path) -> bool + Send + 'static + use<>, WorkerRefusal> {
        let workspace = source.workspace();
        let filter = self.source_filter(source.source());
        let policy = policy_before_tools(&self.config(), &self.base_env, &workspace, &filter)
            .map_err(|e| unsandboxed(&workspace.checkout, e))?;
        let workers = crate::project::workers_dir(source.source());
        Ok(move |file: &Path| {
            let worker = workers.as_ref().is_some_and(|workers| file.starts_with(workers));
            worker || policy.decide(file, Access::Write).allowed
        })
    }

    /// Git for a checkout of the project (a new worker, or the source after shipping), in the sandbox a launch there gets,
    /// with the source's trust decision, and `opened`'s login closed to it.
    pub(super) async fn checkout_git(
        &self,
        place: &CheckoutPlace,
        opened: OpenDepot,
    ) -> Result<(CheckoutGit, Depot), WorkerRefusal> {
        let workspace = &place.workspace();
        let filter = self.source_filter(workspace.source());
        let (tools, base, config) = (&self.integrations, &self.base_env, self.config());
        let refused = |e| unsandboxed(&workspace.checkout, e);
        // Whether a login is in reach there, before the project's tools run, and after: they may have opened more.
        let before = CheckoutGit::before_tools(&config, base, workspace, &filter, &opened.login).map_err(refused)?;
        let opened = blocking(move || {
            before.check_login(&opened.login).map_err(DepotRefusal::from)?;
            Ok(opened)
        })
        .await?;
        let git = CheckoutGit::for_workspace(&config, tools, base, workspace, &filter, &opened.login)
            .await
            .map_err(refused)?;
        blocking(move || {
            opened.depot.check_closed(&opened.login, &|file| git.writable(file))?;
            git.check_login(&opened.login).map_err(DepotRefusal::from)?;
            Ok((git, opened.depot))
        })
        .await
    }

    /// Remembers the address of the project at `source`, before an agent works there. One that's remembered already stays:
    /// another one is refused when it's used ([`Daemon::open_depot`]). When Git may be an agent's, or that can't be told,
    /// nothing runs and nothing is remembered, and what comes next goes on. Blocking: Git.
    pub(super) fn remember_address(&self, source: &Path) {
        let project = match lock(&self.state).project_at(source) {
            Ok(Some(project)) => project,
            // The Assistant's folder.
            Ok(None) => return,
            Err(e) => return crate::log!("{}: can't remember its remote's address: {e}", source.display()),
        };
        let home = folder(&self.config().state_dir(), project.id);
        // Every launch comes here: what follows takes longer than the rest of it.
        if is_remembered(&home) || surely_no_remote(source) {
            return;
        }
        let place = CheckoutPlace::kept_source(source).map_err(WorkerRefusal::from);
        let writable = match place.and_then(|place| self.agents_may_write(&place)) {
            Ok(writable) => writable,
            Err(e) => return crate::log!("{}: can't remember its remote's address: {e}", source.display()),
        };
        let origin = Origin {
            source,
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
                | DepotRefusal::Failed { .. }),
            ) => crate::log!("{}: can't remember its remote's address: {e}", source.display()),
        }
    }
}
