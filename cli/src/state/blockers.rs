//! What blocks started workflow entities, in the state database (`workflow_entity_blockers`, `crate::relations::blocker`).
//! Each operation is one transaction. Only open blockers have a row: finding a finished one drops it.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use rusqlite::params;

use super::{
    db::State,
    relations::{Result, Tx, WorkflowEntityRow},
};
use crate::{
    relations::{
        Change, Kept, LinkedRecord, RelationRefusal, Repository, Source, TrackerItem, TrackerItemId, TrackerItemStatus,
        TrackerItemView, WorkflowEntityRef,
        blocker::{
            BlockerChange, BlockerKey, BlockerView, Hold, ItemBlocker, NewBlocker, ShownBlocker, Standing, Unblocked,
            UnblockedBy, finished, item_name,
        },
        stage::Stage,
    },
    session::{SessionKey, context::PullState},
};

/// What a change to an entity's blockers came to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangedBlockers {
    /// Its open blockers now.
    pub blockers: Vec<BlockerView>,
    /// It waited before, and doesn't now.
    pub unblocked: Option<Unblocked>,
}

/// What to read about a project's waiting blockers: the items on the tracker, and the open pull requests of the ones started
/// here on the forge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitedFor {
    pub source: PathBuf,
    pub items: Vec<TrackerItem>,
    pub pull_requests: Vec<(Repository, u64)>,
}

impl Tx<'_> {
    /// The entity's open blockers, as stored.
    fn blockers(&self, entity: i64) -> Result<Vec<(BlockerKey, Hold)>> {
        let rows: Vec<(String, String)> = {
            let mut statement = self
                .tx
                .prepare("SELECT blocker, hold FROM workflow_entity_blockers WHERE workflow_entity = ?1 ORDER BY rowid")
                .map_err(|e| self.sql(e))?;
            statement
                .query_map(params![entity], |r| Ok((r.get(0)?, r.get(1)?)))
                .and_then(Iterator::collect)
                .map_err(|e| self.sql(e))?
        };
        rows.iter()
            .map(|(blocker, hold)| Ok((self.decode("blocker", blocker)?, self.decode("blocker's hold", hold)?)))
            .collect()
    }

    pub(super) fn waits(&self, entity: i64) -> Result<bool> {
        Ok(self.blockers(entity)?.iter().any(|(_, hold)| match hold {
            Hold::Waits => true,
            Hold::Waived => false,
        }))
    }

    /// Adds a blocker the entity waits for; one it has already keeps its hold.
    fn put_blocker(&self, entity: i64, blocker: &BlockerKey) -> Result<()> {
        self.tx
            .execute(
                "INSERT INTO workflow_entity_blockers (workflow_entity, blocker, hold) VALUES (?1, ?2, ?3) \
                 ON CONFLICT DO NOTHING",
                params![entity, self.json(blocker)?, self.json(&Hold::Waits)?],
            )
            .map_err(|e| self.sql(e))?;
        Ok(())
    }

    fn drop_blocker(&self, entity: i64, blocker: &BlockerKey) -> Result<()> {
        self.tx
            .execute(
                "DELETE FROM workflow_entity_blockers WHERE workflow_entity = ?1 AND blocker = ?2",
                params![entity, self.json(blocker)?],
            )
            .map_err(|e| self.sql(e))?;
        Ok(())
    }

    /// An entity as a blocker: its item, or itself for a local Task.
    fn blocker_key(&self, row: &WorkflowEntityRow) -> Result<BlockerKey> {
        Ok(match &row.tracker_item {
            Some(item) => BlockerKey::TrackerItem {
                item: self.tracker_item_id(item)?,
            },
            None => BlockerKey::Task { entity: row.id },
        })
    }

    /// Whether a blocker is finished: by its stage once it started in `source`, else by the tracker: `closed` are the items it
    /// has closed itself with no Status that says so, and the rest go by their Status as last known.
    fn blocker_finished(&self, source: &Path, blocker: &BlockerKey, closed: &[TrackerItemId]) -> Result<bool> {
        let (entity, tracker) = match blocker {
            BlockerKey::TrackerItem { item } => {
                let status = self.tracker_item_view(&item.to_string())?.status;
                let by_status = status.and_then(|kept| finished(&kept.value)).unwrap_or(false);
                let entity = self.workflow_entity_by_tracker_item(source, item)?;
                (entity.map(|row| row.id), closed.contains(item) || by_status)
            }
            BlockerKey::Task { entity } => (Some(*entity), false),
        };
        let started = match entity {
            Some(entity) => self.lifecycle(entity)?,
            None => None,
        };
        let by_stage = started.and_then(|lifecycle| finished(&TrackerItemStatus::Lifecycle { lifecycle }));
        Ok(by_stage.unwrap_or(tracker))
    }

    /// Keeps a blocker's facts and Status as a tool just read them on the tracker. Whether it still blocks: Piton's own stage
    /// goes before the tracker's Status, which may be about to follow it.
    fn read_blocker(&self, source: &Path, read: &ItemBlocker, at: u64) -> Result<bool> {
        self.put_tracker_item(&read.item)?;
        let key = BlockerKey::TrackerItem {
            item: read.item.id.clone(),
        };
        let closed: &[TrackerItemId] = match read.standing {
            Standing::Status { lifecycle } => {
                let status = Kept {
                    value: TrackerItemStatus::Lifecycle { lifecycle },
                    source: Source::Read,
                    at,
                };
                self.keep_tracker_item(&read.item.id, "status", status, |status| Change::Status { status })?;
                &[]
            }
            Standing::Open => {
                self.forget_status(&read.item.id)?;
                &[]
            }
            Standing::Closed => {
                self.forget_status(&read.item.id)?;
                std::slice::from_ref(&read.item.id)
            }
        };
        Ok(!self.blocker_finished(source, &key, closed)?)
    }

    fn shown_blocker(&self, blocker: &BlockerKey) -> Result<ShownBlocker> {
        Ok(match blocker {
            BlockerKey::TrackerItem { item } => ShownBlocker::TrackerItem {
                item: self.tracker_item_view(&item.to_string())?.item,
            },
            BlockerKey::Task { entity } => {
                let row = self.workflow_entity_by_id(*entity)?;
                ShownBlocker::Task {
                    directory: PathBuf::from(row.directory.unwrap_or_default()),
                    title: row.title.unwrap_or_default(),
                }
            }
        })
    }

    fn blocker_views(&self, entity: i64) -> Result<Vec<BlockerView>> {
        self.blockers(entity)?
            .iter()
            .map(|(blocker, hold)| {
                Ok(BlockerView {
                    blocker: self.shown_blocker(blocker)?,
                    hold: *hold,
                })
            })
            .collect()
    }

    /// Whether the entity's work is still to be done, so what blocks it matters.
    fn undone(&self, row: &WorkflowEntityRow) -> Result<bool> {
        let Some(stage) = &row.stage else { return Ok(false) };
        Ok(match self.decode::<Stage>("entity stage", stage)? {
            Stage::Planning | Stage::Implementing => true,
            Stage::Ready { .. } | Stage::Shipped | Stage::Canceled => false,
        })
    }

    /// What the entity waits for, for its Work widget.
    pub(super) fn blocked_by(&self, source: &Path, row: &WorkflowEntityRow) -> Result<Vec<LinkedRecord>> {
        if !self.undone(row)? {
            return Ok(Vec::new());
        }
        let mut waited = Vec::new();
        for (blocker, hold) in self.blockers(row.id)? {
            match (hold, blocker) {
                (Hold::Waits, BlockerKey::TrackerItem { item }) => {
                    let entity = self.workflow_entity_by_tracker_item(source, &item)?;
                    waited.push(self.linked_item(entity.as_ref(), &self.tracker_item_view(&item.to_string())?)?);
                }
                (Hold::Waits, BlockerKey::Task { entity }) => {
                    waited.push(self.linked_local(&self.workflow_entity_by_id(entity)?)?);
                }
                (Hold::Waived, BlockerKey::TrackerItem { .. } | BlockerKey::Task { .. }) => {}
            }
        }
        Ok(waited)
    }

    /// The entity as one nothing blocks any more; none when its work is done anyway.
    fn unblocked(&self, entity: i64, why: UnblockedBy) -> Result<Option<Unblocked>> {
        let row = self.workflow_entity_by_id(entity)?;
        if !self.undone(&row)? {
            return Ok(None);
        }
        let name = match (&row.tracker_item, row.title) {
            (Some(item), _) => item_name(&self.tracker_item_view(item)?.item),
            (None, title) => title.unwrap_or_default(),
        };
        let mut statement = self
            .tx
            .prepare("SELECT session FROM session_workflow_entities WHERE workflow_entity = ?1 ORDER BY session DESC")
            .map_err(|e| self.sql(e))?;
        let sessions = statement
            .query_map(params![entity], |r| r.get::<_, i64>(0))
            .and_then(Iterator::collect::<rusqlite::Result<Vec<i64>>>)
            .map_err(|e| self.sql(e))?;
        Ok(Some(Unblocked {
            name,
            sessions: sessions.into_iter().map(|key| key as SessionKey).collect(),
            why,
        }))
    }

    /// The entities in `source` with an open blocker.
    fn blocked_entities(&self, source: &Path) -> Result<Vec<WorkflowEntityRow>> {
        let ids: Vec<i64> = {
            let mut statement = self
                .tx
                .prepare(
                    "SELECT id FROM workflow_entities WHERE source = ?1 \
                     AND id IN (SELECT workflow_entity FROM workflow_entity_blockers) ORDER BY id",
                )
                .map_err(|e| self.sql(e))?;
            statement
                .query_map(params![source.to_string_lossy()], |r| r.get(0))
                .and_then(Iterator::collect)
                .map_err(|e| self.sql(e))?
        };
        ids.into_iter().map(|id| self.workflow_entity_by_id(id)).collect()
    }

    /// Applies one change to the blockers of `row`'s entity.
    fn apply_blockers(&self, source: &Path, row: &WorkflowEntityRow, change: &BlockerChange, at: u64) -> Result<()> {
        let own = self.blocker_key(row)?;
        let not_itself = |blocker: &BlockerKey| match *blocker == own {
            true => Err(RelationRefusal::BlocksItself),
            false => Ok(()),
        };
        match change {
            BlockerChange::Read { blockers } => {
                let mut open = Vec::new();
                for read in blockers {
                    let key = BlockerKey::TrackerItem {
                        item: read.item.id.clone(),
                    };
                    not_itself(&key)?;
                    if self.read_blocker(source, read, at)? {
                        open.push(key);
                    }
                }
                for (kept, _) in self.blockers(row.id)? {
                    match &kept {
                        BlockerKey::TrackerItem { .. } if !open.contains(&kept) => self.drop_blocker(row.id, &kept)?,
                        BlockerKey::TrackerItem { .. } | BlockerKey::Task { .. } => {}
                    }
                }
                for key in &open {
                    self.put_blocker(row.id, key)?;
                }
            }
            BlockerChange::Add { blocker } => {
                let (key, open) = match blocker {
                    NewBlocker::TrackerItem(read) => {
                        let key = BlockerKey::TrackerItem {
                            item: read.item.id.clone(),
                        };
                        (key, self.read_blocker(source, read, at)?)
                    }
                    NewBlocker::Directory(directory) => {
                        let blocker = self
                            .workflow_entity_by_directory(source, directory)?
                            .ok_or(RelationRefusal::UnknownWorkflowEntity)?;
                        let key = self.blocker_key(&blocker)?;
                        let open = !self.blocker_finished(source, &key, &[])?;
                        (key, open)
                    }
                };
                not_itself(&key)?;
                if open {
                    self.put_blocker(row.id, &key)?;
                }
            }
            BlockerChange::Remove { blocker } => {
                let key = match blocker {
                    WorkflowEntityRef::TrackerItem { item } => BlockerKey::TrackerItem { item: item.clone() },
                    WorkflowEntityRef::Directory { .. } => self.blocker_key(&self.workflow_entity(source, blocker)?)?,
                };
                self.drop_blocker(row.id, &key)?;
            }
            BlockerChange::Waive => {
                self.tx
                    .execute(
                        "UPDATE workflow_entity_blockers SET hold = ?2 WHERE workflow_entity = ?1",
                        params![row.id, self.json(&Hold::Waived)?],
                    )
                    .map_err(|e| self.sql(e))?;
            }
        }
        Ok(())
    }
}

impl State {
    /// Changes what blocks the entity `of` names in `source`, at `at`, or only reads it. An entity that hasn't started there
    /// keeps none: what blocks it is read when it starts.
    pub fn change_blockers(
        &self,
        source: &Path,
        of: &WorkflowEntityRef,
        change: Option<&BlockerChange>,
        at: u64,
    ) -> Result<ChangedBlockers> {
        let tx = self.transaction()?;
        let row = match of {
            WorkflowEntityRef::Directory { directory } => tx.workflow_entity_by_directory(source, directory)?,
            WorkflowEntityRef::TrackerItem { item } => tx.workflow_entity_by_tracker_item(source, item)?,
        };
        let Some(row) = row.filter(|row| row.stage.is_some()) else {
            return Ok(ChangedBlockers::default());
        };
        let waited = tx.waits(row.id)?;
        if let Some(change) = change {
            tx.apply_blockers(source, &row, change, at)?;
        }
        let freed = waited && !tx.waits(row.id)?;
        let unblocked = match change {
            Some(BlockerChange::Read { .. } | BlockerChange::Add { .. } | BlockerChange::Remove { .. }) if freed => {
                tx.unblocked(row.id, UnblockedBy::Removed)?
            }
            // Waived: the user said so themselves.
            Some(
                BlockerChange::Read { .. }
                | BlockerChange::Add { .. }
                | BlockerChange::Remove { .. }
                | BlockerChange::Waive,
            )
            | None => None,
        };
        let blockers = tx.blocker_views(row.id)?;
        tx.commit()?;
        Ok(ChangedBlockers { blockers, unblocked })
    }

    /// Drops the blockers in `source` that finished, and answers the entities nothing blocks any more, each once. `closed` are
    /// the items the tracker itself has closed, for the ones no Status says it of.
    pub fn take_unblocked(&self, source: &Path, closed: &[TrackerItemId]) -> Result<Vec<Unblocked>> {
        let tx = self.transaction()?;
        let mut unblocked = Vec::new();
        for row in tx.blocked_entities(source)? {
            let mut names = Vec::new();
            for (blocker, hold) in tx.blockers(row.id)? {
                if !tx.blocker_finished(source, &blocker, closed)? {
                    continue;
                }
                tx.drop_blocker(row.id, &blocker)?;
                match hold {
                    Hold::Waits => names.push(tx.shown_blocker(&blocker)?.name()),
                    Hold::Waived => {}
                }
            }
            if !names.is_empty() && !tx.waits(row.id)? {
                unblocked.extend(tx.unblocked(row.id, UnblockedBy::Finished(names))?);
            }
        }
        tx.commit()?;
        Ok(unblocked)
    }

    /// The blockers undone work waits for, by project.
    pub fn waited_for(&self) -> Result<Vec<WaitedFor>> {
        let sources = self.workflow_entity_sources()?;
        let tx = self.transaction()?;
        let mut waited = Vec::new();
        for source in sources {
            let mut keys = BTreeSet::new();
            for row in tx.blocked_entities(&source)? {
                if !tx.undone(&row)? {
                    continue;
                }
                for (blocker, hold) in tx.blockers(row.id)? {
                    match hold {
                        Hold::Waits => {
                            keys.insert(blocker);
                        }
                        Hold::Waived => {}
                    }
                }
            }
            if keys.is_empty() {
                continue;
            }
            let (mut items, mut pull_requests) = (Vec::new(), Vec::new());
            for key in keys {
                let entity = match &key {
                    BlockerKey::TrackerItem { item } => {
                        items.push(tx.tracker_item_view(&item.to_string())?.item);
                        tx.workflow_entity_by_tracker_item(&source, item)?.map(|row| row.id)
                    }
                    BlockerKey::Task { entity } => Some(*entity),
                };
                let Some(entity) = entity else { continue };
                for pull in tx.pull_request_views(entity)? {
                    match pull.state.map(|kept| kept.value) {
                        Some(PullState::Open | PullState::Draft) | None => {
                            pull_requests.push((pull.repository, pull.number))
                        }
                        Some(PullState::Merged | PullState::Closed) => {}
                    }
                }
            }
            waited.push(WaitedFor {
                source,
                items,
                pull_requests,
            });
        }
        Ok(waited)
    }

    /// What waits for the work session `session` is on in `source` (its entity's, else `item`'s): the undone work started there,
    /// then the items of `read`, the open ones the tracker says it blocks, that haven't started. One that started goes by its
    /// own record: it may have been told to go on. None once the work is finished: nothing waits for it any more.
    pub fn blocks(
        &self,
        source: &Path,
        session: SessionKey,
        item: Option<&TrackerItemId>,
        read: &[TrackerItem],
    ) -> Result<Vec<LinkedRecord>> {
        let tx = self.transaction()?;
        let key = match (item, tx.session_entity(session)?) {
            (Some(item), _) => BlockerKey::TrackerItem { item: item.clone() },
            (None, Some(row)) => tx.blocker_key(&row)?,
            (None, None) => return Ok(Vec::new()),
        };
        if tx.blocker_finished(source, &key, &[])? {
            return Ok(Vec::new());
        }
        let mut waiting = Vec::new();
        for row in tx.blocked_entities(source)? {
            if !tx.undone(&row)? || !tx.blockers(row.id)?.contains(&(key.clone(), Hold::Waits)) {
                continue;
            }
            waiting.push(match &row.tracker_item {
                Some(item) => tx.linked_item(Some(&row), &tx.tracker_item_view(item)?)?,
                None => tx.linked_local(&row)?,
            });
        }
        for item in read {
            let entity = tx.workflow_entity_by_tracker_item(source, &item.id)?;
            if entity.as_ref().is_some_and(|row| row.stage.is_some()) {
                continue;
            }
            let view = TrackerItemView {
                item: item.clone(),
                status: None,
            };
            waiting.push(tx.linked_item(entity.as_ref(), &view)?);
        }
        Ok(waiting)
    }

    /// The sessions whose entity waits for a blocker.
    pub fn blocked_sessions(&self) -> Result<BTreeSet<SessionKey>> {
        let tx = self.transaction()?;
        let waits = tx.json(&Hold::Waits)?;
        let mut statement = tx
            .tx
            .prepare(
                "SELECT session FROM session_workflow_entities WHERE workflow_entity IN \
                 (SELECT workflow_entity FROM workflow_entity_blockers WHERE hold = ?1)",
            )
            .map_err(|e| tx.sql(e))?;
        let sessions = statement
            .query_map(params![waits], |r| r.get::<_, i64>(0))
            .and_then(Iterator::collect::<rusqlite::Result<Vec<i64>>>)
            .map_err(|e| tx.sql(e))?;
        Ok(sessions.into_iter().map(|key| key as SessionKey).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        relations::{Lifecycle, ShownStage, WorkflowEntityFacts, WorkflowEntityOwner, stage::StageEvent},
        state::relations::tests::{SOURCE, id, item, open, pull, task},
    };

    fn source() -> &'static Path {
        Path::new(SOURCE)
    }

    fn of(n: u64) -> WorkflowEntityRef {
        WorkflowEntityRef::TrackerItem { item: id(n) }
    }

    fn read(blockers: &[(u64, Standing)]) -> BlockerChange {
        BlockerChange::Read {
            blockers: blockers
                .iter()
                .map(|(n, standing)| ItemBlocker {
                    item: item(*n),
                    standing: *standing,
                })
                .collect(),
        }
    }

    const TODO: Standing = Standing::Status {
        lifecycle: Lifecycle::Todo,
    };

    /// Task 1, in sessions 1 and 5.
    fn started(state: &State) {
        state.start_workflow_entity(source(), &task(1, None), 1, 1).unwrap();
        let again = WorkflowEntityFacts {
            revision: Some(1),
            ..task(1, None)
        };
        state.start_workflow_entity(source(), &again, 5, 1).unwrap();
    }

    fn local(name: &str) -> WorkflowEntityFacts {
        WorkflowEntityFacts {
            directory: format!("tasks/{name}").into(),
            owner: WorkflowEntityOwner::Local { title: name.into() },
            ..task(9, None)
        }
    }

    fn change(state: &State, of: &WorkflowEntityRef, change: &BlockerChange) -> ChangedBlockers {
        state.change_blockers(source(), of, Some(change), 10).unwrap()
    }

    fn kept(state: &State, of: &WorkflowEntityRef) -> Vec<(String, Hold)> {
        let read = state.change_blockers(source(), of, None, 10).unwrap();
        read.blockers.iter().map(|b| (b.blocker.name(), b.hold)).collect()
    }

    fn told(unblocked: &[Unblocked]) -> Vec<(&str, UnblockedBy)> {
        unblocked.iter().map(|u| (u.name.as_str(), u.why.clone())).collect()
    }

    #[test]
    fn work_waits_until_its_last_blocker_finished_and_is_told_once() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        assert_eq!(
            change(&state, &of(1), &read(&[(2, TODO)])),
            ChangedBlockers::default(),
            "not started: nothing is kept"
        );
        started(&state);
        state.start_workflow_entity(source(), &task(2, None), 2, 1).unwrap();
        let done = Standing::Status {
            lifecycle: Lifecycle::Done,
        };
        // 2 started here: its stage says it's open, whatever the tracker shows. 4 and 6 are finished.
        change(
            &state,
            &of(1),
            &read(&[(2, done), (3, TODO), (4, done), (6, Standing::Closed)]),
        );
        assert_eq!(
            kept(&state, &of(1)),
            [("#2 Item 2".into(), Hold::Waits), ("#3 Item 3".into(), Hold::Waits)]
        );
        assert_eq!(state.blocked_sessions().unwrap(), [1, 5].into());
        assert_eq!(
            state.work(source(), &id(1)).unwrap().unwrap().blocked_by.len(),
            2,
            "the widget names them"
        );

        state
            .move_stage(source(), Path::new("tasks/2-t"), StageEvent::Shipped)
            .unwrap();
        assert_eq!(state.take_unblocked(source(), &[]).unwrap(), [], "3 is left");
        let status = Some(TrackerItemStatus::Lifecycle {
            lifecycle: Lifecycle::Canceled,
        });
        state.read_tracker_item(source(), &item(3), status, 20).unwrap();
        let unblocked = state.take_unblocked(source(), &[]).unwrap();
        assert_eq!(
            told(&unblocked),
            [("#1 Item 1", UnblockedBy::Finished(vec!["#3 Item 3".into()]))]
        );
        assert_eq!(unblocked[0].sessions, [5, 1], "newest first");
        assert_eq!(state.take_unblocked(source(), &[]).unwrap(), []);
        assert!(state.blocked_sessions().unwrap().is_empty());
    }

    #[test]
    fn an_item_off_the_board_is_finished_when_the_tracker_closed_it() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        started(&state);
        // 2 was on the board, then taken off it and closed; 3 was Done there, then taken off and reopened.
        change(&state, &of(1), &read(&[(2, TODO)]));
        let done = Some(TrackerItemStatus::Lifecycle {
            lifecycle: Lifecycle::Done,
        });
        state.read_tracker_item(source(), &item(3), done, 11).unwrap();
        change(&state, &of(1), &read(&[(2, TODO), (3, Standing::Open)]));
        assert_eq!(state.take_unblocked(source(), &[]).unwrap(), []);
        assert_eq!(kept(&state, &of(1)).len(), 2);
        state.read_tracker_item(source(), &item(2), None, 12).unwrap();
        assert_eq!(state.take_unblocked(source(), &[id(2)]).unwrap(), [], "3 is left");
        assert_eq!(kept(&state, &of(1)), [("#3 Item 3".into(), Hold::Waits)]);
        assert_eq!(state.take_unblocked(source(), &[id(3)]).unwrap().len(), 1);
    }

    #[test]
    fn waived_blockers_stay_waived_and_a_new_one_blocks_again() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        started(&state);
        change(&state, &of(1), &read(&[(2, TODO)]));
        let waived = change(&state, &of(1), &BlockerChange::Waive);
        assert_eq!(waived.unblocked, None, "the user said so");
        assert!(state.blocked_sessions().unwrap().is_empty());
        assert_eq!(state.waited_for().unwrap(), []);
        change(&state, &of(1), &read(&[(2, TODO), (3, TODO)]));
        assert_eq!(
            kept(&state, &of(1)),
            [("#2 Item 2".into(), Hold::Waived), ("#3 Item 3".into(), Hold::Waits)]
        );
        let removed = change(&state, &of(1), &read(&[(2, TODO)]));
        assert_eq!(removed.unblocked.unwrap().why, UnblockedBy::Removed);
    }

    #[test]
    fn local_tasks_block_and_are_blocked_beside_the_tracker_s_relations() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        started(&state);
        state.start_workflow_entity(source(), &local("a"), 3, 1).unwrap();
        state.start_workflow_entity(source(), &local("b"), 4, 1).unwrap();
        let at = |name: &str| WorkflowEntityRef::Directory {
            directory: format!("tasks/{name}").into(),
        };
        let add = |name: &str| BlockerChange::Add {
            blocker: NewBlocker::Directory(format!("tasks/{name}").into()),
        };
        change(&state, &at("a"), &add("b"));
        change(&state, &at("a"), &add("1-t"));
        change(&state, &of(1), &add("b"));
        change(&state, &of(1), &read(&[]));
        assert_eq!(kept(&state, &of(1)), [("b".into(), Hold::Waits)], "a read leaves it");
        let itself = state.change_blockers(source(), &at("a"), Some(&add("a")), 10);
        assert!(itself.is_err());

        assert_eq!(state.waited_for().unwrap()[0].items, [item(1)]);
        state
            .move_stage(source(), Path::new("tasks/b"), StageEvent::Shipped)
            .unwrap();
        assert_eq!(
            told(&state.take_unblocked(source(), &[]).unwrap()),
            [("#1 Item 1", UnblockedBy::Finished(vec!["b".into()]))],
            "a still waits for 1"
        );
        let remove = BlockerChange::Remove { blocker: at("1-t") };
        assert_eq!(change(&state, &at("a"), &remove).unblocked.unwrap().name, "a");
    }

    /// Work a local Task or an item blocks: what started here and waits, by its own record, then what the tracker says that
    /// hasn't started. Nothing once the blocker is finished.
    #[test]
    fn blocked_work_comes_from_here_and_from_the_tracker() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        started(&state);
        state.start_workflow_entity(source(), &task(2, None), 2, 1).unwrap();
        state.start_workflow_entity(source(), &task(3, None), 3, 1).unwrap();
        state.start_workflow_entity(source(), &local("a"), 4, 1).unwrap();
        let at = |name: &str| WorkflowEntityRef::Directory {
            directory: format!("tasks/{name}").into(),
        };
        let add = |name: &str| BlockerChange::Add {
            blocker: NewBlocker::Directory(format!("tasks/{name}").into()),
        };
        // 1 blocks 2, which waits; 3, which was told to go on; and the local Task a, which blocks 1's sibling 2 too.
        change(&state, &of(2), &read(&[(1, TODO)]));
        change(&state, &of(3), &read(&[(1, TODO)]));
        change(&state, &of(3), &BlockerChange::Waive);
        change(&state, &at("a"), &add("1-t"));
        change(&state, &of(2), &add("a"));
        let blocks = |session, item: Option<u64>, read: &[u64]| -> Vec<_> {
            let read: Vec<_> = read.iter().map(|n| super::tests::item(*n)).collect();
            let item = item.map(id);
            let found = state.blocks(source(), session, item.as_ref(), &read).unwrap();
            found.into_iter().map(|l| (l.title, l.sessions, l.stage)).collect()
        };
        let waits = Some(ShownStage::Blocked);
        let here = || {
            vec![
                ("Item 2".to_string(), vec![2], waits),
                ("a".to_string(), vec![4], waits),
            ]
        };
        assert_eq!(blocks(1, Some(1), &[]), here());
        let all = [here(), vec![("Item 9".to_string(), vec![], None)]].concat();
        assert_eq!(blocks(1, Some(1), &[2, 3, 9]), all, "3 goes by its own record");
        assert_eq!(blocks(4, None, &[]), here()[..1], "a local Task's");
        assert_eq!(blocks(99, None, &[9]), []);
        state
            .move_stage(source(), Path::new("tasks/1-t"), StageEvent::Shipped)
            .unwrap();
        assert_eq!(blocks(1, Some(1), &[9]), []);
    }

    /// The check asks the forge for the open pull requests of blockers started here, and a merge it finds unblocks.
    #[test]
    fn a_merge_of_a_blocker_s_pull_request_unblocks() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        started(&state);
        state.start_workflow_entity(source(), &task(2, None), 2, 1).unwrap();
        state.start_workflow_entity(source(), &local("a"), 3, 1).unwrap();
        for (directory, number) in [("tasks/2-t", 20), ("tasks/a", 30)] {
            state
                .record_pull_request(source(), Path::new(directory), &pull(number, None), 1)
                .unwrap();
        }
        change(&state, &of(1), &read(&[(2, TODO)]));
        let add = BlockerChange::Add {
            blocker: NewBlocker::Directory("tasks/a".into()),
        };
        change(&state, &of(1), &add);
        let waited = state.waited_for().unwrap();
        let numbers: Vec<u64> = waited[0].pull_requests.iter().map(|(_, number)| *number).collect();
        assert_eq!(numbers, [20, 30]);
        let merged = numbers.iter().map(|number| (*number, PullState::Merged, None));
        state
            .read_pull_requests(&waited[0].pull_requests[0].0, merged, 20)
            .unwrap();
        assert_eq!(state.take_unblocked(source(), &[]).unwrap().len(), 1);
    }

    #[test]
    fn done_work_is_neither_told_nor_checked() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir);
        started(&state);
        change(&state, &of(1), &read(&[(2, TODO)]));
        state
            .move_stage(source(), Path::new("tasks/1-t"), StageEvent::Shipped)
            .unwrap();
        assert_eq!(state.waited_for().unwrap(), []);
        assert_eq!(state.work(source(), &id(1)).unwrap().unwrap().blocked_by, []);
        let status = Some(TrackerItemStatus::Lifecycle {
            lifecycle: Lifecycle::Done,
        });
        state.read_tracker_item(source(), &item(2), status, 20).unwrap();
        assert_eq!(state.take_unblocked(source(), &[]).unwrap(), []);
    }
}
