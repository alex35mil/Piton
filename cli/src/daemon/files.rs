//! The checkout whose files a prompt box offers after an `@` (`files.list`, `project::files`): the one its session runs in or
//! will run in.

use std::{path::PathBuf, sync::Arc};

use super::{Caller, Daemon, DraftTargetRequest, RouteError, drafts::CheckedTarget};
use crate::{
    apps::PromptPlace,
    chat::ChatId,
    project::{files::ListedCheckout, identity::ProjectId},
    relations::TrackerItem,
    session::{NewCheckout, SessionKey},
};

impl Daemon {
    pub async fn prompt_checkout(self: &Arc<Self>, place: PromptPlace) -> Result<ListedCheckout, RouteError> {
        match place {
            PromptPlace::Session { session } => self.session_checkout(session),
            PromptPlace::Chat { chat } => self.chat_checkout(chat).await,
            PromptPlace::Target { target } => self.target_checkout(*target),
        }
    }

    fn session_checkout(&self, key: SessionKey) -> Result<ListedCheckout, RouteError> {
        let record = self.records.get(key).ok_or(RouteError::Unknown { key })?;
        let place = self.record_place(&record)?;
        Ok(match record.workspace() {
            Some(_) => ListedCheckout::Existing(place.checkout().to_path_buf()),
            None => self.new_worker(place.source().to_path_buf(), record.item.as_ref()),
        })
    }

    async fn chat_checkout(self: &Arc<Self>, id: ChatId) -> Result<ListedCheckout, RouteError> {
        let chat = self.lookup_chat(id)?;
        if let Some(key) = chat.session.filter(|key| self.live_handle(*key).is_some()) {
            return self.session_checkout(key);
        }
        let (source, checkout, _, item) =
            self.chat_placement(&chat.subject)
                .await
                .map_err(|e| RouteError::WrongState {
                    state: "chat",
                    message: e.to_string(),
                })?;
        let its = self.project_of(&source)?.project;
        self.checkout(source.source().to_path_buf(), its, checkout, item.as_ref())
    }

    fn target_checkout(&self, target: DraftTargetRequest) -> Result<ListedCheckout, RouteError> {
        match self.checked_target(target, Caller::Apps)? {
            CheckedTarget::NewSession(new) => {
                let source = new.place.source().to_path_buf();
                self.checkout(source, new.found.project, new.checkout, new.item.as_ref())
            }
            CheckedTarget::Session { session } => self.session_checkout(session),
        }
    }

    fn checkout(
        &self,
        project: PathBuf,
        its: Option<ProjectId>,
        checkout: NewCheckout,
        item: Option<&TrackerItem>,
    ) -> Result<ListedCheckout, RouteError> {
        let place = self.checkout_place(&project, its, &checkout)?;
        Ok(match checkout {
            NewCheckout::Source | NewCheckout::Worker { .. } => {
                ListedCheckout::Existing(place.checkout().to_path_buf())
            }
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
