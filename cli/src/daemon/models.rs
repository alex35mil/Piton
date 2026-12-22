//! The models a session not running yet can use, for the apps' model select (`models.list`): listed by pi's SDK in
//! the workspace's launch, as its sessions would run (`pi::models`), under the trust the user decided. A live session's
//! list is its pi's (`session.models` on the session).

use std::path::Path;

use super::Daemon;
use crate::{
    launch::{self, SessionRuntime, oneoff},
    pi::models::{self, ListError, ModelList},
};

impl super::SessionLaunch {
    /// Resolve against the very same workspace, extension flags, environment and trust as the main session.
    pub(super) async fn main_model(
        &self,
        tokens: &std::sync::Arc<crate::agent::Tokens>,
        pattern: &str,
    ) -> Result<models::ModelRef, launch::LaunchError> {
        let run = oneoff::Launch::new(&self.config, &self.prepared, &self.launch_config.levels);
        let args = launch::command_line(
            &self.config,
            &launch::SessionArg::New(Default::default()),
            self.trust.pi_trusts(),
            &self.package,
        );
        Ok(crate::pi::providers::main_model(
            &run,
            tokens,
            &self.workspace.path,
            self.trust.pi_trusts(),
            &args,
            pattern,
        )
        .await?)
    }
}

/// Why `models.list` has no list.
#[derive(Debug, thiserror::Error)]
pub enum ModelsError {
    #[error(transparent)]
    Route(#[from] super::RouteError),
    #[error(transparent)]
    List(#[from] ListError),
}

impl Daemon {
    /// A failed first prompt can leave pi running, but its current level isn't a launch default.
    /// Only a live conversation uses that pi's catalog and current selection.
    pub fn live_model_source(&self, key: crate::session::SessionKey) -> Option<crate::session::SessionHandle> {
        use crate::session::Lifecycle;
        match self.records.get(key)?.placement.lifecycle()? {
            Lifecycle::Live { .. } => self.session(key),
            Lifecycle::Creating { .. } | Lifecycle::Failed { .. } | Lifecycle::Stopped { .. } => None,
        }
    }

    /// The models for a session, with its project's profiles: a live session's are its pi's, with its current model
    /// and level as the default; otherwise a failed first run's project's, in its workspace when its worker exists
    /// (else the project's). A live chat's says what the chat's default is now too. Profiles that can't be read leave the list without them: the session's own models don't
    /// depend on them.
    pub async fn session_models(&self, key: crate::session::SessionKey) -> Result<ModelList, ModelsError> {
        let record = self.records.get(key).ok_or(super::RouteError::Unknown { key })?;
        let mut list = match self.live_model_source(key) {
            Some(handle) => {
                let mut list = Self::live_models(&handle).await?;
                list.chat_default = self.session_chat_default(&record).await;
                list
            }
            None => self.list_models(&record.models_workspace(), record.runtime).await?,
        };
        match self.session_defaults(&record.project) {
            Ok(defaults) => list.profiles = defaults.profiles,
            Err(e) => crate::log!("session {key}: its project's profiles can't be read: {e}"),
        }
        Ok(list)
    }

    /// A live session's pi's models (`get_available_models`), as the session's view lists them.
    async fn live_models(handle: &crate::session::SessionHandle) -> Result<ModelList, ListError> {
        let failed = |message: String| ListError::Failed { message };
        let (reply, answer) = tokio::sync::oneshot::channel();
        let command = crate::session::SessionCmd::View {
            watcher: 0,
            command: crate::session::ViewCommand::Models,
            reply,
        };
        handle
            .tx
            .send(command)
            .map_err(|_| failed("the session ended".into()))?;
        let value = answer
            .await
            .map_err(|_| failed("the session ended before answering".into()))?
            .map_err(failed)?;
        serde_json::from_value(value).map_err(|e| failed(e.to_string()))
    }

    /// The models for a new session's target, checked as a draft's is.
    pub async fn target_models(
        &self,
        target: super::DraftTargetRequest,
        caller: super::Caller,
    ) -> Result<ModelList, ModelsError> {
        let (workspace, runtime) = self.models_workspace(target, caller)?;
        let source = crate::launch::resolve_workspace(&workspace)
            .map_err(|e| super::RouteError::Project { message: e.to_string() })?;
        let mut list = self.list_models(&workspace, runtime).await?;
        list.profiles = self.session_defaults(source.source())?.profiles;
        Ok(list)
    }

    /// The models a session in `workspace` in `runtime` can use, and what it starts with.
    pub async fn list_models(&self, workspace: &Path, runtime: SessionRuntime) -> Result<ModelList, ListError> {
        let failed = |e: launch::LaunchError| ListError::Failed { message: e.to_string() };
        let config = self.config();
        match runtime {
            SessionRuntime::Sandbox => launch::check_workspace_links(workspace).map_err(failed)?,
            SessionRuntime::Host => {}
        }
        let workspace = launch::resolve_workspace(workspace).map_err(failed)?;
        let state = self.trust_state(&workspace).map_err(failed)?;
        let launch_config = launch::resolve_config(&config, &workspace, &state.filter()).map_err(failed)?;
        let prepared = launch::prepare(
            &config,
            &self.integrations,
            &launch_config,
            &self.base_env,
            &workspace.path,
            runtime,
        )
        .await
        .map_err(failed)?;
        let run = oneoff::Launch::new(&config, &prepared, &launch_config.levels);
        let package = launch::package_load(&config, &workspace).map_err(failed)?;
        let args = launch::command_line(
            &config,
            &launch::SessionArg::New(Default::default()),
            state.pi_trusts(),
            &package,
        );
        let pi_program = &args[0];
        let key = models::Key {
            package: crate::pi::providers::package(pi_program, run.env())?,
            workspace: workspace.path.clone(),
            runtime,
            project_trusted: state.pi_trusts(),
            launch: models::launch_digest(run.env(), &args),
        };
        let agent_dir = launch::sandbox::agent_dir(
            run.env()
                .get("PI_CODING_AGENT_DIR")
                .filter(|v| !v.is_empty())
                .map(String::as_str),
            &config.paths.home,
            &workspace.path,
        );
        let watched = models::watched(&agent_dir, &workspace.checkout);
        if let Some(list) = self.models.get(&key, &watched) {
            return Ok(list);
        }
        let started = std::time::Instant::now();
        let list = models::list(&run, &self.agent_tokens, &args, &key).await;
        match &list {
            Ok(list) => {
                crate::log!(
                    "models in {}: {} in {}ms",
                    workspace.path.display(),
                    list.models.len(),
                    started.elapsed().as_millis()
                );
                self.models.put(key, &watched, list);
            }
            Err(e) => crate::log!("models in {} failed: {e}", workspace.path.display()),
        }
        list
    }
}
