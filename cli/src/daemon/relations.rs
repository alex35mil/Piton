//! Work relations, for every caller: a session's workflow tools (`agent/relations.rs`), the daemon's own worker and
//! session operations, the session widgets' reads and their live read's write-back, and the session list's groups. Each
//! operation runs in one transaction on the state database (`state/relations.rs`) and answers with what's stored. A
//! read that fails is logged and reads as nothing: what it feeds (a worker's base, the widgets, the list) carries on.

use std::path::Path;

use super::chats::ParentRecorded;
use crate::{
    project::place::CheckoutPlace,
    relations::{
        FoundPart, Kept, LinkedRecord, LocalWork, ParentKind, ParentRecord, PullRequestFacts, PullRequestView,
        RelationError, Repository, SessionTrackerItem, Source, TrackerItem, TrackerItemId, TrackerItemStatus,
        TrackerItemView, WorkBase, WorkRecord, WorkerRow, WorkflowEntityFacts, WorkflowEntityKind, WorkflowEntityOwner,
        WorkflowEntityRef, WorkflowEntityStart, WorkflowEntitySummary, WorkflowEntityView, WorkflowState,
    },
    session::{
        SessionKey,
        context::{Checks, PullState},
        lock, now_ms,
    },
};

type Result<T> = std::result::Result<T, RelationError>;

impl super::Daemon {
    /// An entity started in `source` by `session`, which takes its item up. A session that starts an Epic or a parent
    /// Task becomes its chat's (`start` says whether it does, `chats/parents.rs`).
    pub fn workflow_entity_started(
        self: &std::sync::Arc<Self>,
        source: &Path,
        facts: &WorkflowEntityFacts,
        start: WorkflowEntityStart,
        session: SessionKey,
    ) -> Result<WorkflowEntityView> {
        let before = self.entity_kind(source, &facts.owner);
        let view = lock(&self.state).start_workflow_entity(source, facts, session, now_ms())?;
        match start {
            WorkflowEntityStart::New => lock(&self.state).owe_status(source, &facts.directory)?,
            WorkflowEntityStart::Restored | WorkflowEntityStart::Resumed => {}
        }
        self.became_parent(source, facts, before, ParentRecorded::Started(start), session);
        Ok(view)
    }

    /// `session` changed a recorded entity's facts. One whose Task became a parent, or an Epic, becomes its chat's.
    pub fn workflow_entity_changed(
        self: &std::sync::Arc<Self>,
        source: &Path,
        facts: &WorkflowEntityFacts,
        session: SessionKey,
    ) -> Result<WorkflowEntityView> {
        let before = self.entity_kind(source, &facts.owner);
        let view = lock(&self.state).change_workflow_entity(source, facts)?;
        self.became_parent(source, facts, before, ParentRecorded::Changed, session);
        Ok(view)
    }

    /// The recorded kind of the entity `owner` names, when it's a tracked one already started.
    fn entity_kind(&self, source: &Path, owner: &WorkflowEntityOwner) -> Option<WorkflowEntityKind> {
        match owner {
            WorkflowEntityOwner::Tracked { item } => logged(
                source,
                "entity kind",
                lock(&self.state).workflow_entity_kind(source, &item.id),
            ),
            WorkflowEntityOwner::Local { .. } => None,
        }
    }

    /// A tracked item `session` recorded as an Epic's or a parent Task's now, and not before (`before` is its recorded
    /// kind then; a converted Linear Task's Project had none): the session moves into the parent's chat.
    fn became_parent(
        self: &std::sync::Arc<Self>,
        source: &Path,
        facts: &WorkflowEntityFacts,
        before: Option<WorkflowEntityKind>,
        recorded: ParentRecorded,
        session: SessionKey,
    ) {
        let WorkflowEntityOwner::Tracked { item } = &facts.owner else {
            return;
        };
        let kind = match (before, facts.shape.kind()) {
            (Some(WorkflowEntityKind::Task) | None, WorkflowEntityKind::Epic) => ParentKind::Epic,
            (Some(WorkflowEntityKind::Task) | None, WorkflowEntityKind::ParentTask) => ParentKind::Task,
            (Some(WorkflowEntityKind::Task) | None, WorkflowEntityKind::Task)
            | (
                Some(WorkflowEntityKind::Epic | WorkflowEntityKind::ParentTask),
                WorkflowEntityKind::Task | WorkflowEntityKind::Epic | WorkflowEntityKind::ParentTask,
            ) => return,
        };
        self.move_into_parent_chat(source, item, kind, recorded, session);
    }

    /// A started entity's workflow state, over the revision the tool read.
    pub fn workflow_entity_workflow(
        &self,
        source: &Path,
        directory: &Path,
        revision: u64,
        workflow: &WorkflowState,
    ) -> Result<WorkflowEntityView> {
        lock(&self.state).set_workflow(source, directory, revision, workflow)
    }

    /// A pull request the forge proved isn't the entity's.
    pub fn pull_request_forgotten(
        &self,
        source: &Path,
        directory: &Path,
        repository: &Repository,
        number: u64,
    ) -> Result<WorkflowEntityView> {
        lock(&self.state).forget_pull_request(source, directory, repository, number)
    }

    /// The source's started workflow entities.
    pub fn started_workflow_entities(&self, source: &Path) -> Result<Vec<WorkflowEntitySummary>> {
        lock(&self.state).started_workflow_entities(source)
    }

    pub fn plan_published(&self, source: &Path, directory: &Path, url: &str) -> Result<WorkflowEntityView> {
        lock(&self.state).publish_plan(source, directory, url)
    }

    pub fn children_planned(
        &self,
        source: &Path,
        parent: &TrackerItemId,
        children: &[TrackerItem],
    ) -> Result<WorkflowEntityView> {
        lock(&self.state).plan_children(source, parent, children)
    }

    pub fn pull_request_recorded(
        &self,
        source: &Path,
        directory: &Path,
        pull: &PullRequestFacts,
    ) -> Result<WorkflowEntityView> {
        lock(&self.state).record_pull_request(source, directory, pull, now_ms())
    }

    /// A pull request's state as `source` knows it now.
    pub fn pull_request_state(
        &self,
        repository: &Repository,
        number: u64,
        state: PullState,
        source: Source,
    ) -> Result<PullRequestView> {
        lock(&self.state).set_pull_request_state(repository, number, kept(state, source))
    }

    pub fn workflow_entity_relations(&self, source: &Path, by: &WorkflowEntityRef) -> Result<WorkflowEntityView> {
        lock(&self.state).workflow_entity_relations(source, by)
    }

    /// What `item` starts from in `source`, for a new worker; none when the relations don't know.
    pub(super) fn work_base(&self, source: &Path, item: &TrackerItemId) -> Option<WorkBase> {
        logged(source, "work base", lock(&self.state).work_base(source, item))
    }

    /// What the relations say about `item` in `source`, for its session's widgets.
    pub(super) fn work(&self, source: &Path, item: &TrackerItemId) -> Option<WorkRecord> {
        logged(source, "work", lock(&self.state).work(source, item))
    }

    /// The local Task `session` works on.
    pub(super) fn session_local_work(&self, source: &Path, session: SessionKey) -> Option<LocalWork> {
        logged(
            source,
            "local work",
            lock(&self.state).session_local_work(source, session),
        )
    }

    /// What waits for the work `session` is on, with what the tracker says it blocks.
    pub(super) fn blocks(
        &self,
        source: &Path,
        session: SessionKey,
        item: Option<&TrackerItemId>,
        read: &[TrackerItem],
    ) -> Vec<LinkedRecord> {
        let found = lock(&self.state).blocks(source, session, item, read);
        logged(source, "blocked work", found.map(Some)).unwrap_or_default()
    }

    /// The items `session` took up, in order, with what its Work widget's History shows.
    pub(super) fn session_tracker_items(&self, source: &Path, session: SessionKey) -> Vec<SessionTrackerItem> {
        logged(
            source,
            "session items",
            lock(&self.state).session_tracker_items(source, session).map(Some),
        )
        .unwrap_or_default()
    }

    /// Every session's current item, for the session list.
    pub(super) fn current_tracker_items(&self) -> std::collections::BTreeMap<SessionKey, TrackerItem> {
        match lock(&self.state).current_tracker_items() {
            Ok(items) => items,
            Err(e) => {
                crate::log!("relations: can't read the sessions' current items: {e}");
                std::collections::BTreeMap::new()
            }
        }
    }

    /// An item with its kept Status.
    pub(super) fn kept_tracker_item(&self, item: &TrackerItemId) -> Option<TrackerItemView> {
        match lock(&self.state).tracker_item(item) {
            Ok(view) => view,
            Err(e) => {
                crate::log!("relations: can't read {item}: {e}");
                None
            }
        }
    }

    /// How far the work on `item` is in `source`: by its stage once it started there, else the tracker's last-known Status.
    pub(super) fn item_status(&self, source: &Path, item: &TrackerItemId) -> Option<TrackerItemStatus> {
        logged(source, "item status", lock(&self.state).item_status(source, item))
    }

    /// `source`'s Epics and parent Tasks with their children, for the session list's groups.
    pub(super) fn parents(&self, source: &Path) -> Vec<ParentRecord> {
        logged(source, "parents", lock(&self.state).parents(source).map(Some)).unwrap_or_default()
    }

    /// The recorded workers of the project at `place`, none of another one whose source had its path.
    pub(super) fn place_worker_rows(&self, place: &CheckoutPlace) -> Vec<WorkerRow> {
        let project = match self.project_of(place) {
            Ok(found) => found.project,
            Err(e) => {
                crate::log!("relations: can't tell whose {} is: {e}", place.source().display());
                None
            }
        };
        let Some(project) = project else {
            return Vec::new();
        };
        let rows = lock(&self.state).project_workers(project);
        logged(place.source(), "workers", rows.map(Some).map_err(RelationError::from)).unwrap_or_default()
    }

    /// The recorded workers of every project that had `source`'s path, for one worker named by its own
    /// (`State::workers`).
    pub(super) fn worker_rows(&self, source: &Path) -> Vec<WorkerRow> {
        match lock(&self.state).workers(source) {
            Ok(rows) => rows,
            Err(e) => {
                crate::log!("relations: can't read {}'s workers: {e}", source.display());
                Vec::new()
            }
        }
    }

    /// What a live read of the tracker found about `item` in `source`. A failed write is logged; the widgets show what's
    /// kept. A Status that changed is a parent's notice. Answers when the latest hold the read met ends (a tool's report
    /// too young to correct), for a read then.
    pub(super) fn tracker_item_read(
        self: &std::sync::Arc<Self>,
        source: &Path,
        item: &TrackerItem,
        status: Option<TrackerItemStatus>,
        at: u64,
    ) -> Option<u64> {
        let read = lock(&self.state).read_tracker_item(source, item, status, at);
        match read {
            Ok(read) => {
                if let Some(status) = read.status {
                    self.child_status(source, &item.id, status);
                }
                read.held
            }
            Err(e) => {
                crate::log!("relations: can't keep the read of {}: {e}", item.id);
                None
            }
        }
    }

    /// The part PRs a live read of the forge found for `item` in `source`: the ones the relations don't have become its
    /// Task's parts. A PR another entity records is left there and logged; a failed write is logged. Answers when the
    /// latest hold the read met ends.
    pub(super) fn parts_read(&self, source: &Path, item: &TrackerItemId, parts: &[FoundPart], at: u64) -> Option<u64> {
        match lock(&self.state).read_parts(source, item, parts, at) {
            Ok(read) => {
                for number in read.elsewhere {
                    crate::debug!("relations: {item}'s part PR #{number} is recorded for another entity");
                }
                read.held
            }
            Err(e) => {
                crate::log!("relations: can't keep the parts read of {item}: {e}");
                None
            }
        }
    }

    /// What a live read of the forge found about `repository`'s pull requests. Answers when the latest hold the read
    /// met ends.
    pub(super) fn pull_requests_read(
        &self,
        repository: &Repository,
        reads: impl IntoIterator<Item = (u64, PullState, Option<Checks>)>,
        at: u64,
    ) -> Option<u64> {
        match lock(&self.state).read_pull_requests(repository, reads, at) {
            Ok(held) => held,
            Err(e) => {
                crate::log!(
                    "relations: can't keep the read of {}'s pull requests: {e}",
                    repository.as_str()
                );
                None
            }
        }
    }

    /// A relation changed in `source`, by a session's workflow tools or a read: what moved is told and published, every watched session there reads its context
    /// again, a newly recorded Epic or parent Task gets its chat (listed, no pi), and the session list (its groups) is
    /// sent again.
    pub fn relations_changed(self: &std::sync::Arc<Self>, source: &Path) {
        self.statuses_moved(source);
        self.context_relations_changed(source);
        self.ensure_listed_chats();
        let _ = self.list_changed.send(());
    }

    /// A worker of `project` was created: its row. A failed write is logged; the worker exists either way.
    pub(super) fn worker_created(
        &self,
        project: crate::project::identity::ProjectId,
        made: &crate::project::MadeWorker,
    ) {
        let worker = &made.worker;
        if let Err(e) = lock(&self.state).worker_made(project, worker, &made.repository, now_ms()) {
            crate::log!("worker {}: can't record it: {e}", worker.path.display());
        }
    }
}

fn logged<T>(source: &Path, what: &str, result: Result<Option<T>>) -> Option<T> {
    match result {
        Ok(value) => value,
        Err(e) => {
            crate::log!("relations: can't read {what} in {}: {e}", source.display());
            None
        }
    }
}

fn kept<T>(value: T, source: Source) -> Kept<T> {
    Kept {
        value,
        source,
        at: now_ms(),
    }
}
