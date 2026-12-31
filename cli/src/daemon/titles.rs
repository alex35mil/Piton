//! A session's title and its new worker's name, for the creation route: the title from the first prompt with the selected title model,
//! run in the workspace's launch as its sessions run (`pi::title`); the worker's name by the one rule
//! (`project::name`).

use std::path::Path;

use super::Daemon;
use crate::{
    launch::SessionRuntime,
    pi::title::{self, Title, TitleError},
    project::{
        name::{self, NameError, Naming, Slug},
        place::CheckoutPlace,
    },
};

impl Daemon {
    /// The title for `prompt`, from a one-off pi run in `workspace`'s launch in `runtime`: what the session it names will
    /// launch with, under the trust the user decided (never a new question).
    pub async fn title(
        &self,
        workspace: &CheckoutPlace,
        runtime: SessionRuntime,
        prompt: &str,
        pattern: Option<&str>,
    ) -> Result<Title, TitleError> {
        let config = self.config();
        let workspace_text = workspace.checkout().display().to_string();
        let trust = |workspace: &crate::project::Workspace| self.trust_state(workspace);
        let context = title::Context {
            config: &config,
            integrations: &self.integrations,
            base_env: &self.base_env,
            tokens: &self.agent_tokens,
            providers: &self.providers,
        };
        let started = std::time::Instant::now();
        let result = title::for_workspace(&context, workspace, runtime, &trust, prompt, pattern).await;
        match &result {
            Ok(_) => crate::log!("title in {workspace_text}: {}ms", started.elapsed().as_millis()),
            Err(e) => crate::log!("title in {workspace_text} failed: {e}"),
        }
        result
    }

    /// The name of a new worker of `source` for `naming`: its slug, made unique among `source`'s workers, those whose
    /// files are still being removed included.
    pub fn new_worker_name(&self, source: &Path, naming: &Naming<'_>) -> Result<Slug, NameError> {
        let slug = naming.slug()?;
        Ok(match crate::project::workers_dir(source) {
            Some(dir) => name::unique_in(&dir, &slug, |name| self.name_in_deletion(source, name).is_some()),
            None => slug,
        })
    }
}
