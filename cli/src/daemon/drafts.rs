//! Drafts (`session::Draft`): the unsent text of every prompt box, kept so every client shows it and it survives
//! restarts. A draft exists only while it has text; a save older than the one kept loses (each device says when its
//! text was typed). Every change raises their revision and is told to the apps as that one draft (`apps/drafts.rs`); each
//! answer about a draft carries the revision too, so an app never takes an older copy for a newer one. The session list only
//! marks the sessions that have one. See "Drafts" in docs/design.md.

use std::{collections::BTreeSet, sync::Arc};

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use super::{Daemon, route::RouteError};
use crate::{
    launch::SessionRuntime,
    project::{Relation, identity::ProjectOnHost, place::CheckoutPlace},
    session::{
        Draft, DraftKey, DraftProject, DraftTarget, NewCheckout, Placement, SessionKey, WorkerPlacement,
        attachments::{AttachError, ImageId, ImageType},
        lock,
        message_text::MessageText,
    },
    state::FoundSource,
};

/// The saved drafts.
pub struct Drafts(std::sync::Mutex<Kept>);

/// What's told of each change: what became of the draft, as a request that changed it is answered.
pub type Changes = broadcast::Receiver<Arc<Answer<Draft>>>;

impl Drafts {
    /// None yet. `list_changed` is told when a session gets a draft or loses it, which the session list marks.
    pub(super) fn new(list_changed: broadcast::Sender<()>) -> Self {
        Self(std::sync::Mutex::new(Kept::new(list_changed)))
    }

    /// The sessions whose box has one.
    pub fn sessions(&self) -> BTreeSet<SessionKey> {
        lock(&self.0).all().filter_map(|draft| draft.target.session()).collect()
    }

    /// Every draft, their revision, and every change after it: nothing falls between.
    fn follow(&self) -> (Vec<Draft>, u64, Changes) {
        let kept = lock(&self.0);
        (kept.all().cloned().collect(), kept.revision(), kept.changes())
    }

    pub fn get(&self, key: &DraftKey) -> Option<Draft> {
        lock(&self.0).get(key).cloned()
    }

    /// The draft of `session`'s prompt box.
    pub fn of_session(&self, session: SessionKey) -> Option<Draft> {
        lock(&self.0).of_session(session).cloned()
    }

    /// The drafts the state database had at start.
    pub(super) fn load(&self, drafts: Vec<Draft>) {
        let mut kept = lock(&self.0);
        for draft in drafts {
            kept.insert(draft);
        }
    }
}

use kept::Kept;

/// The drafts and their revision, in a module of their own so nothing changes one without the other, or without telling.
mod kept {
    use std::{collections::BTreeMap, sync::Arc};

    use tokio::sync::broadcast;

    use super::{Answer, Changes, Now};
    use crate::session::{Draft, DraftKey, SessionKey};

    pub struct Kept {
        drafts: BTreeMap<DraftKey, Draft>,
        revision: u64,
        /// Sent to while the drafts are held, so in the order of their revision.
        changed: broadcast::Sender<Arc<Answer<Draft>>>,
        list_changed: broadcast::Sender<()>,
    }

    impl Kept {
        pub fn new(list_changed: broadcast::Sender<()>) -> Self {
            Self {
                drafts: BTreeMap::new(),
                revision: 0,
                changed: broadcast::channel(64).0,
                list_changed,
            }
        }

        pub fn changes(&self) -> Changes {
            self.changed.subscribe()
        }

        /// The change just made is the next one: `answer` is made with its revision. `marks`: a session got its box's draft
        /// or lost it.
        fn tell(&mut self, marks: bool, answer: impl FnOnce(&Self) -> Answer<Draft>) {
            self.revision += 1;
            let _ = self.changed.send(Arc::new(answer(self)));
            if marks {
                let _ = self.list_changed.send(());
            }
        }

        pub fn all(&self) -> impl Iterator<Item = &Draft> {
            self.drafts.values()
        }

        pub fn get(&self, key: &DraftKey) -> Option<&Draft> {
            self.drafts.get(key)
        }

        pub fn of_session(&self, session: SessionKey) -> Option<&Draft> {
            self.all().find(|d| d.target.session() == Some(session))
        }

        pub fn revision(&self) -> u64 {
            self.revision
        }

        /// Keeps `draft`. A session has one draft: another key for it is replaced, and returned.
        pub fn insert(&mut self, draft: Draft) -> Option<DraftKey> {
            let session = draft.target.session();
            let before = session
                .and_then(|session| self.of_session(session))
                .map(|other| other.key.clone());
            let marks = session.is_some() && before.is_none();
            let replaced = before.filter(|key| *key != draft.key);
            if let Some(key) = &replaced {
                self.drafts.remove(key);
            }
            let key = draft.key.clone();
            self.drafts.insert(key.clone(), draft);
            self.tell(marks, |kept| kept.answer(&key, None));
            replaced
        }

        pub fn remove(&mut self, key: &DraftKey) {
            if let Some(removed) = self.drafts.remove(key) {
                let session = removed.target.session();
                self.tell(session.is_some(), |kept| kept.answer(key, session));
            }
        }

        /// What became of the draft `key`, which was in `session`'s box when that's known.
        pub fn answer(&self, key: &DraftKey, session: Option<SessionKey>) -> Answer<Draft> {
            self.at_revision(match self.get(key) {
                Some(draft) => Now::Draft(Box::new(draft.clone())),
                None => Now::Gone {
                    draft: Some(key.clone()),
                    session: session.filter(|session| self.of_session(*session).is_none()),
                },
            })
        }

        /// What `session`'s box holds.
        pub fn box_answer(&self, session: SessionKey) -> Answer<Draft> {
            self.at_revision(match self.of_session(session) {
                Some(draft) => Now::Draft(Box::new(draft.clone())),
                None => Now::Gone {
                    draft: None,
                    session: Some(session),
                },
            })
        }

        fn at_revision(&self, now: Now<Draft>) -> Answer<Draft> {
            Answer {
                now,
                revision: self.revision,
            }
        }
    }
}

/// What a client asks a draft to be for: a new session (its project and choices), or a session's prompt box.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TargetRequest {
    NewSession {
        project: DraftProject,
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

/// A new session's target that was looked at: where its project is now, whose that is, and its choices, complete. An existing
/// worker is the project's, and its item the session's.
pub(super) struct NewTarget {
    pub place: CheckoutPlace,
    pub found: FoundSource,
    pub checkout: NewCheckout,
    pub runtime: SessionRuntime,
    pub item: Option<crate::relations::TrackerItem>,
    pub choice: Box<crate::pi::models::ModelChoice>,
    pub gates: crate::session::gates::Gates,
}

impl NewTarget {
    /// What a draft of `project` keeps of it.
    fn kept(self, project: ProjectOnHost) -> DraftTarget {
        DraftTarget::NewSession {
            project,
            checkout: self.checkout,
            runtime: self.runtime,
            item: self.item,
            choice: self.choice,
            gates: self.gates,
        }
    }
}

/// A [`TargetRequest`] that was checked.
pub(super) enum CheckedTarget {
    NewSession(Box<NewTarget>),
    Session { session: SessionKey },
}

/// The draft a message goes with.
#[derive(Debug, Clone)]
pub enum SentDraft {
    /// The prompt box's the message was written in, as a client names it.
    Box(DraftKey),
    /// A new session's, whose item the daemon found to be a parent: its first prompt goes to that parent's chat.
    ParentsFirst(DraftKey),
}

impl SentDraft {
    pub fn key(&self) -> &DraftKey {
        match self {
            SentDraft::Box(key) | SentDraft::ParentsFirst(key) => key,
        }
    }
}

/// A draft as the apps get it, among all of them and in answers.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ShownDraft {
    NewSession(NewSessionDraft),
    /// A session's prompt box's: the session says its project.
    Session(Draft),
}

impl ShownDraft {
    /// `draft` as the apps get it, with its project from `state`.
    fn of(draft: Draft, state: &crate::state::State) -> Result<Self> {
        let project = match &draft.target {
            DraftTarget::Session { .. } => return Ok(ShownDraft::Session(draft)),
            DraftTarget::NewSession { project, .. } => {
                state.project(project.id)?.ok_or_else(|| RouteError::Project {
                    message: format!("no project {}", project.id),
                })?
            }
        };
        Ok(ShownDraft::NewSession(NewSessionDraft { draft, project }))
    }

    pub fn into_draft(self) -> Draft {
        match self {
            ShownDraft::NewSession(NewSessionDraft { draft, project: _ }) | ShownDraft::Session(draft) => draft,
        }
    }
}

/// The draft of a session not created yet: with its project, which the apps list it under.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NewSessionDraft {
    #[serde(flatten)]
    pub draft: Draft,
    pub project: crate::project::identity::ProjectRef,
}

/// Every draft the apps show, as they were at `revision`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ShownDrafts {
    pub drafts: Vec<ShownDraft>,
    pub revision: u64,
}

/// What a request that changes a draft answers, and what every app is told of the change: `{draft, revision}` or `{gone,
/// revision}`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Answer<D = ShownDraft> {
    #[serde(flatten)]
    pub now: Now<D>,
    /// The drafts' revision this was read at: a copy with a lower one is older than this answer.
    pub revision: u64,
}

/// What became of a draft.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Now<D = ShownDraft> {
    /// As it's kept: with the change, or a newer one from another device.
    Draft(Box<D>),
    /// There's none: emptied, sent, or gone already.
    Gone {
        #[serde(skip_serializing_if = "Option::is_none")]
        draft: Option<DraftKey>,
        /// The session whose box has no draft at all now, under any key.
        #[serde(skip_serializing_if = "Option::is_none")]
        session: Option<SessionKey>,
    },
}

impl<D: Serialize> Answer<D> {
    /// `reply` with this answer in it.
    pub fn in_reply(&self, mut reply: serde_json::Value) -> serde_json::Value {
        if let (Some(reply), serde_json::Value::Object(answer)) = (reply.as_object_mut(), serde_json::json!(self)) {
            reply.extend(answer);
        }
        reply
    }
}

impl Answer<Draft> {
    /// This answer with its draft as `shown` makes it.
    fn shown(self, shown: impl FnOnce(Draft) -> Result<ShownDraft>) -> Result<Answer> {
        let Answer { now, revision } = self;
        let now = match now {
            Now::Draft(draft) => Now::Draft(Box::new(shown(*draft)?)),
            Now::Gone { draft, session } => Now::Gone { draft, session },
        };
        Ok(Answer { now, revision })
    }
}

type Result<T> = std::result::Result<T, RouteError>;

/// Refuses a prompt over the size a draft may have, as the agent gets it.
pub(super) fn check_text(text: &MessageText) -> Result<()> {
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
    ) -> Result<(CheckoutPlace, SessionRuntime)> {
        match self.checked_target(request, caller)? {
            CheckedTarget::NewSession(new) => Ok((
                self.checkout_place(new.place.source(), new.found.project, &new.checkout)?,
                new.runtime,
            )),
            CheckedTarget::Session { .. } => Err(RouteError::WrongState {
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
    pub(super) fn checked_target(&self, request: TargetRequest, caller: super::Caller) -> Result<CheckedTarget> {
        match request {
            TargetRequest::NewSession {
                project,
                checkout,
                runtime,
                item,
                choice,
                gates,
            } => {
                let (place, found) = self.target_source(&project, caller)?;
                self.target_at(place, found, checkout, runtime, item, choice, gates)
                    .map(|new| CheckedTarget::NewSession(Box::new(new)))
            }
            TargetRequest::Session { session } => {
                let record = self.records.get(session).ok_or(RouteError::Unknown { key: session })?;
                match record.placement.takes_draft() {
                    true => Ok(CheckedTarget::Session { session }),
                    false => Err(RouteError::WrongState {
                        state: record.placement.name(),
                        message: format!("a {} session's prompt box takes no draft", record.placement.name()),
                    }),
                }
            }
        }
    }

    /// A new session's target in the project that was found at `place`: its choices, with the project's defaults for what
    /// isn't chosen, and its existing worker.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn target_at(
        &self,
        place: CheckoutPlace,
        found: FoundSource,
        checkout: Option<NewCheckout>,
        runtime: Option<SessionRuntime>,
        item: Option<crate::relations::TrackerItem>,
        choice: Option<Box<crate::pi::models::ModelChoice>>,
        gates: Option<crate::session::gates::Gates>,
    ) -> Result<NewTarget> {
        let (checkout, runtime, choice, gates) = match (checkout, runtime, choice, gates) {
            (Some(checkout), Some(runtime), Some(choice), Some(gates)) => (checkout, runtime, choice, gates),
            (checkout, runtime, choice, gates) => {
                let defaults = self.defaults_at(&place)?;
                let checkout = checkout.unwrap_or(match place.relation() {
                    Relation::Worker { name, .. } => NewCheckout::Worker { name: name.clone() },
                    Relation::Source => defaults.checkout,
                });
                (
                    checkout,
                    runtime.unwrap_or(defaults.runtime),
                    choice.unwrap_or_else(|| Box::new(defaults.choice)),
                    gates.unwrap_or(defaults.gates),
                )
            }
        };
        let item = match &checkout {
            NewCheckout::Source | NewCheckout::NewWorker => item,
            NewCheckout::Worker { name } => {
                let worker = self.existing_worker(place.source(), found.project, name)?;
                let worker = self
                    .worker_info(worker.checkout())
                    .map_err(|refusal| RouteError::Project {
                        message: refusal.to_string(),
                    })?;
                self.worker_item(&worker, item)?
            }
        };
        Ok(NewTarget {
            place,
            found,
            checkout,
            runtime,
            item,
            choice,
            gates,
        })
    }

    /// The target a draft keeps.
    fn draft_target(&self, request: TargetRequest, caller: super::Caller) -> Result<DraftTarget> {
        let asked = match &request {
            TargetRequest::NewSession {
                project: DraftProject::Known(project),
                ..
            } => Some(project.clone()),
            TargetRequest::NewSession {
                project: DraftProject::Path { .. },
                ..
            }
            | TargetRequest::Session { .. } => None,
        };
        match self.checked_target(request, caller)? {
            CheckedTarget::Session { session } => Ok(DraftTarget::Session { session }),
            CheckedTarget::NewSession(new) => {
                let found = new.found.project.map(|id| self.on_this_host(id));
                let project = asked.or(found).ok_or_else(|| RouteError::Project {
                    message: format!(
                        "{} is the Assistant's folder, not a project",
                        new.place.source().display()
                    ),
                })?;
                Ok(new.kept(project))
            }
        }
    }

    /// The target of a draft's first save. What the user typed before the app could save it is kept for the project and
    /// the worker it was typed for, also when they're not at their place any more: it can be read, and isn't sent
    /// (`check_request`). A refusal would lose it, since the app keeps no text the host refused.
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
                // Only for a project the apps may name.
                let Some(written_for) = self.written_for(project)? else {
                    return self.draft_target(request, caller);
                };
                // A target names no choice when it's empty (`DraftTarget`).
                let choice = choice.clone().unwrap_or_default();
                let named = TargetRequest::NewSession {
                    project: DraftProject::Known(written_for.clone()),
                    checkout: Some(checkout.clone()),
                    runtime: Some(*runtime),
                    item: item.clone(),
                    choice: Some(choice.clone()),
                    gates: Some(*gates),
                };
                match self.draft_target(named, caller) {
                    Err(RouteError::Project { .. }) => Ok(DraftTarget::NewSession {
                        project: written_for,
                        checkout: checkout.clone(),
                        runtime: *runtime,
                        item: item.clone(),
                        choice,
                        gates: *gates,
                    }),
                    checked => checked,
                }
            }
            (
                super::Caller::Apps | super::Caller::Cli | super::Caller::Chat { .. } | super::Caller::Agent { .. },
                _,
            ) => self.draft_target(request, caller),
        }
    }

    /// Saves a prompt box's text under `key` (the client's id for it): creates the draft, saves its text, or, with empty
    /// text and no images, deletes it. A save older (`at`) than the kept one loses, and the answer is the kept one.
    /// The images stay as they are (`attach_image`, `detach_image` change them).
    pub fn save_draft(
        &self,
        key: DraftKey,
        target: TargetRequest,
        text: MessageText,
        at: u64,
        caller: super::Caller,
    ) -> Result<Answer> {
        check_text(&text)?;
        let mut drafts = lock(&self.drafts.0);
        if let Some(kept) = drafts.get(&key)
            && kept.updated_at > at
        {
            return self.answer(&drafts, &key, None);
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
        let session = draft.target.session();
        let answer = match draft.is_empty() {
            true => {
                lock(&self.state).delete_draft(&key)?;
                drafts.remove(&key);
                self.answer(&drafts, &key, session)?
            }
            false => self.change(&mut drafts, draft)?,
        };
        Ok(answer)
    }

    fn shown_draft(&self, draft: Draft) -> Result<ShownDraft> {
        ShownDraft::of(draft, &lock(&self.state))
    }

    fn answer(&self, drafts: &Kept, key: &DraftKey, session: Option<SessionKey>) -> Result<Answer> {
        drafts.answer(key, session).shown(|draft| self.shown_draft(draft))
    }

    /// An answer that goes with a request's own outcome, which stands without it: the apps are told of the draft anyway.
    fn answer_beside(&self, answer: Answer<Draft>) -> Option<Answer> {
        answer
            .shown(|draft| self.shown_draft(draft))
            .inspect_err(|e| crate::log!("drafts: a reply goes without its draft: {e}"))
            .ok()
    }

    /// Saves a changed `draft` and keeps it. What's answered is made first, so one that can't be isn't saved either.
    fn change(&self, drafts: &mut Kept, draft: Draft) -> Result<Answer> {
        let shown = self.shown_draft(draft.clone())?;
        lock(&self.state).put_draft(&draft)?;
        self.keep(drafts, draft);
        Ok(Answer {
            now: Now::Draft(Box::new(shown)),
            revision: drafts.revision(),
        })
    }

    /// Keeps a saved draft in memory. A session has one draft: another key for it replaces the first, images and all
    /// (`put_draft` has replaced its row already).
    fn keep(&self, drafts: &mut Kept, draft: Draft) {
        if let Some(replaced) = drafts.insert(draft) {
            self.attachments.remove_all(&replaced);
        }
    }

    /// Changes what a new-session draft is for: where it runs, sandbox or host, its item. Checked as a new draft is. It stays
    /// its project's.
    pub fn retarget_draft(&self, key: &DraftKey, target: TargetRequest, caller: super::Caller) -> Result<Answer> {
        let new = match self.checked_target(target, caller)? {
            CheckedTarget::NewSession(new) => new,
            CheckedTarget::Session { .. } => {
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
        let project = match &kept.target {
            DraftTarget::NewSession { project, .. } => project.clone(),
            DraftTarget::Session { .. } => {
                return Err(RouteError::WrongState {
                    state: "draft",
                    message: "a session's draft stays with its session".into(),
                });
            }
        };
        if !self.is_place_of(&project, &new.place, new.found) {
            return Err(RouteError::WrongState {
                state: "draft",
                message: "a draft stays with the project it was written for".into(),
            });
        }
        let draft = Draft {
            target: new.kept(project),
            ..kept.clone()
        };
        self.change(&mut drafts, draft)
    }

    /// A message was sent from `session`'s prompt box: its draft is done. What the box holds now.
    pub fn message_sent(&self, session: SessionKey) -> Option<Answer> {
        if let Some(draft) = self.drafts.of_session(session)
            && let Err(e) = self.drop_draft(&draft.key)
        {
            crate::log!("session {session}: can't drop its sent draft: {e}");
        }
        let answer = lock(&self.drafts.0).box_answer(session);
        self.answer_beside(answer)
    }

    /// What became of the draft `key` once a session was created from it: the session's, or gone to a parent's chat.
    pub fn submitted_draft(&self, key: &DraftKey) -> Option<Answer> {
        let answer = lock(&self.drafts.0).answer(key, None);
        self.answer_beside(answer)
    }

    /// Whether session `key`'s box has text or images that weren't sent.
    pub(super) fn has_unsent(&self, key: SessionKey) -> bool {
        self.drafts.of_session(key).is_some_and(|draft| !draft.is_empty())
    }

    /// Every draft the apps show as it is now, and every change after that ([`Daemon::shown_change`]).
    pub fn follow_drafts(&self) -> (ShownDrafts, Changes) {
        let (drafts, revision, changes) = self.drafts.follow();
        let drafts = drafts
            .into_iter()
            .filter(|draft| self.has_box(&draft.target))
            .filter_map(|draft| {
                self.shown_draft(draft)
                    .inspect_err(|e| crate::log!("drafts: one can't be shown: {e}"))
                    .ok()
            })
            .collect();
        (ShownDrafts { drafts, revision }, changes)
    }

    /// A change as the apps are told of it; none for a draft that can't be shown.
    pub fn shown_change(&self, change: &Answer<Draft>) -> Option<Answer> {
        self.answer_beside(change.clone())
    }

    /// Whether the apps have a box for a draft of `target`: an archived session, which they don't list, keeps its draft
    /// without one. A session that isn't here yet is being created from this draft.
    fn has_box(&self, target: &DraftTarget) -> bool {
        let Some(session) = target.session() else { return true };
        self.records.get(session).is_none_or(|record| match record.placement {
            Placement::Source { .. }
            | Placement::Worker {
                worker: WorkerPlacement::Active { .. } | WorkerPlacement::Pending { .. },
            } => true,
            Placement::Worker {
                worker: WorkerPlacement::Archived { .. },
            } => false,
        })
    }

    /// Removes a draft and its images (sent, or its session gone).
    pub(super) fn drop_draft(&self, key: &DraftKey) -> Result<()> {
        lock(&self.state).delete_draft(key)?;
        lock(&self.drafts.0).remove(key);
        self.attachments.remove_all(key);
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
    ) -> Result<Answer> {
        let mut drafts = lock(&self.drafts.0);
        if let Some(kept) = drafts.get(&key)
            && kept.images.iter().any(|image| image.id == id.as_str())
        {
            return self.answer(&drafts, &key, None);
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
        let answer = self
            .change(&mut drafts, draft)
            .inspect_err(|_| self.attachments.remove(&key, &image.id))?;
        Ok(answer)
    }

    /// Removes one image from a draft; a draft left with no text and no images is gone.
    /// Removing what's already gone is done, not an error, so a removal sent again after its reply was lost settles:
    /// an image the draft doesn't list leaves the draft as it is, and a draft that's gone (the first removal took its
    /// last image) stays gone.
    pub fn detach_image(&self, key: &DraftKey, image: &str) -> Result<Answer> {
        let mut drafts = lock(&self.drafts.0);
        let Some(kept) = drafts.get(key) else {
            return self.answer(&drafts, key, None);
        };
        let mut draft = kept.clone();
        let before = draft.images.len();
        draft.images.retain(|i| i.id != image);
        if draft.images.len() == before {
            return self.answer(&drafts, key, None);
        }
        let session = draft.target.session();
        let answer = match draft.is_empty() {
            true => {
                lock(&self.state).delete_draft(key)?;
                drafts.remove(key);
                self.attachments.remove_all(key);
                self.answer(&drafts, key, session)?
            }
            false => {
                let answer = self.change(&mut drafts, draft)?;
                self.attachments.remove(key, image);
                answer
            }
        };
        Ok(answer)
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

    /// pi's `images` for a message to `session` with `draft`: none when there's no such draft or it has none.
    pub(crate) fn images_for_pi(&self, draft: &SentDraft, session: SessionKey) -> Result<Vec<serde_json::Value>> {
        let key = draft.key();
        let Some(kept) = self.drafts.get(key) else {
            return Ok(Vec::new());
        };
        if !self.goes_to(draft, &kept.target, session)? {
            return Err(RouteError::WrongState {
                state: "draft",
                message: "these images are another prompt box's".into(),
            });
        }
        Ok(self.attachments.for_pi(key, &kept.images)?)
    }

    /// Whether what `draft`, for `target`, holds may go to `session`: from a box only to its own session, or another one of
    /// the same chat; a first prompt to its parent's chat, which the daemon found, in its project.
    fn goes_to(&self, draft: &SentDraft, target: &DraftTarget, session: SessionKey) -> Result<bool> {
        use crate::session::Owner;
        let record = self.records.get(session).ok_or(RouteError::Unknown { key: session })?;
        match (draft, target) {
            (SentDraft::Box(_), DraftTarget::Session { session: its }) => Ok(match record.owner {
                Owner::Standalone => *its == session,
                Owner::Chat { .. } => self.records.get(*its).is_some_and(|its| its.owner == record.owner),
            }),
            (SentDraft::Box(_), DraftTarget::NewSession { .. })
            | (SentDraft::ParentsFirst(_), DraftTarget::Session { .. }) => Ok(false),
            (SentDraft::ParentsFirst(_), DraftTarget::NewSession { project, .. }) => {
                let place = self.record_place(&record)?;
                let found = self.project_of(&place)?;
                Ok(self.is_place_of(project, &place, found))
            }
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
    ) -> Result<Answer> {
        if let Some(old) = self.drafts.of_session(session) {
            self.drop_draft(&old.key)?;
        }
        let at = crate::session::now_ms();
        let target = TargetRequest::Session { session };
        let mut answer = self.save_draft(
            key.clone(),
            target.clone(),
            content.text.clone(),
            at,
            super::Caller::Apps,
        )?;
        for image in &content.images {
            let (Some(mime_type), Some(data)) = (
                image.get("mimeType").and_then(serde_json::Value::as_str),
                image.get("data").and_then(serde_json::Value::as_str),
            ) else {
                continue;
            };
            answer = self.attach_image(
                key.clone(),
                &ImageId::fresh(),
                target.clone(),
                mime_type,
                data,
                at,
                super::Caller::Apps,
            )?;
        }
        Ok(answer)
    }

    /// Keeps in memory a draft the state database has already: a new session's first prompt, saved with its record. A
    /// submitted new-session draft becomes the session's this way, under its own key.
    pub(super) fn keep_saved(&self, draft: Draft) {
        self.keep(&mut lock(&self.drafts.0), draft);
    }

    /// A key for a draft the daemon makes itself, which no kept draft has: they count with the sessions, whose numbers
    /// say nothing of drafts.
    pub(super) fn fresh_key(&self) -> Result<DraftKey> {
        loop {
            let key = DraftKey::parse(&format!("d{}", self.next_key())).ok_or_else(|| RouteError::State {
                message: "can't make a draft key".into(),
            })?;
            if self.drafts.get(&key).is_none() {
                return Ok(key);
            }
        }
    }

    /// A new-session draft made by the daemon itself (`piton start --draft`), keyed by a fresh id.
    pub fn new_draft(&self, target: TargetRequest, text: MessageText, caller: super::Caller) -> Result<Draft> {
        let key = self.fresh_key()?;
        match self
            .save_draft(key, target, text, crate::session::now_ms(), caller)?
            .now
        {
            Now::Draft(draft) => Ok(draft.into_draft()),
            Now::Gone { .. } => Err(RouteError::WrongState {
                state: "draft",
                message: "a draft needs text or images".into(),
            }),
        }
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

    fn draft(key: &str, session: Option<SessionKey>, text: &str) -> Draft {
        Draft {
            key: DraftKey::parse(key).unwrap(),
            text: MessageText::read(text),
            images: Vec::new(),
            target: match session {
                Some(session) => DraftTarget::Session { session },
                None => DraftTarget::NewSession {
                    project: on_host(1),
                    checkout: NewCheckout::Source,
                    runtime: SessionRuntime::Sandbox,
                    item: None,
                    choice: Default::default(),
                    gates: Default::default(),
                },
            },
            updated_at: 1,
        }
    }

    fn on_host(id: u64) -> ProjectOnHost {
        ProjectOnHost {
            id: crate::project::identity::ProjectId(id),
            host: "h1".into(),
        }
    }

    fn none_kept() -> Kept {
        Kept::new(broadcast::channel(8).0)
    }

    /// Each change is told in order as it's answered, and the list only when a session's mark changes.
    #[test]
    fn every_change_is_told_and_the_list_only_of_marks() {
        let (list_changed, mut list) = broadcast::channel(8);
        let drafts = Drafts::new(list_changed);
        let key = |key: &str| DraftKey::parse(key).unwrap();
        drafts.load(vec![draft("old", None, "before")]);
        let (all, revision, mut changes) = drafts.follow();
        assert_eq!((all.len(), revision), (1, 1));
        let mut told = || {
            let change = serde_json::json!(*changes.try_recv().unwrap());
            (change, std::iter::from_fn(|| list.try_recv().ok()).count())
        };
        let keep = |draft| lock(&drafts.0).insert(draft);
        keep(draft("new", None, "a new session's"));
        let (change, marks) = told();
        assert_eq!(
            (&change["draft"]["key"], &change["revision"], marks),
            (&"new".into(), &2.into(), 0)
        );
        keep(draft("box", Some(7), "h"));
        assert_eq!(told().1, 1, "session 7 has one now");
        keep(draft("box", Some(7), "hi"));
        let (change, marks) = told();
        assert_eq!(
            (&change["draft"]["text"][0]["text"], marks),
            (&"hi".into(), 0),
            "typing"
        );
        keep(draft("theirs", Some(7), "another device's"));
        assert_eq!(told().1, 0, "it still has one");
        keep(draft("new", Some(8), "submitted"));
        assert_eq!(told().1, 1);
        assert_eq!(drafts.sessions(), BTreeSet::from([7, 8]));
        lock(&drafts.0).remove(&key("theirs"));
        let gone = serde_json::json!({"gone": {"draft": "theirs", "session": 7}, "revision": 7});
        assert_eq!(told(), (gone, 1));
        lock(&drafts.0).remove(&key("old"));
        assert_eq!(told().1, 0);
        lock(&drafts.0).remove(&key("old"));
        assert!(changes.try_recv().is_err(), "gone already: nothing changed");
    }

    #[test]
    fn every_change_raises_the_revision() {
        let mut kept = none_kept();
        let key = |key: &str| DraftKey::parse(key).unwrap();
        assert_eq!(kept.insert(draft("a", None, "one")), None);
        assert_eq!(kept.revision(), 1);
        kept.insert(draft("a", None, "two"));
        assert_eq!(kept.revision(), 2);
        // Another device's box for the same session.
        kept.insert(draft("b", Some(7), "mine"));
        assert_eq!(kept.insert(draft("c", Some(7), "theirs")), Some(key("b")));
        assert_eq!(kept.revision(), 4);
        assert_eq!(kept.all().count(), 2);
        kept.remove(&key("b"));
        assert_eq!(kept.revision(), 4, "gone already: nothing changed");
        kept.remove(&key("c"));
        assert_eq!(kept.revision(), 5);
    }

    #[test]
    fn an_answer_says_whether_the_sessions_box_is_empty() {
        let mut kept = none_kept();
        let key = |key: &str| DraftKey::parse(key).unwrap();
        kept.insert(draft("theirs", Some(7), "text"));
        let wire = |answer: Answer<Draft>| serde_json::json!(answer);
        // This box never had a draft; another device's is in the session.
        assert_eq!(
            wire(kept.answer(&key("mine"), Some(7))),
            serde_json::json!({"gone": {"draft": "mine"}, "revision": 1})
        );
        assert_eq!(wire(kept.answer(&key("theirs"), None))["draft"]["key"], "theirs");
        assert_eq!(wire(kept.box_answer(7))["draft"]["key"], "theirs");
        kept.remove(&key("theirs"));
        assert_eq!(
            wire(kept.answer(&key("theirs"), Some(7))),
            serde_json::json!({"gone": {"draft": "theirs", "session": 7}, "revision": 2})
        );
        assert_eq!(
            kept.box_answer(7).in_reply(serde_json::json!({"seq": 3})),
            serde_json::json!({"seq": 3, "gone": {"session": 7}, "revision": 2})
        );
    }

    /// The apps list a new session's draft under its project, from an answer as from all of them.
    #[test]
    fn a_new_sessions_draft_is_shown_with_its_project() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::state::State::open(&dir.path().join("piton.db")).unwrap();
        let key = |key: &str| DraftKey::parse(key).unwrap();
        let mut kept = none_kept();
        for path in ["/p/app", "/p/other"] {
            state.project_at(std::path::Path::new(path)).unwrap();
        }
        // Saved, another one's, and with an image: each answer is what an app that connects then gets.
        let saved = draft("new", None, "text");
        let mut others = saved.clone();
        if let DraftTarget::NewSession { project, .. } = &mut others.target {
            *project = on_host(2);
        }
        let mut attached = others.clone();
        attached.images.push(crate::session::attachments::Attachment {
            id: "x1".into(),
            mime_type: ImageType::Png,
            size: 1,
        });
        for (changed, path) in [(saved, "/p/app"), (others, "/p/other"), (attached, "/p/other")] {
            kept.insert(changed.clone());
            let answer = kept.answer(&key("new"), None);
            let answer = answer.shown(|draft| ShownDraft::of(draft, &state)).unwrap();
            let shown = serde_json::json!(answer)["draft"].clone();
            assert_eq!(shown["project"]["path"], path);
            assert_eq!(
                shown["project"],
                serde_json::json!(state.project_at(std::path::Path::new(path)).unwrap())
            );
            assert_eq!(
                shown,
                serde_json::json!(ShownDraft::of(changed, &state).unwrap()),
                "among all"
            );
        }
        // Listing makes no project.
        let mut nobodys = draft("nobodys", None, "text");
        if let DraftTarget::NewSession { project, .. } = &mut nobodys.target {
            *project = on_host(9);
        }
        assert!(ShownDraft::of(nobodys, &state).is_err());
        kept.insert(draft("box", Some(7), "text"));
        let answer = kept.answer(&key("box"), None);
        let answer = answer.shown(|draft| ShownDraft::of(draft, &state)).unwrap();
        assert_eq!(serde_json::json!(answer)["draft"].get("project"), None);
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
