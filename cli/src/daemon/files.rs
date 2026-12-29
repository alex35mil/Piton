//! The checkout whose files a prompt box offers after an `@` (`files.list`, `project::files`): the one its session runs in or
//! will run in.

use std::{path::PathBuf, sync::Arc};

use super::{Caller, Daemon, DraftTargetRequest, RouteError};
use crate::{
    apps::PromptPlace,
    chat::ChatId,
    project::files::ListedCheckout,
    relations::TrackerItem,
    session::{DraftTarget, NewCheckout, SessionKey},
};

impl Daemon {
    pub async fn prompt_checkout(self: &Arc<Self>, place: PromptPlace) -> Result<ListedCheckout, RouteError> {
        match place {
            PromptPlace::Session { session } => self.session_checkout(session),
            PromptPlace::Chat { chat } => self.chat_checkout(chat).await,
            PromptPlace::Target { target } => self.target_checkout(target),
        }
    }

    fn session_checkout(&self, key: SessionKey) -> Result<ListedCheckout, RouteError> {
        if let Some(handle) = self.live_handle(key) {
            return Ok(ListedCheckout::Existing(handle.snapshot().workspace));
        }
        let record = self.records.get(key).ok_or(RouteError::Unknown { key })?;
        Ok(match record.workspace() {
            Some(workspace) => ListedCheckout::Existing(workspace),
            None => self.new_worker(record.project, record.item.as_ref()),
        })
    }

    async fn chat_checkout(self: &Arc<Self>, id: ChatId) -> Result<ListedCheckout, RouteError> {
        let chat = self.lookup_chat(id)?;
        if let Some(key) = chat.session.filter(|key| self.live_handle(*key).is_some()) {
            return self.session_checkout(key);
        }
        let (project, checkout, _, item) =
            self.chat_placement(&chat.scope)
                .await
                .map_err(|e| RouteError::WrongState {
                    state: "chat",
                    message: e.to_string(),
                })?;
        self.checkout(project, checkout, item.as_ref())
    }

    fn target_checkout(&self, target: DraftTargetRequest) -> Result<ListedCheckout, RouteError> {
        match self.draft_target(target, Caller::Apps)? {
            DraftTarget::NewSession {
                project,
                checkout,
                item,
                ..
            } => self.checkout(project, checkout, item.as_ref()),
            DraftTarget::Session { session } => self.session_checkout(session),
        }
    }

    fn checkout(
        &self,
        project: PathBuf,
        checkout: NewCheckout,
        item: Option<&TrackerItem>,
    ) -> Result<ListedCheckout, RouteError> {
        Ok(match checkout {
            NewCheckout::Source => ListedCheckout::Existing(project),
            NewCheckout::Worker { name } => match crate::project::workers_dir(&project) {
                Some(dir) => ListedCheckout::Existing(dir.join(name)),
                None => {
                    return Err(RouteError::Project {
                        message: format!("{} has no workers", project.display()),
                    });
                }
            },
            NewCheckout::NewWorker => self.new_worker(project, item),
        })
    }

    /// A worker made for `item` now: its work's base, as `create_worker` finds it.
    fn new_worker(&self, source: PathBuf, item: Option<&TrackerItem>) -> ListedCheckout {
        let base = item
            .and_then(|item| self.work_base(&source, &item.id))
            .map(|base| base.into_branch());
        ListedCheckout::NewWorker { source, base }
    }
}
