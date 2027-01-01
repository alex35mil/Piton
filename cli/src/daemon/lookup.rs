//! A workspace's launch prepared for a one-off lookup with pi's SDK (`pi::lookup`): what a session there would launch with,
//! under the trust the user decided, never asking a question.

use std::sync::Arc;

use super::Daemon;
use crate::{
    config::{DaemonConfig, LaunchConfig},
    launch::{self, LaunchError, Prepared, SessionRuntime, oneoff},
    pi::lookup::{self, Key, ScriptError},
    project::{Workspace, place::CheckoutPlace},
    trust::WorkspaceTrust,
};

pub(super) struct Lookup {
    pub config: Arc<DaemonConfig>,
    pub workspace: Workspace,
    pub launch_config: LaunchConfig,
    pub trust: WorkspaceTrust,
    pub run: oneoff::Launch,
    prepared: Prepared,
    runtime: SessionRuntime,
}

impl Daemon {
    pub(super) async fn lookup(&self, place: &CheckoutPlace, runtime: SessionRuntime) -> Result<Lookup, LaunchError> {
        let config = self.config();
        match runtime {
            SessionRuntime::Sandbox => launch::check_workspace_links(place.checkout())?,
            SessionRuntime::Host => {}
        }
        let workspace = place.workspace();
        let trust = self.place_trust(place)?;
        let launch_config = launch::resolve_config(&config, &workspace, &trust.filter())?;
        let prepared = launch::prepare(
            &config,
            &self.integrations,
            &launch_config,
            &self.base_env,
            &workspace.path,
            runtime,
            &launch::basis::Basis::before_fnox(place, &trust, &config.paths.home)?,
        )
        .await?;
        Ok(Lookup {
            run: oneoff::Launch::new(place, &trust, &config, &prepared, &launch_config.mcp_hosts)?,
            config,
            workspace,
            launch_config,
            trust,
            prepared,
            runtime,
        })
    }
}

impl Lookup {
    /// What the answer for a session started with `args` (pi and its arguments) is kept under.
    pub fn key(&self, args: &[String]) -> Result<Key, ScriptError> {
        Ok(Key {
            package: lookup::package(&args[0], self.run.env())?,
            workspace: self.workspace.path.clone(),
            runtime: self.runtime,
            project_trusted: self.trust.pi_trusts(),
            launch: lookup::launch_digest(&self.prepared.repeatable_env(), args),
        })
    }

    /// pi's agent directory in this launch.
    pub fn agent_dir(&self) -> std::path::PathBuf {
        launch::sandbox::agent_dir(
            self.run
                .env()
                .get("PI_CODING_AGENT_DIR")
                .filter(|v| !v.is_empty())
                .map(String::as_str),
            &self.config.paths.home,
            &self.workspace.path,
        )
    }
}
