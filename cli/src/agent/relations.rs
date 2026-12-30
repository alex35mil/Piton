//! Relation requests a session's workflow tools send (`workflow_entity_started`, `pull_request_recorded`,
//! `workflow_entity_stage`, …): the daemon checks what the session may name (a workflow entity directory under its
//! source's shared folder) and runs the shared operation (`daemon/relations.rs`). Nothing asks the user: the tools report what they did, and the tracker and forge
//! stay the truth. Every answer carries the relation as stored.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{
    facts::{FactRelation, FactWorkspace},
    protected::lexical,
};
use crate::{
    daemon::Daemon,
    relations::{
        PullRequestFacts, PullRequestView, RelationError, RelationRefusal, Repository, Source, TrackerItem,
        TrackerItemId, WorkflowEntityFacts, WorkflowEntityOwner, WorkflowEntityRef, WorkflowEntityShape,
        WorkflowEntityStart, WorkflowEntitySummary, WorkflowEntityView, WorkflowState,
        blocker::{BlockerChange, BlockerView, ItemBlocker, NewBlocker},
    },
    session::{SessionKey, context::PullState},
};

/// Where a workflow tool's step moves an entity's stage. The daemon reads what the branch would ship itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(tag = "stage", rename_all = "snake_case", deny_unknown_fields)]
pub enum StageRequest {
    Planning,
    Implementing,
    /// Its result is reviewed and reported.
    Ready,
    Shipped,
    Canceled,
}

/// A started entity's facts as a request carries them; `directory` is absolute.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowEntityRequest {
    pub directory: PathBuf,
    pub owner: WorkflowEntityOwner,
    pub shape: WorkflowEntityShape,
    #[serde(default)]
    pub parent: Option<TrackerItemId>,
    pub workflow: WorkflowState,
    /// The workflow state's revision the tool read; none for an entity not started yet.
    #[serde(default)]
    pub revision: Option<u64>,
    /// The entity's current directory (absolute), for a change that moves it and replaces its item at once.
    #[serde(default)]
    pub from: Option<PathBuf>,
}

/// A part's PR: its title.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartRequest {
    pub title: String,
}

/// What a workflow tool does to an entity's blockers ([`BlockerChange`]); directories are absolute.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BlockerRequest {
    Read { blockers: Vec<ItemBlocker> },
    Add { blocker: NewBlockerRequest },
    Remove { blocker: ByRequest },
    Waive,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum NewBlockerRequest {
    TrackerItem { read: ItemBlocker },
    Directory { directory: PathBuf },
}

/// How the `relations` read names an entity; a directory is absolute.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ByRequest {
    Directory { directory: PathBuf },
    TrackerItem { item: TrackerItemId },
}

/// What a session's workflow tools ask about relations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelationRequest {
    WorkflowEntityStarted {
        entity: WorkflowEntityRequest,
        start: WorkflowEntityStart,
    },
    WorkflowEntityChanged(WorkflowEntityRequest),
    WorkflowEntityWorkflow {
        directory: PathBuf,
        revision: u64,
        workflow: WorkflowState,
    },
    PlanPublished {
        directory: PathBuf,
        url: String,
    },
    ChildrenPlanned {
        parent: TrackerItemId,
        children: Vec<TrackerItem>,
    },
    PullRequestRecorded {
        directory: PathBuf,
        repository: Repository,
        number: u64,
        url: String,
        head: String,
        target: String,
        part: Option<PartRequest>,
    },
    PullRequestForgotten {
        directory: PathBuf,
        repository: Repository,
        number: u64,
    },
    WorkflowEntityStage {
        directory: PathBuf,
        to: StageRequest,
    },
    PullRequestState {
        repository: Repository,
        number: u64,
        state: PullState,
    },
    /// What blocks an entity: changed, or only read.
    WorkflowEntityBlockers {
        of: ByRequest,
        change: Option<BlockerRequest>,
    },
    Relations {
        by: ByRequest,
    },
    WorkflowEntities,
}

/// What a request does to the relations: records something (the source's watched sessions' widgets and the session list then
/// read again), or only reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    Records,
    Reads,
}

/// What a relation request answers.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RelationAnswer {
    /// A workflow entity and its relations, as stored after the request.
    Relations { workflow_entity: Box<WorkflowEntityView> },
    /// The source's started workflow entities.
    WorkflowEntities {
        workflow_entities: Vec<WorkflowEntitySummary>,
    },
    /// A pull request with its kept state.
    PullRequest { pull_request: PullRequestView },
    /// An entity's open blockers, as kept after the request; none for one that hasn't started.
    Blockers { blockers: Vec<BlockerView> },
    /// The request breaks the relations' rules; nothing changed.
    RefusedRelation { refusal: RelationRefusal, message: String },
    /// The state database failed.
    Failed { message: String },
    /// The session ended.
    Ended,
}

impl From<RelationError> for RelationAnswer {
    fn from(error: RelationError) -> Self {
        match error {
            RelationError::Refused(refusal) => RelationAnswer::RefusedRelation {
                message: refusal.to_string(),
                refusal,
            },
            RelationError::State(e) => RelationAnswer::Failed { message: e.to_string() },
        }
    }
}

/// The session's checkouts: where it runs, and its source, whose shared folder holds the entities (a worker's links to
/// it).
pub(super) struct Checkouts {
    checkout: PathBuf,
    pub(super) source: PathBuf,
}

impl Checkouts {
    pub(super) fn of(workspace: &FactWorkspace) -> Self {
        Checkouts {
            checkout: workspace.checkout.clone(),
            source: match &workspace.relation {
                FactRelation::Source => workspace.checkout.clone(),
                FactRelation::Worker { source, .. } => source.clone(),
            },
        }
    }

    /// `directory` as the relations keep it: relative to the shared folder, under `epics/` or `tasks/`, with a name.
    pub(super) fn workflow_entity_directory(&self, directory: &Path) -> Result<PathBuf, RelationRefusal> {
        let outside = || RelationRefusal::OutsideShared {
            directory: directory.to_path_buf(),
        };
        let clean = lexical(directory);
        let relative = [&self.source, &self.checkout]
            .into_iter()
            .find_map(|root| clean.strip_prefix(root.join(crate::config::LOCAL_DIR)).ok())
            .ok_or_else(outside)?;
        let mut parts = relative.components();
        match (parts.next(), parts.next()) {
            (Some(root), Some(_)) if root.as_os_str() == "epics" || root.as_os_str() == "tasks" => {
                Ok(relative.to_path_buf())
            }
            (Some(_) | None, _) => Err(outside()),
        }
    }

    fn entity_ref(&self, by: ByRequest) -> Result<WorkflowEntityRef, RelationRefusal> {
        Ok(match by {
            ByRequest::Directory { directory } => WorkflowEntityRef::Directory {
                directory: self.workflow_entity_directory(&directory)?,
            },
            ByRequest::TrackerItem { item } => WorkflowEntityRef::TrackerItem { item },
        })
    }

    fn blocker_change(&self, request: BlockerRequest) -> Result<BlockerChange, RelationRefusal> {
        Ok(match request {
            BlockerRequest::Read { blockers } => BlockerChange::Read { blockers },
            BlockerRequest::Add {
                blocker: NewBlockerRequest::TrackerItem { read },
            } => BlockerChange::Add {
                blocker: NewBlocker::TrackerItem(read),
            },
            BlockerRequest::Add {
                blocker: NewBlockerRequest::Directory { directory },
            } => BlockerChange::Add {
                blocker: NewBlocker::Directory(self.workflow_entity_directory(&directory)?),
            },
            BlockerRequest::Remove { blocker } => BlockerChange::Remove {
                blocker: self.entity_ref(blocker)?,
            },
            BlockerRequest::Waive => BlockerChange::Waive,
        })
    }

    fn workflow_entity(&self, request: WorkflowEntityRequest) -> Result<WorkflowEntityFacts, RelationRefusal> {
        Ok(WorkflowEntityFacts {
            directory: self.workflow_entity_directory(&request.directory)?,
            owner: request.owner,
            shape: request.shape,
            parent: request.parent,
            workflow: request.workflow,
            revision: request.revision,
            from: request
                .from
                .map(|from| self.workflow_entity_directory(&from))
                .transpose()?,
        })
    }
}

/// Answers one request from `session`'s pi. A request that recorded something has the source's watched sessions' widgets
/// and the session list read again.
pub fn serve(daemon: &std::sync::Arc<Daemon>, session: SessionKey, request: RelationRequest) -> RelationAnswer {
    let effect = match &request {
        RelationRequest::WorkflowEntityStarted { .. }
        | RelationRequest::WorkflowEntityChanged(_)
        | RelationRequest::WorkflowEntityWorkflow { .. }
        | RelationRequest::PlanPublished { .. }
        | RelationRequest::ChildrenPlanned { .. }
        | RelationRequest::PullRequestRecorded { .. }
        | RelationRequest::PullRequestForgotten { .. }
        | RelationRequest::WorkflowEntityStage { .. }
        | RelationRequest::PullRequestState { .. }
        | RelationRequest::WorkflowEntityBlockers { change: Some(_), .. } => Effect::Records,
        RelationRequest::Relations { .. }
        | RelationRequest::WorkflowEntities
        | RelationRequest::WorkflowEntityBlockers { change: None, .. } => Effect::Reads,
    };
    let Some(handle) = daemon.session(session) else {
        return RelationAnswer::Ended;
    };
    let checkouts = Checkouts::of(&handle.facts.workspace);
    let source = checkouts.source.clone();
    let answer = answer(daemon, session, &checkouts, request);
    match (effect, &answer) {
        (
            Effect::Records,
            RelationAnswer::Relations { .. }
            | RelationAnswer::WorkflowEntities { .. }
            | RelationAnswer::PullRequest { .. }
            | RelationAnswer::Blockers { .. },
        ) => daemon.relations_changed(&source),
        (
            Effect::Records,
            RelationAnswer::RefusedRelation { .. } | RelationAnswer::Failed { .. } | RelationAnswer::Ended,
        )
        | (Effect::Reads, _) => {}
    }
    answer
}

/// Answers one request in the session's `checkouts`.
fn answer(
    daemon: &std::sync::Arc<Daemon>,
    session: SessionKey,
    checkouts: &Checkouts,
    request: RelationRequest,
) -> RelationAnswer {
    let source = checkouts.source.clone();
    let intent = Source::Intent { session };
    let workflow_entity = |view: Result<WorkflowEntityView, RelationError>| match view {
        Ok(view) => RelationAnswer::Relations {
            workflow_entity: Box::new(view),
        },
        Err(e) => e.into(),
    };
    let refused = |refusal: RelationRefusal| RelationAnswer::from(RelationError::from(refusal));
    match request {
        RelationRequest::WorkflowEntityStarted { entity, start } => match checkouts.workflow_entity(entity) {
            Ok(facts) => workflow_entity(daemon.workflow_entity_started(&source, &facts, start, session)),
            Err(refusal) => refused(refusal),
        },
        RelationRequest::WorkflowEntityChanged(request) => match checkouts.workflow_entity(request) {
            Ok(facts) => workflow_entity(daemon.workflow_entity_changed(&source, &facts, session)),
            Err(refusal) => refused(refusal),
        },
        RelationRequest::WorkflowEntityWorkflow {
            directory,
            revision,
            workflow,
        } => match checkouts.workflow_entity_directory(&directory) {
            Ok(directory) => workflow_entity(daemon.workflow_entity_workflow(&source, &directory, revision, &workflow)),
            Err(refusal) => refused(refusal),
        },
        RelationRequest::PullRequestForgotten {
            directory,
            repository,
            number,
        } => match checkouts.workflow_entity_directory(&directory) {
            Ok(directory) => workflow_entity(daemon.pull_request_forgotten(&source, &directory, &repository, number)),
            Err(refusal) => refused(refusal),
        },
        RelationRequest::WorkflowEntities => match daemon.started_workflow_entities(&source) {
            Ok(workflow_entities) => RelationAnswer::WorkflowEntities { workflow_entities },
            Err(e) => e.into(),
        },
        RelationRequest::PlanPublished { directory, url } => match checkouts.workflow_entity_directory(&directory) {
            Ok(directory) => workflow_entity(daemon.plan_published(&source, &directory, &url)),
            Err(refusal) => refused(refusal),
        },
        RelationRequest::ChildrenPlanned { parent, children } => {
            workflow_entity(daemon.children_planned(&source, &parent, &children))
        }
        RelationRequest::PullRequestRecorded {
            directory,
            repository,
            number,
            url,
            head,
            target,
            part,
        } => match checkouts.workflow_entity_directory(&directory) {
            Ok(directory) => {
                let pull_request = PullRequestFacts {
                    repository,
                    number,
                    url,
                    head,
                    target,
                    part: part.map(|p| p.title),
                };
                workflow_entity(daemon.pull_request_recorded(&source, &directory, &pull_request))
            }
            Err(refusal) => refused(refusal),
        },
        RelationRequest::WorkflowEntityStage { directory, to } => {
            match checkouts.workflow_entity_directory(&directory) {
                Ok(directory) => {
                    workflow_entity(daemon.workflow_entity_stage(&source, &directory, &checkouts.checkout, to))
                }
                Err(refusal) => refused(refusal),
            }
        }
        RelationRequest::PullRequestState {
            repository,
            number,
            state,
        } => match daemon.pull_request_state(&repository, number, state, intent) {
            Ok(pull_request) => RelationAnswer::PullRequest { pull_request },
            Err(e) => e.into(),
        },
        RelationRequest::WorkflowEntityBlockers { of, change } => {
            let request = checkouts.entity_ref(of).and_then(|of| {
                let change = change.map(|change| checkouts.blocker_change(change)).transpose()?;
                Ok((of, change))
            });
            match request {
                Ok((of, change)) => match daemon.change_blockers(&source, &of, change.as_ref(), session) {
                    Ok(blockers) => RelationAnswer::Blockers { blockers },
                    Err(e) => e.into(),
                },
                Err(refusal) => refused(refusal),
            }
        }
        RelationRequest::Relations { by } => match checkouts.entity_ref(by) {
            Ok(by) => workflow_entity(daemon.workflow_entity_relations(&source, &by)),
            Err(refusal) => refused(refusal),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_directories_are_under_the_shared_folder() {
        let checkouts = Checkouts {
            checkout: "/p/app.workers/fix".into(),
            source: "/p/app".into(),
        };
        let ok = |path: &str| checkouts.workflow_entity_directory(Path::new(path));
        assert_eq!(
            ok("/p/app/.piton/.local/epics/1-x").unwrap(),
            PathBuf::from("epics/1-x")
        );
        assert_eq!(
            ok("/p/app.workers/fix/.piton/.local/tasks/2-y/").unwrap(),
            PathBuf::from("tasks/2-y"),
            "through the worker's link"
        );
        assert_eq!(
            ok("/p/app/.piton/.local/epics/1-x/tasks/3-z").unwrap(),
            PathBuf::from("epics/1-x/tasks/3-z")
        );
        for outside in [
            "/p/app/.piton/.local/epics",
            "/p/app/.piton/.local/gigs/4-w",
            "/p/app/.piton/.local/epics/../../config.toml",
            "/p/app/.piton/.local/tasks/../../../src",
            "/p/other/.piton/.local/tasks/5-v",
            "relative/.piton/.local/tasks/5-v",
        ] {
            assert!(
                matches!(ok(outside), Err(RelationRefusal::OutsideShared { .. })),
                "{outside}"
            );
        }
    }
}
