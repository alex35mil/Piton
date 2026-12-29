//! Where workflow entities' work stands (`relations/stage.rs`), as the daemon moves it: a workflow tool's step, a session
//! that launched, and a run that settled. After Ready, a settled run is compared with what the branch would ship then
//! (`project/shipped.rs`): a run that changed the work puts it back to Implementing.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
};

use super::{Daemon, lock};
use crate::{
    agent::relations::StageRequest,
    project::shipped::ShippedContent,
    relations::{
        RelationError, SessionWork, WorkflowEntityRef, WorkflowEntityShape, WorkflowEntityState, WorkflowEntityView,
        stage::{ReadyContent, Stage, StageEvent},
    },
    session::{ListedState, Record, SessionKey, SessionStatus},
};

/// When a session's checkout is compared with what was reported as ready.
#[derive(Debug, Clone, Copy)]
pub(super) enum Compared {
    Launched,
    Settled,
}

impl Daemon {
    /// A workflow tool's step moved the entity at `directory`, worked on in `checkout`.
    pub fn workflow_entity_stage(
        &self,
        source: &Path,
        directory: &Path,
        checkout: &Path,
        to: StageRequest,
    ) -> Result<WorkflowEntityView, RelationError> {
        let event = match to {
            StageRequest::Planning => StageEvent::Planning,
            StageRequest::Implementing => StageEvent::Implementing,
            StageRequest::Shipped => StageEvent::Shipped,
            StageRequest::Canceled => StageEvent::Canceled,
            StageRequest::Ready => {
                let by = WorkflowEntityRef::Directory {
                    directory: directory.to_path_buf(),
                };
                let view = lock(&self.state).workflow_entity_relations(source, &by)?;
                let shipped = match &view.state {
                    WorkflowEntityState::Started { shape, .. } => shipped(checkout, shape),
                    WorkflowEntityState::Planned => None,
                };
                StageEvent::Reported {
                    content: match shipped {
                        Some(shipped) => ReadyContent::Recorded { shipped },
                        None => ReadyContent::Unread,
                    },
                }
            }
        };
        lock(&self.state).move_stage(source, directory, event)
    }

    /// Session `key` went to `status`: when its run ended, what it did to the work decides whether it's still ready.
    pub(super) fn stage_status(self: &Arc<Self>, key: SessionKey, status: SessionStatus) {
        match status {
            SessionStatus::Idle | SessionStatus::Stopping => {
                lock(&self.first_runs).remove(&key);
                self.compare_ready(key, Compared::Settled)
            }
            SessionStatus::Working | SessionStatus::NeedsInput => {}
        }
    }

    /// Whether a listed session with no workflow entity is on its way to one: it's for a tracker item, and its first run is
    /// going on. Later runs, and one that asks the user, show the session's own status.
    pub(super) fn starting(&self, record: &Record, state: &ListedState) -> bool {
        record.item.is_some()
            && state.status() == Some(SessionStatus::Working)
            && lock(&self.first_runs).contains(&record.key)
    }

    /// Compares session `key`'s checkout with what its entity reported as ready, off the async runtime. Only that is read.
    pub(super) fn compare_ready(self: &Arc<Self>, key: SessionKey, when: Compared) {
        let Some(record) = self.records.get(key) else { return };
        let Some(checkout) = record.workspace() else { return };
        let daemon = self.clone();
        tokio::task::spawn_blocking(move || {
            let kept = lock(&daemon.state).session_stage(key);
            let shape = match kept {
                Ok(Some((Stage::Ready { .. }, shape))) => shape,
                Ok(Some((Stage::Planning | Stage::Implementing | Stage::Shipped | Stage::Canceled, _)) | None) => {
                    return;
                }
                Err(e) => return crate::log!("session {key}: can't read its work's stage: {e}"),
            };
            let Some(shipped) = shipped(&checkout, &shape) else {
                return;
            };
            let event = match when {
                Compared::Launched => StageEvent::Launched { shipped },
                Compared::Settled => StageEvent::Settled { shipped },
            };
            let moved = lock(&daemon.state).move_session_stage(key, event);
            match moved {
                Ok(true) => daemon.relations_changed(&record.project),
                Ok(false) => {}
                Err(e) => crate::log!("session {key}: can't keep its work's stage: {e}"),
            }
        });
    }

    /// The work each session is on, for the session list.
    pub(super) fn session_works(&self) -> BTreeMap<SessionKey, SessionWork> {
        let stages = match lock(&self.state).session_stages() {
            Ok(stages) => stages,
            Err(e) => {
                crate::log!("relations: can't read the sessions' stages: {e}");
                return BTreeMap::new();
            }
        };
        let blocked = self.blocked_sessions();
        stages
            .into_iter()
            .map(|(key, stage)| {
                let blocked = blocked.contains(&key);
                (key, SessionWork { stage, blocked })
            })
            .collect()
    }

    /// The work session `key` is on.
    pub(super) fn session_work(&self, key: SessionKey) -> Option<SessionWork> {
        let stage = match lock(&self.state).session_stage(key) {
            Ok(stage) => stage.map(|(stage, _)| stage)?,
            Err(e) => {
                crate::log!("session {key}: can't read its work's stage: {e}");
                return None;
            }
        };
        let blocked = self.blocked_sessions().contains(&key);
        Some(SessionWork { stage, blocked })
    }

    fn blocked_sessions(&self) -> BTreeSet<SessionKey> {
        match lock(&self.state).blocked_sessions() {
            Ok(sessions) => sessions,
            Err(e) => {
                crate::log!("relations: can't read which sessions' work waits: {e}");
                BTreeSet::new()
            }
        }
    }
}

/// What `checkout` would ship for an entity of `shape`. None while the work's branch isn't checked out: on the base itself (a
/// restored Task before its branch is, or one back on `main`), and on a detached `HEAD` (the user reviewing the diff).
/// None too, logged, when it can't be read. The stage then stays.
fn shipped(checkout: &Path, shape: &WorkflowEntityShape) -> Option<ShippedContent> {
    let base = match shape {
        WorkflowEntityShape::Task { branch } => &branch.target,
        WorkflowEntityShape::Epic { branches } | WorkflowEntityShape::ParentTask { branches } => &branches.base,
    };
    match ShippedContent::read(checkout, base) {
        Ok(shipped) => shipped.branch().is_some_and(|branch| branch != base).then_some(shipped),
        Err(e) => {
            crate::log!("{}: can't read what it would ship: {e}", checkout.display());
            None
        }
    }
}
