//! The commands a prompt box offers after a `/` (`commands.list`, `pi::commands`): a live session's from its pi, otherwise
//! those a session there would have, from a one-off lookup in the workspace's launch.

use std::sync::Arc;

use super::{Caller, Daemon, DraftTargetRequest, RouteError};
use crate::{
    chat::{ChatId, ChatSubject},
    launch::{self, LaunchError, SessionRuntime, package::PackageLoad},
    pi::commands::{self, CommandList, ListError},
    project::place::CheckoutPlace,
    session::{SessionCmd, SessionKey, ViewCommand},
};

/// Why `commands.list` has no list.
#[derive(Debug, thiserror::Error)]
pub enum CommandsError {
    #[error(transparent)]
    Route(#[from] RouteError),
    #[error(transparent)]
    List(#[from] ListError),
}

fn failed(message: impl ToString) -> ListError {
    ListError {
        message: message.to_string(),
    }
}

impl Daemon {
    /// The commands of session `key`: its pi's while it's live, else what it would have where it runs.
    pub async fn session_commands(&self, key: SessionKey) -> Result<CommandList, CommandsError> {
        let record = self.records.get(key).ok_or(RouteError::Unknown { key })?;
        if let Some(handle) = self.live_handle(key) {
            let (reply, answer) = tokio::sync::oneshot::channel();
            let command = SessionCmd::View {
                watcher: 0,
                command: ViewCommand::Commands,
                reply,
            };
            handle.tx.send(command).map_err(|_| failed("the session ended"))?;
            let data = answer
                .await
                .map_err(|_| failed("the session ended before answering"))?
                .map_err(failed)?;
            return Ok(CommandList::from_pi(&data).map_err(failed)?);
        }
        let list = self
            .list_commands(
                &self.record_place(&record).map_err(RouteError::from)?,
                record.runtime,
                |package| self.package_for(key, package),
            )
            .await?;
        Ok(list)
    }

    /// The commands of a new session's target, checked as a draft's is.
    pub async fn target_commands(
        &self,
        target: DraftTargetRequest,
        caller: Caller,
    ) -> Result<CommandList, CommandsError> {
        let (workspace, runtime) = self.lookup_workspace(target, caller)?;
        Ok(self.list_commands(&workspace, runtime, |package| package).await?)
    }

    /// The commands of a chat: its live session's, else what a session of it would have where it runs.
    pub async fn chat_commands(self: &Arc<Self>, id: ChatId) -> Result<CommandList, CommandsError> {
        let chat = self.lookup_chat(id)?;
        if let Some(key) = chat.session.filter(|key| self.live_handle(*key).is_some()) {
            return self.session_commands(key).await;
        }
        let (workspace, runtime) = self.chat_lookup_workspace(&chat.subject).await?;
        let list = self
            .list_commands(&workspace, runtime, |package| match &chat.subject {
                // As its sessions load it (`package_for`).
                ChatSubject::App => package.without_workflows(),
                ChatSubject::Project { .. } | ChatSubject::Parent { .. } | ChatSubject::Scope { .. } => package,
            })
            .await?;
        Ok(list)
    }

    /// The commands a session started in `workspace` in `runtime` would have; `package` picks the pi package's parts it
    /// loads.
    async fn list_commands(
        &self,
        workspace: &CheckoutPlace,
        runtime: SessionRuntime,
        package: impl FnOnce(PackageLoad) -> PackageLoad,
    ) -> Result<CommandList, ListError> {
        let launch = |e: LaunchError| failed(e);
        let lookup = self.lookup(workspace, runtime).await.map_err(launch)?;
        let package = package(launch::package_load(&lookup.config, &lookup.workspace).map_err(launch)?);
        let args = launch::command_line(
            &lookup.config,
            &launch::SessionArg::New(Default::default()),
            lookup.trust.pi_trusts(),
            &package,
        );
        let key = lookup.key(&args)?;
        if let Some(list) = self.commands.get(&key) {
            return Ok(list);
        }
        let path = lookup.workspace.path.display();
        let started = std::time::Instant::now();
        match commands::list(&lookup.run, &self.agent_tokens, &args, &key).await {
            Ok((list, mut files)) => {
                crate::log!(
                    "commands in {path}: {} in {}ms",
                    list.commands.len(),
                    started.elapsed().as_millis()
                );
                files.extend(commands::folders(
                    &lookup.agent_dir(),
                    &lookup.config.paths.home,
                    &lookup.workspace.checkout,
                ));
                // `[instructions] skills`, which the pi package adds.
                files.extend(lookup.launch_config.levels.iter().cloned());
                self.commands.put(key, files, &list);
                Ok(list)
            }
            Err(e) => {
                crate::log!("commands in {path} failed: {e}");
                Err(e)
            }
        }
    }
}
