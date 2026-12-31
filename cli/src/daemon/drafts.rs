//! Drafts (`session::Draft`): the unsent text of every prompt box, kept so every client shows it and it survives
//! restarts. A draft exists only while it has text; a save older than the one kept loses (each device says when its
//! text was typed). See "Drafts" in docs/design.md.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{Daemon, route::RouteError};
use crate::{
    launch::SessionRuntime,
    session::{
        CheckoutOf, Draft, DraftKey, DraftTarget, NewCheckout, SessionKey,
        attachments::{AttachError, ImageId, ImageType},
        lock,
        message_text::MessageText,
    },
};

/// The saved drafts, by key.
#[derive(Default)]
pub struct Drafts(std::sync::Mutex<BTreeMap<DraftKey, Draft>>);

impl Drafts {
    pub fn all(&self) -> Vec<Draft> {
        lock(&self.0).values().cloned().collect()
    }

    pub fn get(&self, key: &DraftKey) -> Option<Draft> {
        lock(&self.0).get(key).cloned()
    }

    /// The draft of `session`'s prompt box.
    pub fn of_session(&self, session: SessionKey) -> Option<Draft> {
        lock(&self.0)
            .values()
            .find(|d| d.target.session() == Some(session))
            .cloned()
    }

    pub(super) fn replace(&self, drafts: Vec<Draft>) {
        *lock(&self.0) = drafts.into_iter().map(|d| (d.key.clone(), d)).collect();
    }
}

/// What a client asks a draft to be for: a new session (its project and choices), or a session's prompt box.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TargetRequest {
    NewSession {
        project: std::path::PathBuf,
        checkout: Option<NewCheckout>,
        #[serde(default)]
        runtime: Option<SessionRuntime>,
        #[serde(default)]
        item: Option<crate::relations::TrackerItem>,
        /// A resolved snapshot. Omitted choices take the project defaults.
        #[serde(default)]
        choice: Option<Box<crate::pi::models::ModelChoice>>,
        /// Which workflow gates wait for the user. Omitted, the project's defaults.
        #[serde(default)]
        gates: Option<crate::session::gates::Gates>,
    },
    Session {
        session: SessionKey,
    },
}

/// The draft of a session not created yet, as the session list has it: with its project.
#[derive(Debug, Clone, Serialize)]
pub struct NewSessionDraft {
    #[serde(flatten)]
    pub draft: Draft,
    pub project: crate::project::identity::ProjectRef,
}

/// A save's outcome: the draft as kept (yours, or a newer one from another device), or none (empty text removed it).
#[derive(Debug, Clone, Serialize)]
pub struct Saved {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<Draft>,
}

type Result<T> = std::result::Result<T, RouteError>;

/// Refuses a prompt over the size a draft may have, as the agent gets it.
fn check_text(text: &MessageText) -> Result<()> {
    crate::state::check_draft(&text.written()).map_err(|e| RouteError::DraftTooLarge {
        size: e.size,
        limit: e.limit,
        message: e.to_string(),
    })
}

/// [`Daemon::worker_item`]'s rule, with `known` the relations' record of an item.
fn worker_item(
    worker: &crate::project::WorkerInfo,
    item: Option<crate::relations::TrackerItem>,
    known: impl FnOnce(&crate::relations::TrackerItemId) -> Option<crate::relations::TrackerItem>,
) -> Result<Option<crate::relations::TrackerItem>> {
    let Some(id) = worker.item_id.as_deref() else {
        return Ok(item);
    };
    let Some(id) = crate::relations::TrackerItemId::parse(id) else {
        // A worker for something that isn't a tracker item (an incoming PR's review): nothing to give.
        return Ok(item);
    };
    match item {
        Some(item) if item.id == id => Ok(Some(item)),
        Some(item) => Err(RouteError::ItemMismatch {
            worker: worker.path.clone(),
            worker_item: id.to_string(),
            item: item.id.to_string(),
        }),
        None => Ok(Some(known(&id).unwrap_or_else(|| crate::relations::TrackerItem {
            id,
            reference: None,
            title: worker.label.clone(),
            url: None,
        }))),
    }
}

impl Daemon {
    /// Where what a new session can use (its models, its commands) is looked up, and in which runtime: its existing worker, or the project's source
    /// checkout (a new worker is cloned from it).
    pub(super) fn lookup_workspace(
        &self,
        request: TargetRequest,
        caller: super::Caller,
    ) -> Result<(std::path::PathBuf, SessionRuntime)> {
        match self.draft_target(request, caller)? {
            DraftTarget::NewSession {
                project,
                checkout,
                runtime,
                ..
            } => {
                let workspace = match checkout {
                    NewCheckout::Source | NewCheckout::NewWorker => project,
                    NewCheckout::Worker { name } => crate::project::workers_dir(&project)
                        .map(|dir| dir.join(name))
                        .ok_or_else(|| RouteError::Project {
                            message: format!("{} has no workers", project.display()),
                        })?,
                };
                Ok((workspace, runtime))
            }
            DraftTarget::Session { .. } => Err(RouteError::WrongState {
                state: "draft",
                message: "a session's models and commands are its own: list them by session".into(),
            }),
        }
    }

    /// The item of a new session in an existing worker (#659): the worker's own, for every caller. A target with no item
    /// takes it (its reference and title as the relations know them, else the worker's label); one naming another item
    /// is refused. A worker with no item leaves the target's.
    fn worker_item(
        &self,
        worker: &crate::project::WorkerInfo,
        item: Option<crate::relations::TrackerItem>,
    ) -> Result<Option<crate::relations::TrackerItem>> {
        worker_item(worker, item, |id| self.kept_tracker_item(id).map(|view| view.item))
    }

    /// The target a client asks for, checked: a new session's project (roots for the apps, a checkout; a worker given
    /// as the project names its project and that worker) and existing worker, or a session whose prompt box takes a
    /// draft.
    pub(super) fn draft_target(&self, request: TargetRequest, caller: super::Caller) -> Result<DraftTarget> {
        match request {
            TargetRequest::NewSession {
                project,
                checkout,
                runtime,
                item,
                choice,
                gates,
            } => {
                let (project, picked) = self.chosen_project(&project, caller)?;
                let (checkout, runtime, choice, gates) = match (checkout, runtime, choice, gates) {
                    (Some(checkout), Some(runtime), Some(choice), Some(gates)) => (checkout, runtime, choice, gates),
                    (checkout, runtime, choice, gates) => {
                        let defaults = self.session_defaults(&project)?;
                        let checkout = checkout.unwrap_or(match picked {
                            CheckoutOf::Worker { name } => NewCheckout::Worker { name },
                            CheckoutOf::Source => defaults.checkout,
                        });
                        (
                            checkout,
                            runtime.unwrap_or(defaults.runtime),
                            choice.unwrap_or_else(|| Box::new(defaults.choice)),
                            gates.unwrap_or(defaults.gates),
                        )
                    }
                };
                let mut item = item;
                let checkout = match checkout {
                    NewCheckout::Source => NewCheckout::Source,
                    NewCheckout::NewWorker => NewCheckout::NewWorker,
                    NewCheckout::Worker { name } => {
                        let worker = self.existing_worker(&project, &name)?;
                        item = self.worker_item(&worker, item)?;
                        NewCheckout::Worker { name }
                    }
                };
                Ok(DraftTarget::NewSession {
                    project,
                    checkout,
                    runtime,
                    item,
                    choice,
                    gates,
                })
            }
            TargetRequest::Session { session } => {
                let record = self.records.get(session).ok_or(RouteError::Unknown { key: session })?;
                match record.placement.takes_draft() {
                    true => Ok(DraftTarget::Session { session }),
                    false => Err(RouteError::WrongState {
                        state: record.placement.name(),
                        message: format!("a {} session's prompt box takes no draft", record.placement.name()),
                    }),
                }
            }
        }
    }

    /// The project a new session is asked for. The CLI may name a worker for its project. The apps name the source an
    /// opened project gave them, so another project's checkout there by now isn't what the user chose: refused.
    pub(super) fn chosen_project(
        &self,
        project: &std::path::Path,
        caller: super::Caller,
    ) -> Result<(std::path::PathBuf, CheckoutOf)> {
        let found = self.project_of(project, caller)?;
        match caller {
            super::Caller::Apps => super::projects::still_source(project)?,
            super::Caller::Cli | super::Caller::Chat { .. } | super::Caller::Agent { .. } => {}
        }
        Ok(found)
    }

    /// The target of a draft's first save. What the user typed before the app could save it is kept for the project it
    /// was typed for, also when another project's checkout is there by now: it can be read, and isn't sent
    /// (`check_saved_target`). A refusal would lose it, since the app keeps no text the host refused.
    fn first_target(&self, request: TargetRequest, caller: super::Caller) -> Result<DraftTarget> {
        match (caller, &request) {
            (
                super::Caller::Apps,
                TargetRequest::NewSession {
                    project,
                    checkout: Some(checkout),
                    runtime: Some(runtime),
                    item,
                    choice,
                    gates: Some(gates),
                },
            ) => {
                // Under the roots, whatever is there.
                self.project_of(project, caller)?;
                match super::projects::still_source(project) {
                    Ok(()) => self.draft_target(request, caller),
                    Err(_) => Ok(DraftTarget::NewSession {
                        project: project.clone(),
                        checkout: checkout.clone(),
                        runtime: *runtime,
                        item: item.clone(),
                        // A target names no choice when it's empty (`DraftTarget`).
                        choice: choice.clone().unwrap_or_default(),
                        gates: *gates,
                    }),
                }
            }
            (
                super::Caller::Apps | super::Caller::Cli | super::Caller::Chat { .. } | super::Caller::Agent { .. },
                _,
            ) => self.draft_target(request, caller),
        }
    }

    /// `source`'s worker `name`, when it's there and `source`'s: the folder itself, not a link to another worker. Found
    /// there, it has its number from now on.
    pub(super) fn existing_worker(&self, source: &std::path::Path, name: &str) -> Result<crate::project::WorkerInfo> {
        let refused = |message: String| RouteError::Project { message };
        let path = crate::project::workers_dir(source)
            .map(|dir| dir.join(name))
            .ok_or_else(|| refused(format!("{} has no workers", source.display())))?;
        let worker = self
            .worker_info(&path)
            .map_err(|refusal| refused(refusal.to_string()))?;
        if worker.source != source {
            return Err(refused(format!(
                "{} is a worker of {}",
                path.display(),
                worker.source.display()
            )));
        }
        // The folder of all workers may be a link; a worker in it may not.
        let own = path
            .parent()
            .and_then(|dir| std::fs::canonicalize(dir).ok())
            .map(|dir| dir.join(name));
        match own.as_ref() == Some(&worker.path) {
            true => {
                lock(&self.state).clone_folder(source, &worker.path)?;
                Ok(worker)
            }
            false => Err(refused(format!(
                "{} is a link to {}",
                path.display(),
                worker.path.display()
            ))),
        }
    }

    /// Checks that a kept new session's target still names what it did when it was checked: its paths may have become
    /// another project's since, or its worker may be gone.
    pub(super) fn check_saved_target(&self, target: &DraftTarget) -> Result<()> {
        match target {
            DraftTarget::NewSession { project, checkout, .. } => {
                super::projects::still_source(project)?;
                match checkout {
                    NewCheckout::Source | NewCheckout::NewWorker => Ok(()),
                    NewCheckout::Worker { name } => self.existing_worker(project, name).map(drop),
                }
            }
            DraftTarget::Session { .. } => Ok(()),
        }
    }

    /// Saves a prompt box's text under `key` (the client's id for it): creates the draft, saves its text, or, with empty
    /// text and no images, deletes it. A save older (`at`) than the kept one loses, and the reply carries the kept one.
    /// The images stay as they are (`attach_image`, `detach_image` change them).
    pub fn save_draft(
        &self,
        key: DraftKey,
        target: TargetRequest,
        text: MessageText,
        at: u64,
        caller: super::Caller,
    ) -> Result<Saved> {
        check_text(&text)?;
        let mut drafts = lock(&self.drafts.0);
        if let Some(kept) = drafts.get(&key)
            && kept.updated_at > at
        {
            return Ok(Saved {
                draft: Some(kept.clone()),
            });
        }
        // A draft's target is checked when it's made; later saves keep it (`draft.retarget` changes it).
        let (target, images) = match drafts.get(&key) {
            Some(kept) => (kept.target.clone(), kept.images.clone()),
            None => (self.first_target(target, caller)?, Vec::new()),
        };
        let draft = Draft {
            key: key.clone(),
            text,
            images,
            target,
            updated_at: at,
        };
        if draft.is_empty() {
            lock(&self.state).delete_draft(&key)?;
            drafts.remove(&key);
            drop(drafts);
            let _ = self.list_changed.send(());
            return Ok(Saved { draft: None });
        }
        lock(&self.state).put_draft(&draft)?;
        self.keep(&mut drafts, draft.clone());
        drop(drafts);
        let _ = self.list_changed.send(());
        Ok(Saved { draft: Some(draft) })
    }

    /// Keeps a saved draft in memory. A session has one draft: another key for it replaces the first, images and all
    /// (`put_draft` has replaced its row already).
    fn keep(&self, drafts: &mut BTreeMap<DraftKey, Draft>, draft: Draft) {
        if let Some(session) = draft.target.session() {
            drafts.retain(|k, d| {
                let replaced = k != &draft.key && d.target.session() == Some(session);
                if replaced {
                    self.attachments.remove_all(k);
                }
                !replaced
            });
        }
        drafts.insert(draft.key.clone(), draft);
    }

    /// Changes what a new-session draft is for: where it runs, sandbox or host, its item. Checked as a new draft is.
    pub fn retarget_draft(&self, key: &DraftKey, target: TargetRequest, caller: super::Caller) -> Result<Draft> {
        let target = match target {
            TargetRequest::NewSession { ref project, .. } => {
                // The app keeps the source it was given: a worker there by now isn't what the user chose.
                if let Some(DraftTarget::NewSession { project: kept, .. }) = self.drafts.get(key).map(|d| d.target)
                    && kept == *project
                {
                    super::projects::still_source(&kept)?;
                }
                self.draft_target(target, caller)?
            }
            TargetRequest::Session { .. } => {
                return Err(RouteError::WrongState {
                    state: "draft",
                    message: "only a new session's draft changes what it's for".into(),
                });
            }
        };
        let mut drafts = lock(&self.drafts.0);
        let Some(kept) = drafts.get(key) else {
            return Err(RouteError::NoDraft { key: key.clone() });
        };
        match kept.target {
            DraftTarget::NewSession { .. } => {}
            DraftTarget::Session { .. } => {
                return Err(RouteError::WrongState {
                    state: "draft",
                    message: "a session's draft stays with its session".into(),
                });
            }
        }
        let draft = Draft { target, ..kept.clone() };
        lock(&self.state).put_draft(&draft)?;
        drafts.insert(key.clone(), draft.clone());
        drop(drafts);
        let _ = self.list_changed.send(());
        Ok(draft)
    }

    /// A message was sent from `session`'s prompt box: its draft is done.
    pub fn message_sent(&self, session: SessionKey) {
        if let Some(draft) = self.drafts.of_session(session)
            && let Err(e) = self.drop_draft(&draft.key)
        {
            crate::log!("session {session}: can't drop its sent draft: {e}");
        }
    }

    /// The drafts of sessions not created yet, for the session list (newest first).
    pub fn new_session_drafts(&self) -> Vec<NewSessionDraft> {
        let mut drafts: Vec<NewSessionDraft> = self
            .drafts
            .all()
            .into_iter()
            .filter_map(|draft| {
                let project = match &draft.target {
                    DraftTarget::NewSession { project, .. } => self.project_ref(project)?,
                    DraftTarget::Session { .. } => return None,
                };
                Some(NewSessionDraft { draft, project })
            })
            .collect();
        drafts.sort_by_key(|d| std::cmp::Reverse(d.draft.updated_at));
        drafts
    }

    /// Removes a draft and its images (sent, or its session gone).
    pub(super) fn drop_draft(&self, key: &DraftKey) -> Result<()> {
        lock(&self.state).delete_draft(key)?;
        lock(&self.drafts.0).remove(key);
        self.attachments.remove_all(key);
        let _ = self.list_changed.send(());
        Ok(())
    }

    /// Adds image `id` to the draft `key` (creating the draft for `target` when there's none): the draft as kept. A
    /// draft that already lists `id` (the same attach sent again after its reply was lost) is kept as it is.
    #[allow(clippy::too_many_arguments)]
    pub fn attach_image(
        &self,
        key: DraftKey,
        id: &ImageId,
        target: TargetRequest,
        mime_type: &str,
        data: &str,
        at: u64,
        caller: super::Caller,
    ) -> Result<Draft> {
        let mut drafts = lock(&self.drafts.0);
        if let Some(kept) = drafts.get(&key)
            && kept.images.iter().any(|image| image.id == id.as_str())
        {
            return Ok(kept.clone());
        }
        let mut draft = match drafts.get(&key) {
            Some(kept) => kept.clone(),
            None => Draft {
                key: key.clone(),
                text: MessageText::default(),
                images: Vec::new(),
                target: self.first_target(target, caller)?,
                updated_at: at,
            },
        };
        let image = self.attachments.add(&key, id, draft.images.len(), mime_type, data)?;
        draft.images.push(image.clone());
        draft.updated_at = draft.updated_at.max(at);
        if let Err(e) = lock(&self.state).put_draft(&draft) {
            self.attachments.remove(&key, &image.id);
            return Err(e.into());
        }
        self.keep(&mut drafts, draft.clone());
        drop(drafts);
        let _ = self.list_changed.send(());
        Ok(draft)
    }

    /// Removes one image from a draft; a draft left with no text and no images is gone. The draft as kept, or none.
    /// Removing what's already gone is done, not an error, so a removal sent again after its reply was lost settles:
    /// an image the draft doesn't list leaves the draft as it is, and a draft that's gone (the first removal took its
    /// last image) stays gone.
    pub fn detach_image(&self, key: &DraftKey, image: &str) -> Result<Saved> {
        let mut drafts = lock(&self.drafts.0);
        let Some(kept) = drafts.get(key) else {
            return Ok(Saved { draft: None });
        };
        let mut draft = kept.clone();
        let before = draft.images.len();
        draft.images.retain(|i| i.id != image);
        if draft.images.len() == before {
            return Ok(Saved {
                draft: Some(kept.clone()),
            });
        }
        if draft.is_empty() {
            lock(&self.state).delete_draft(key)?;
            drafts.remove(key);
            self.attachments.remove_all(key);
            drop(drafts);
            let _ = self.list_changed.send(());
            return Ok(Saved { draft: None });
        }
        lock(&self.state).put_draft(&draft)?;
        self.attachments.remove(key, image);
        drafts.insert(key.clone(), draft.clone());
        drop(drafts);
        let _ = self.list_changed.send(());
        Ok(Saved { draft: Some(draft) })
    }

    /// One image of a draft, with its data (base64).
    pub fn draft_image(&self, key: &DraftKey, image: &str) -> Result<(ImageType, String)> {
        let draft = self
            .drafts
            .get(key)
            .ok_or_else(|| RouteError::NoDraft { key: key.clone() })?;
        let found = draft
            .images
            .iter()
            .find(|i| i.id == image)
            .ok_or_else(|| AttachError::Unknown { id: image.to_string() })?;
        Ok((found.mime_type, self.attachments.read(key, found)?))
    }

    /// pi's `images` for a message from the draft `key`: none when there's no draft or it has none.
    pub(crate) fn images_for_pi(&self, key: &DraftKey) -> Result<Vec<serde_json::Value>> {
        match self.drafts.get(key) {
            Some(draft) => Ok(self.attachments.for_pi(key, &draft.images)?),
            None => Ok(Vec::new()),
        }
    }

    /// The key of `session`'s prompt box's draft, when it has one.
    pub(crate) fn session_box_key(&self, session: SessionKey) -> Option<DraftKey> {
        self.drafts.of_session(session).map(|d| d.key)
    }

    /// What `session`'s prompt box holds: its draft's text and images (pi's blocks), or nothing.
    pub(crate) fn session_box(&self, session: SessionKey) -> Result<crate::session::queue::BoxContent> {
        match self.drafts.of_session(session) {
            Some(draft) => Ok(crate::session::queue::BoxContent {
                text: draft.text.clone(),
                images: self.attachments.for_pi(&draft.key, &draft.images)?,
            }),
            None => Ok(crate::session::queue::BoxContent::default()),
        }
    }

    /// Replaces what `session`'s prompt box holds with `content` (a queued message opened for editing, or what the box
    /// had before it): the draft `key` takes its text and images, and every device's box follows. Empty, the draft goes.
    pub(crate) fn fill_session_box(
        &self,
        session: SessionKey,
        key: DraftKey,
        content: &crate::session::queue::BoxContent,
    ) -> Result<Option<Draft>> {
        if let Some(old) = self.drafts.of_session(session) {
            self.drop_draft(&old.key)?;
        }
        let at = crate::session::now_ms();
        let target = TargetRequest::Session { session };
        let mut kept = self
            .save_draft(
                key.clone(),
                target.clone(),
                content.text.clone(),
                at,
                super::Caller::Apps,
            )?
            .draft;
        for image in &content.images {
            let (Some(mime_type), Some(data)) = (
                image.get("mimeType").and_then(serde_json::Value::as_str),
                image.get("data").and_then(serde_json::Value::as_str),
            ) else {
                continue;
            };
            kept = Some(self.attach_image(
                key.clone(),
                &ImageId::fresh(),
                target.clone(),
                mime_type,
                data,
                at,
                super::Caller::Apps,
            )?);
        }
        Ok(kept)
    }

    /// Keeps in memory a draft the state database has already: a new session's first prompt, saved with its record. A
    /// submitted new-session draft becomes the session's this way, under its own key.
    pub(super) fn keep_saved(&self, draft: Draft) {
        self.keep(&mut lock(&self.drafts.0), draft);
    }

    /// The first prompt of a session created directly, as a draft checked as a saved one is, for the session to take.
    /// Neither saved nor listed: it's no draft of the user's.
    pub(super) fn given_draft(&self, target: TargetRequest, text: MessageText, caller: super::Caller) -> Result<Draft> {
        check_text(&text)?;
        Ok(Draft {
            key: self.fresh_key()?,
            text,
            images: Vec::new(),
            target: self.draft_target(target, caller)?,
            updated_at: crate::session::now_ms(),
        })
    }

    /// A key for a draft the daemon makes itself.
    fn fresh_key(&self) -> Result<DraftKey> {
        DraftKey::parse(&format!("d{}", self.next_key())).ok_or_else(|| RouteError::State {
            message: "can't make a draft key".into(),
        })
    }

    /// A new-session draft made by the daemon itself (`piton start --draft`), keyed by a fresh id.
    pub fn new_draft(&self, target: TargetRequest, text: MessageText, caller: super::Caller) -> Result<Draft> {
        let key = self.fresh_key()?;
        let saved = self.save_draft(key, target, text, crate::session::now_ms(), caller)?;
        saved.draft.ok_or_else(|| RouteError::WrongState {
            state: "draft",
            message: "a draft needs text or images".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relations::TrackerItem;

    fn worker(item_id: Option<&str>) -> crate::project::WorkerInfo {
        crate::project::WorkerInfo {
            path: "/p/app.workers/12-fix-login".into(),
            source: "/p/app".into(),
            label: "Fix login".into(),
            item_id: item_id.map(str::to_string),
            base: crate::project::Base::Recorded { branch: "main".into() },
        }
    }

    fn item(id: &str, title: &str) -> TrackerItem {
        TrackerItem {
            id: id.parse().unwrap(),
            reference: Some("#12".into()),
            title: title.into(),
            url: None,
        }
    }

    /// #659: a session in an item's worker takes the worker's item, as the relations know it, else by the worker's
    /// label; the same item passes; another is refused; a worker with no item leaves the target's.
    #[test]
    fn a_session_in_an_existing_worker_takes_its_item() {
        let id = "github:o/app#12";
        let known = item(id, "Fix the login");
        let taken = worker_item(&worker(Some(id)), None, |_| Some(known.clone())).unwrap();
        assert_eq!(taken, Some(known.clone()));
        let unknown = worker_item(&worker(Some(id)), None, |_| None).unwrap().unwrap();
        assert_eq!(
            (unknown.id.to_string(), unknown.title),
            (id.to_string(), "Fix login".to_string())
        );
        assert_eq!(
            worker_item(&worker(Some(id)), Some(known.clone()), |_| None).unwrap(),
            Some(known.clone())
        );
        let other = item("github:o/app#13", "Other");
        assert!(matches!(
            worker_item(&worker(Some(id)), Some(other.clone()), |_| None),
            Err(RouteError::ItemMismatch { .. })
        ));
        assert_eq!(worker_item(&worker(None), None, |_| None).unwrap(), None);
        assert_eq!(
            worker_item(&worker(None), Some(other.clone()), |_| None).unwrap(),
            Some(other)
        );
        // An item ID that isn't a tracker item's (a PR review's worker) gives nothing.
        assert_eq!(worker_item(&worker(Some("pr:o/app#3")), None, |_| None).unwrap(), None);
    }
}
