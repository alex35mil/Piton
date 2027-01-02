//! The attempts at the user's items (`crate::work`) in the state database: `attempts`, `deliveries`, `merges`, and
//! `pull_requests`. The only writer of them. Each operation is one transaction, as for the items (`items.rs`), and moves
//! the item with its attempts:
//!
//! - an item with a live attempt is In Progress, and a closed one has none;
//! - finishing an attempt finishes its item, and closing an item ends its attempts;
//! - an attempt that ended has no delivery under way.

use rusqlite::{OptionalExtension, params};

use super::{
    db::State,
    items::{Items, Result, mover},
};
use crate::{
    project::{identity::ProjectId, shipped::ReadyContent},
    session::context::{Checks, PullState},
    work::{
        Attempt, AttemptBranches, AttemptChange, AttemptEnd, AttemptEvent, AttemptId, AttemptStage, AttemptStageChange,
        Delivery, DeliveryEvent, DeliveryId, DeliveryState, DropDelivery, DropReason, Finish, ForgeRepository, Item,
        ItemId, ItemRefusal, ItemState, Landed, Landing, Merge, MergeWay, Mover, NewDelivery, NewPullRequest, Progress,
        PullRequest, PullRequestRead, PullRequestReading, ReadingOutcome, Reopened, Shipping, StageName, WorkedItem,
        check_done_without_attempt, shown, title,
    },
};

impl State {
    /// Starts an attempt at `item`, which is In Progress from then on.
    pub fn start_attempt(&self, item: ItemId, branches: AttemptBranches, by: Mover, at: u64) -> Result<Attempt> {
        self.change_items(|items| items.may_move_status(item, at, || items.start_attempt(item, branches, by, at)))
    }

    /// Changes one attempt. `by` is whose decision it is: the user's also when an agent passes on their word.
    pub fn change_attempt(&self, attempt: AttemptId, change: AttemptChange, by: Mover, at: u64) -> Result<Attempt> {
        self.change_items(|items| {
            let was = items.known_attempt(attempt)?;
            items.may_move_status(was.item, at, || items.change_attempt(was, change, by, at))?;
            items.known_attempt(attempt)
        })
    }

    /// Keeps what a read of the forge found. One that merged lands its delivery, moved by `by`. None when no delivery has
    /// that pull request. A read older than the last one changes nothing.
    pub fn read_pull_request(
        &self,
        repository: &ForgeRepository,
        number: u64,
        reading: PullRequestReading,
        by: Mover,
    ) -> Result<Option<Attempt>> {
        self.change_items(|items| {
            let Some((attempt, delivery)) = items.pull_requests_delivery(repository, number)? else {
                return Ok(None);
            };
            let item = items.known_attempt(attempt)?.item;
            items.may_move_status(item, reading.at, || {
                items.read_pull_request(attempt, delivery, repository, number, reading, by)
            })?;
            items.known_attempt(attempt).map(Some)
        })
    }

    pub fn attempt(&self, attempt: AttemptId) -> Result<Option<Attempt>> {
        let attempts = self.items().attempts("id = ?1", attempt.0)?;
        Ok(attempts.into_iter().next())
    }

    /// `item`'s attempts, the oldest first.
    pub fn item_attempts(&self, item: ItemId) -> Result<Vec<Attempt>> {
        self.items().attempts("item = ?1", item.0)
    }

    /// The stages `item`'s attempts had, the oldest first.
    pub fn attempt_stages(&self, item: ItemId) -> Result<Vec<AttemptStageChange>> {
        self.items().attempt_stages(item)
    }
}

/// An `attempts` row as stored.
struct AttemptRow {
    id: i64,
    item: i64,
    project: i64,
    number: i64,
    stage: String,
    branch: Option<String>,
    start: Option<String>,
    target: Option<String>,
    subtasks_into: Option<String>,
    in_parts: bool,
    ready_content: Option<String>,
    started_at: i64,
    ended_at: Option<i64>,
}

/// A `deliveries` row as stored, with its merge's.
struct DeliveryRow {
    id: i64,
    position: i64,
    title: Option<String>,
    branch: String,
    target: String,
    state: String,
    dropped_because: Option<String>,
    submitted_at: Option<i64>,
    merge: Option<(String, Option<String>, String, i64)>,
}

impl Items<'_> {
    // ───── Reading ─────

    pub(super) fn attempts(&self, filter: &str, id: u64) -> Result<Vec<Attempt>> {
        let rows = self.rows(
            &format!(
                "SELECT id, item, project, number, stage, branch, start, target, subtasks_into, in_parts, \
                 ready_content, started_at, ended_at FROM attempts WHERE {filter} ORDER BY item, number"
            ),
            params![id as i64],
            |row| {
                Ok(AttemptRow {
                    id: row.get(0)?,
                    item: row.get(1)?,
                    project: row.get(2)?,
                    number: row.get(3)?,
                    stage: row.get(4)?,
                    branch: row.get(5)?,
                    start: row.get(6)?,
                    target: row.get(7)?,
                    subtasks_into: row.get(8)?,
                    in_parts: row.get(9)?,
                    ready_content: row.get(10)?,
                    started_at: row.get(11)?,
                    ended_at: row.get(12)?,
                })
            },
        )?;
        rows.into_iter().map(|row| self.read_attempt(row)).collect()
    }

    pub(super) fn known_attempt(&self, attempt: AttemptId) -> Result<Attempt> {
        let found = self.attempts("id = ?1", attempt.0)?.into_iter().next();
        found.ok_or_else(|| ItemRefusal::UnknownAttempt.into())
    }

    fn read_attempt(&self, row: AttemptRow) -> Result<Attempt> {
        let wrong = |what: &str| self.corrupt(format!("attempt {}: {what}", row.id));
        let content = row
            .ready_content
            .map(|content| serde_json::from_str::<ReadyContent>(&content))
            .transpose()
            .map_err(|e| wrong(&format!("what was ready: {e}")))?;
        let stage = match (stage_named(&row.stage), content, row.ended_at) {
            (Some(StageName::Planning), None, None) => AttemptStage::Planning,
            (Some(StageName::Implementing), None, None) => AttemptStage::Implementing,
            (Some(StageName::Ready), Some(content), None) => AttemptStage::Ready { content },
            (Some(StageName::Kept), None, Some(at)) => AttemptStage::Kept { at: at as u64 },
            (Some(StageName::Dropped), None, Some(at)) => AttemptStage::Dropped { at: at as u64 },
            (Some(_) | None, _, _) => return Err(wrong("its stage")),
        };
        let branches = match (row.subtasks_into.as_deref(), row.branch, row.start, row.target) {
            (None, None, None, None) => AttemptBranches::Unnamed,
            (None, Some(name), Some(start), Some(target)) => AttemptBranches::Own { name, start, target },
            (Some("target"), None, None, Some(target)) => AttemptBranches::SubtasksIntoTarget { target },
            (Some("branch"), name, None, Some(target)) => AttemptBranches::SubtasksIntoUmbrella { name, target },
            _ => return Err(wrong("its branches")),
        };
        Ok(Attempt {
            id: AttemptId(row.id as u64),
            item: ItemId(row.item as u64),
            project: ProjectId(row.project as u64),
            number: u32::try_from(row.number).map_err(|_| wrong("its number"))?,
            stage,
            branches,
            shipping: match row.in_parts {
                true => Shipping::InParts,
                false => Shipping::Whole,
            },
            deliveries: self.deliveries(row.id)?,
            started_at: row.started_at as u64,
        })
    }

    fn deliveries(&self, attempt: i64) -> Result<Vec<Delivery>> {
        let rows = self.rows(
            "SELECT d.id, d.position, d.title, d.branch, d.target, d.state, d.dropped_because, m.target, m.commit_id, \
             m.how, m.at, d.submitted_at FROM deliveries d LEFT JOIN merges m ON m.id = d.merge WHERE d.attempt = ?1 ORDER BY d.position",
            params![attempt],
            |row| {
                Ok(DeliveryRow {
                    id: row.get(0)?,
                    position: row.get(1)?,
                    title: row.get(2)?,
                    branch: row.get(3)?,
                    target: row.get(4)?,
                    state: row.get(5)?,
                    dropped_because: row.get(6)?,
                    submitted_at: row.get(11)?,
                    merge: match row.get::<_, Option<String>>(7)? {
                        Some(target) => Some((target, row.get(8)?, row.get(9)?, row.get(10)?)),
                        None => None,
                    },
                })
            },
        )?;
        rows.into_iter()
            .map(|row| {
                let wrong = |what: &str| self.corrupt(format!("delivery {}: {what}", row.id));
                let why = row
                    .dropped_because
                    .as_deref()
                    .map(|why| drop_reason(why).ok_or_else(|| wrong("why it was dropped")))
                    .transpose()?;
                let merge = match row.merge {
                    Some((target, commit, how, at)) => Some(Merge {
                        target,
                        commit,
                        how: merge_way(&how).ok_or_else(|| wrong("how it landed"))?,
                        at: at as u64,
                    }),
                    None => None,
                };
                let state = match (row.state.as_str(), why, merge) {
                    ("open", None, None) => DeliveryState::Open,
                    ("submitted", None, None) => DeliveryState::Submitted,
                    ("merged", None, Some(merge)) => DeliveryState::Merged(merge),
                    ("merged", Some(DropReason::GivenUp), Some(merge)) => DeliveryState::MergedAnyway {
                        merge,
                        dropped: DropDelivery::GivenUp,
                    },
                    ("merged", Some(DropReason::Replaced), Some(merge)) => DeliveryState::MergedAnyway {
                        merge,
                        dropped: DropDelivery::Replaced,
                    },
                    ("dropped", Some(why), None) => DeliveryState::Dropped(why),
                    _ => return Err(wrong("its state")),
                };
                Ok(Delivery {
                    id: DeliveryId(row.id as u64),
                    position: u32::try_from(row.position).map_err(|_| wrong("its position"))?,
                    title: row.title,
                    branch: row.branch,
                    target: row.target,
                    state,
                    submitted_at: row.submitted_at.map(|at| at as u64),
                    pull_requests: self.pull_requests(row.id)?,
                })
            })
            .collect()
    }

    fn pull_requests(&self, delivery: i64) -> Result<Vec<PullRequest>> {
        self.rows(
            "SELECT repository, number, url, title, state, checks, read_at FROM pull_requests WHERE delivery = ?1 \
             ORDER BY id",
            params![delivery],
            |row| {
                Ok((
                    (row.get::<_, String>(0)?, row.get::<_, i64>(1)?),
                    (row.get::<_, String>(2)?, row.get::<_, String>(3)?),
                    (
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, Option<i64>>(6)?,
                    ),
                ))
            },
        )?
        .into_iter()
        .map(|((repository, number), (url, title), (state, checks, read_at))| {
            let wrong = |what: &str| self.corrupt(format!("pull request {repository}#{number}: {what}"));
            let read = match (state, read_at) {
                (None, None) => None,
                (Some(state), Some(at)) => Some(PullRequestRead {
                    state: pull_state(&state).ok_or_else(|| wrong("its state"))?,
                    checks: checks
                        .map(|name| checks_named(&name).ok_or_else(|| wrong("its checks")))
                        .transpose()?,
                    at: at as u64,
                }),
                (Some(_), None) | (None, Some(_)) => return Err(wrong("when it was read")),
            };
            Ok(PullRequest {
                repository: ForgeRepository::parse(&repository).ok_or_else(|| wrong("its repository"))?,
                number: number as u64,
                url,
                title,
                read,
            })
        })
        .collect()
    }

    fn pull_requests_delivery(
        &self,
        repository: &ForgeRepository,
        number: u64,
    ) -> Result<Option<(AttemptId, DeliveryId)>> {
        let found = self.conn.query_row(
            "SELECT d.attempt, d.id FROM pull_requests p JOIN deliveries d ON d.id = p.delivery \
             WHERE p.repository = ?1 AND p.number = ?2",
            params![repository.as_str(), number as i64],
            |row| {
                Ok((
                    AttemptId(row.get::<_, i64>(0)? as u64),
                    DeliveryId(row.get::<_, i64>(1)? as u64),
                ))
            },
        );
        self.sql(found.optional())
    }

    fn attempt_stages(&self, item: ItemId) -> Result<Vec<AttemptStageChange>> {
        self.rows(
            "SELECT attempt, was, became, by, at FROM stage_changes WHERE item = ?1 AND attempt IS NOT NULL ORDER BY id",
            params![item.0 as i64],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )?
        .into_iter()
        .map(|(attempt, was, became, by, at)| {
            let stage = |name: &str| {
                stage_named(name).ok_or_else(|| self.corrupt(format!("attempt {attempt}: a stage it had: {name:?}")))
            };
            Ok(AttemptStageChange {
                attempt: AttemptId(attempt as u64),
                was: was.as_deref().map(stage).transpose()?,
                became: stage(&became)?,
                by: mover(&by).ok_or_else(|| self.corrupt(format!("attempt {attempt}: who moved it: {by:?}")))?,
                at: at as u64,
            })
        })
        .collect()
    }

    // ───── The item and its attempts ─────

    /// `item` is about to be moved to `to`: its live attempts end with it, or the move is refused.
    pub(super) fn end_attempts_for(&self, item: &Item, to: ItemState, by: Mover, at: u64) -> Result<()> {
        let attempts = self.attempts("item = ?1", item.id.0)?;
        let Some(shown) = shown(&attempts) else {
            match to {
                ItemState::Done => check_done_without_attempt(self.worked(item)?, !attempts.is_empty(), by)?,
                ItemState::Backlog | ItemState::Todo | ItemState::InProgress | ItemState::Canceled => {}
            }
            return Ok(());
        };
        match to {
            ItemState::Backlog | ItemState::Todo => Err(ItemRefusal::WorkedOn.into()),
            ItemState::InProgress => Ok(()),
            ItemState::Done => {
                let finish = Finish::of_item_moved(by);
                shown.check_finish(self.worked(item)?, finish, by)?;
                self.keep_attempt(shown, by, at)
            }
            ItemState::Canceled => {
                for attempt in attempts.iter().filter(|attempt| attempt.live()) {
                    self.drop_attempt(attempt, by, at)?;
                }
                Ok(())
            }
        }
    }

    /// Whether `item` can have subtasks, as far as its attempts go: they never belong to only one of several, and only a
    /// Task without any ships in parts. A kept attempt counts for that too: the item goes on in it once it's reopened.
    pub(super) fn takes_subtasks(&self, item: &Item) -> Result<()> {
        let attempts = self.attempts("item = ?1", item.id.0)?;
        let in_parts = |attempt: &Attempt| match (attempt.shipping, attempt.stage.name()) {
            (Shipping::Whole, _) | (Shipping::InParts, StageName::Dropped) => false,
            (Shipping::InParts, StageName::Planning | StageName::Implementing | StageName::Ready | StageName::Kept) => {
                true
            }
        };
        if attempts.iter().any(in_parts) {
            return Err(ItemRefusal::PartsAndSubtasks.into());
        }
        match attempts.iter().filter(|attempt| attempt.live()).count() > 1 {
            true => Err(ItemRefusal::SeveralAttempts.into()),
            false => Ok(()),
        }
    }

    fn worked(&self, item: &Item) -> Result<WorkedItem> {
        Ok(WorkedItem::of(item.kind, self.has_children(item.id)?))
    }

    /// Whether `item` can have another live attempt beside `live`, how many it has.
    fn check_another(&self, item: &Item, live: usize) -> Result<()> {
        match live > 0 && self.has_children(item.id)? {
            true => Err(ItemRefusal::OneAttemptWithSubtasks.into()),
            false => Ok(()),
        }
    }

    // ───── Attempts ─────

    fn start_attempt(&self, item: ItemId, branches: AttemptBranches, by: Mover, at: u64) -> Result<Attempt> {
        let item = self.known(item)?;
        match item.state.state() {
            ItemState::Done | ItemState::Canceled => return Err(ItemRefusal::ItemClosed.into()),
            ItemState::Backlog | ItemState::Todo | ItemState::InProgress => {}
        }
        let others = self.attempts("item = ?1", item.id.0)?;
        if others.iter().any(|other| other.stage.name() == StageName::Kept) {
            return Err(ItemRefusal::HasKept.into());
        }
        self.check_another(&item, others.iter().filter(|other| other.live()).count())?;
        let branches = branches.checked()?;
        self.check_branch(item.project, None, &branches)?;
        let number = others.last().map_or(1, |last| last.number + 1);
        let columns = BranchColumns::of(&branches);
        self.write(
            "INSERT INTO attempts (item, project, number, stage, branch, start, target, subtasks_into, started_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                item.id.0 as i64,
                item.project.0 as i64,
                number,
                stage_name(StageName::Planning),
                columns.branch,
                columns.start,
                columns.target,
                columns.subtasks_into,
                at as i64
            ],
        )?;
        let attempt = AttemptId(self.conn.last_insert_rowid() as u64);
        self.put_state(&item, ItemState::InProgress, by, at)?;
        self.record(item.id, Some(attempt), None, stage_name(StageName::Planning), by, at)?;
        self.known_attempt(attempt)
    }

    fn change_attempt(&self, was: Attempt, change: AttemptChange, by: Mover, at: u64) -> Result<()> {
        let row = was.id.0 as i64;
        match change {
            AttemptChange::Plan => self.move_stage(&was, AttemptEvent::Plan, by, at),
            AttemptChange::Implement => self.move_stage(&was, AttemptEvent::Implement, by, at),
            AttemptChange::Report(content) => self.move_stage(&was, AttemptEvent::Report(content), by, at),
            AttemptChange::Compared { when, shipped } => {
                self.move_stage(&was, AttemptEvent::Compared { when, shipped }, by, at)
            }
            AttemptChange::Branches(branches) => {
                was.check_live()?;
                let branches = branches.checked()?;
                if branches == was.branches {
                    return Ok(());
                }
                if !was.deliveries.is_empty() {
                    return Err(ItemRefusal::BranchesFixed.into());
                }
                self.check_branch(was.project, Some(was.id), &branches)?;
                let columns = BranchColumns::of(&branches);
                self.write(
                    "UPDATE attempts SET branch = ?2, start = ?3, target = ?4, subtasks_into = ?5 WHERE id = ?1",
                    params![
                        row,
                        columns.branch,
                        columns.start,
                        columns.target,
                        columns.subtasks_into
                    ],
                )
                .map(drop)
            }
            AttemptChange::InParts => {
                let item = self.known(was.item)?;
                was.check_in_parts(self.worked(&item)?)?;
                self.put_in_parts(&was, &item)
            }
            AttemptChange::Finish => self.finish(&was, Finish::Complete, by, at),
            AttemptChange::FinishUnseen => self.finish(&was, Finish::Unseen, by, at),
            AttemptChange::Drop => self.drop_attempt(&was, by, at),
            AttemptChange::Reopen(to) => self.reopen(&was, to, by, at),
            AttemptChange::Deliver(new) => self.deliver(&was, new),
            AttemptChange::Submit(delivery) => {
                self.move_delivery(&was, was.delivery(delivery)?, DeliveryEvent::Submit, at)
            }
            AttemptChange::DropDelivery { delivery, why } => {
                self.move_delivery(&was, was.delivery(delivery)?, DeliveryEvent::Drop(why), at)
            }
            AttemptChange::Land { delivery, landed } => self.land(&was, delivery, landed, by, at),
            AttemptChange::PullRequest { delivery, pull } => self.add_pull_request(&was, delivery, pull, at),
        }
    }

    /// Moves `was` by `event`. A stage that's another one is recorded; ready work read again isn't.
    fn move_stage(&self, was: &Attempt, event: AttemptEvent, by: Mover, at: u64) -> Result<()> {
        let stage = was.stage.clone().next(event)?;
        if stage == was.stage {
            return Ok(());
        }
        let content = match &stage {
            AttemptStage::Ready { content } => {
                Some(serde_json::to_string(content).map_err(|e| self.corrupt(e.to_string()))?)
            }
            AttemptStage::Planning
            | AttemptStage::Implementing
            | AttemptStage::Kept { .. }
            | AttemptStage::Dropped { .. } => None,
        };
        let (from, to) = (was.stage.name(), stage.name());
        self.wait_matters(was.id, to)?;
        self.write(
            "UPDATE attempts SET stage = ?2, ready_content = ?3, ended_at = ?4 WHERE id = ?1",
            params![
                was.id.0 as i64,
                stage_name(to),
                content,
                stage.ended_at().map(|at| at as i64)
            ],
        )?;
        match from == to {
            true => Ok(()),
            false => self.record(was.item, Some(was.id), Some(stage_name(from)), stage_name(to), by, at),
        }
    }

    fn finish(&self, was: &Attempt, finish: Finish, by: Mover, at: u64) -> Result<()> {
        let item = self.known(was.item)?;
        was.check_finish(self.worked(&item)?, finish, by)?;
        self.keep_attempt(was, by, at)?;
        self.put_state(&item, ItemState::Done, by, at)
    }

    /// Makes a live attempt its item's result: a delivery still under way landed unseen, and the item's other live attempts
    /// are dropped. The item's own state is the caller's.
    fn keep_attempt(&self, was: &Attempt, by: Mover, at: u64) -> Result<()> {
        self.move_deliveries(was, DeliveryEvent::AttemptEnded(AttemptEnd::Unseen), at)?;
        self.move_stage(was, AttemptEvent::Keep { at }, by, at)?;
        for other in self.attempts("item = ?1", was.item.0)? {
            if other.live() {
                self.drop_attempt(&other, by, at)?;
            }
        }
        Ok(())
    }

    /// Ends a live attempt without a result: what of it hasn't merged doesn't ship. Its item stays as it is.
    fn drop_attempt(&self, was: &Attempt, by: Mover, at: u64) -> Result<()> {
        was.check_live()?;
        self.move_deliveries(was, DeliveryEvent::AttemptEnded(AttemptEnd::Dropped), at)?;
        self.move_stage(was, AttemptEvent::Drop { at }, by, at)
    }

    /// Goes on with an ended attempt: the kept one, or without one the item's last. What ending it dropped is back.
    fn reopen(&self, was: &Attempt, to: Reopened, by: Mover, at: u64) -> Result<()> {
        if was.live() {
            return Err(ItemRefusal::AttemptLive.into());
        }
        let item = self.known(was.item)?;
        let attempts = self.attempts("item = ?1", was.item.0)?;
        match attempts.iter().find(|other| other.stage.name() == StageName::Kept) {
            Some(kept) if kept.id != was.id => return Err(ItemRefusal::HasKept.into()),
            Some(_) => {}
            None if attempts.last().is_some_and(|last| last.id != was.id) => {
                return Err(ItemRefusal::NotLastAttempt.into());
            }
            None => {}
        }
        self.check_another(&item, attempts.iter().filter(|other| other.live()).count())?;
        self.check_branch(was.project, Some(was.id), &was.branches)?;
        let shipping = was.reopened_shipping(self.worked(&item)?)?;
        self.move_stage(was, AttemptEvent::Reopen(to), by, at)?;
        for delivery in &was.deliveries {
            let has_pull_request = !delivery.pull_requests.is_empty();
            self.move_delivery(was, delivery, DeliveryEvent::AttemptReopened { has_pull_request }, at)?;
        }
        match shipping {
            Shipping::InParts => self.put_in_parts(was, &item)?,
            Shipping::Whole => {}
        }
        self.put_state(&item, ItemState::InProgress, by, at)
    }

    /// Ships in parts from now on. What it has under way or merged is a part too, and called by its pull request (the one
    /// that merged, else the newest), else by its item. What was dropped before isn't, also when it merged anyway.
    fn put_in_parts(&self, attempt: &Attempt, item: &Item) -> Result<()> {
        self.write(
            "UPDATE deliveries SET title = coalesce((SELECT title FROM pull_requests WHERE delivery = deliveries.id \
             ORDER BY coalesce(state = 'merged', 0) DESC, id DESC LIMIT 1), ?2) WHERE attempt = ?1 AND title IS NULL AND dropped_because IS NULL",
            params![attempt.id.0 as i64, item.title],
        )?;
        self.write(
            "UPDATE attempts SET in_parts = 1 WHERE id = ?1",
            params![attempt.id.0 as i64],
        )?;
        self.first_part_takes_reviews(attempt)
    }

    /// Refuses a branch another live attempt of `project` works on.
    fn check_branch(&self, project: ProjectId, own: Option<AttemptId>, branches: &AttemptBranches) -> Result<()> {
        let Some(branch) = branches.name() else {
            return Ok(());
        };
        let taken = self.sql(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM attempts WHERE project = ?1 AND branch = ?2 AND ended_at IS NULL AND id <> ?3)",
            params![project.0 as i64, branch, own.map_or(0, |own| own.0 as i64)],
            |row| row.get::<_, bool>(0),
        ))?;
        match taken {
            true => Err(ItemRefusal::BranchTaken { branch: branch.into() }.into()),
            false => Ok(()),
        }
    }

    // ───── Deliveries ─────

    fn deliver(&self, attempt: &Attempt, new: NewDelivery) -> Result<()> {
        attempt.check_live()?;
        match attempt.progress() {
            Progress::UnderWay => return Err(ItemRefusal::DeliveryUnderWay.into()),
            Progress::Shipped | Progress::NothingShipped => {}
        }
        let title = match (attempt.shipping, new.title) {
            (Shipping::InParts, Some(part)) => Some(title(&part)?),
            (Shipping::Whole, None) => None,
            (Shipping::InParts, None) => return Err(ItemRefusal::PartWithoutTitle.into()),
            (Shipping::Whole, Some(_)) => return Err(ItemRefusal::WholeWithTitle.into()),
        };
        if new.branch.trim().is_empty() || new.target.trim().is_empty() {
            return Err(ItemRefusal::EmptyBranch.into());
        }
        let position = attempt.deliveries.last().map_or(1, |last| last.position + 1);
        self.write(
            "INSERT INTO deliveries (attempt, project, position, title, branch, target, state) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'open')",
            params![
                attempt.id.0 as i64,
                attempt.project.0 as i64,
                position,
                title,
                new.branch,
                new.target
            ],
        )?;
        self.first_part_takes_reviews(attempt)
    }

    /// Moves every delivery of `attempt` by `event`.
    fn move_deliveries(&self, attempt: &Attempt, event: DeliveryEvent, at: u64) -> Result<()> {
        for delivery in &attempt.deliveries {
            self.move_delivery(attempt, delivery, event.clone(), at)?;
        }
        Ok(())
    }

    /// Moves a delivery of `attempt` by `event`, and records the merge when it landed.
    fn move_delivery(&self, attempt: &Attempt, delivery: &Delivery, event: DeliveryEvent, at: u64) -> Result<()> {
        let state = delivery.state.clone().next(event)?;
        if state == delivery.state {
            return Ok(());
        }
        let (name, merge, why, submitted) = match &state {
            DeliveryState::Open => ("open", None, None, None),
            DeliveryState::Submitted => ("submitted", None, None, Some(at as i64)),
            DeliveryState::Merged(merge) => ("merged", Some(self.add_merge(attempt.project, merge)?), None, None),
            DeliveryState::Dropped(why) => ("dropped", None, Some(reason_name(*why)), None),
            DeliveryState::MergedAnyway { merge, dropped } => {
                let why = match dropped {
                    DropDelivery::GivenUp => DropReason::GivenUp,
                    DropDelivery::Replaced => DropReason::Replaced,
                };
                let merge = self.add_merge(attempt.project, merge)?;
                ("merged", Some(merge), Some(reason_name(why)), None)
            }
        };
        self.write(
            "UPDATE deliveries SET state = ?2, merge = ?3, dropped_because = ?4, \
             submitted_at = coalesce(submitted_at, ?5) WHERE id = ?1",
            params![delivery.id.0 as i64, name, merge, why, submitted],
        )
        .map(drop)
    }

    fn add_merge(&self, project: ProjectId, merge: &Merge) -> Result<i64> {
        self.write(
            "INSERT INTO merges (project, target, commit_id, how, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                project.0 as i64,
                merge.target,
                merge.commit,
                way_name(merge.how),
                merge.at as i64
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Records that a delivery landed. A whole attempt under way is finished by it, a part changes no stage, and one that
    /// was dropped is only recorded: work that was given up doesn't become done.
    fn land(&self, attempt: &Attempt, delivery: DeliveryId, landed: Landed, by: Mover, at: u64) -> Result<()> {
        let delivery = attempt.delivery(delivery)?;
        self.move_delivery(attempt, delivery, DeliveryEvent::Land(landed.into()), at)?;
        match attempt.landing(delivery) {
            Landing::Finishes => {
                self.keep_attempt(&self.known_attempt(attempt.id)?, by, at)?;
                self.put_state(&self.known(attempt.item)?, ItemState::Done, by, at)
            }
            Landing::Recorded => Ok(()),
        }
    }

    fn add_pull_request(&self, attempt: &Attempt, delivery: DeliveryId, pull: NewPullRequest, at: u64) -> Result<()> {
        let delivery = attempt.delivery(delivery)?;
        match self.pull_requests_delivery(&pull.repository, pull.number)? {
            Some((_, owner)) if owner == delivery.id => return Ok(()),
            Some(_) => {
                return Err(ItemRefusal::PullRequestTaken {
                    repository: pull.repository.as_str().into(),
                    number: pull.number,
                }
                .into());
            }
            None => {}
        }
        self.move_delivery(attempt, delivery, DeliveryEvent::Submit, at)?;
        self.write(
            "INSERT INTO pull_requests (project, repository, number, url, title, delivery) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                attempt.project.0 as i64,
                pull.repository.as_str(),
                pull.number as i64,
                pull.url,
                pull.title,
                delivery.id.0 as i64
            ],
        )
        .map(drop)
    }

    fn read_pull_request(
        &self,
        attempt: AttemptId,
        delivery: DeliveryId,
        repository: &ForgeRepository,
        number: u64,
        reading: PullRequestReading,
        by: Mover,
    ) -> Result<()> {
        let attempt = self.known_attempt(attempt)?;
        let known = attempt
            .delivery(delivery)?
            .pull_requests
            .iter()
            .find(|pull| pull.number == number && pull.repository == *repository)
            .and_then(|pull| pull.read);
        let (read, landed) = match reading.outcome(known, &attempt.delivery(delivery)?.state) {
            ReadingOutcome::Outdated => return Ok(()),
            ReadingOutcome::Kept(read) => (read, None),
            ReadingOutcome::Lands { read, landed } => (read, Some(landed)),
        };
        self.write(
            "UPDATE pull_requests SET state = ?3, checks = ?4, read_at = ?5 WHERE repository = ?1 AND number = ?2",
            params![
                repository.as_str(),
                number as i64,
                pull_state_name(read.state),
                read.checks.map(checks_name),
                read.at as i64
            ],
        )?;
        match landed {
            Some(landed) => self.land(&attempt, delivery, landed, by, read.at),
            None => Ok(()),
        }
    }
}

/// An attempt's branch columns.
struct BranchColumns<'a> {
    branch: Option<&'a str>,
    start: Option<&'a str>,
    target: Option<&'a str>,
    subtasks_into: Option<&'static str>,
}

impl<'a> BranchColumns<'a> {
    fn of(branches: &'a AttemptBranches) -> Self {
        let (start, target, subtasks_into) = match branches {
            AttemptBranches::Unnamed => (None, None, None),
            AttemptBranches::Own { start, target, .. } => (Some(start), Some(target), None),
            AttemptBranches::SubtasksIntoTarget { target } => (None, Some(target), Some("target")),
            AttemptBranches::SubtasksIntoUmbrella { target, .. } => (None, Some(target), Some("branch")),
        };
        BranchColumns {
            branch: branches.name(),
            start: start.map(String::as_str),
            target: target.map(String::as_str),
            subtasks_into,
        }
    }
}

// ───── Names in the rows ─────

fn stage_name(stage: StageName) -> &'static str {
    match stage {
        StageName::Planning => "planning",
        StageName::Implementing => "implementing",
        StageName::Ready => "ready",
        StageName::Kept => "kept",
        StageName::Dropped => "dropped",
    }
}

pub(super) fn stage_named(name: &str) -> Option<StageName> {
    use StageName::*;
    [Planning, Implementing, Ready, Kept, Dropped]
        .into_iter()
        .find(|stage| stage_name(*stage) == name)
}

fn reason_name(reason: DropReason) -> &'static str {
    match reason {
        DropReason::GivenUp => "given_up",
        DropReason::Replaced => "replaced",
        DropReason::AttemptDropped => "attempt_dropped",
        DropReason::LandedUnseen => "landed_unseen",
    }
}

fn drop_reason(name: &str) -> Option<DropReason> {
    use DropReason::*;
    [GivenUp, Replaced, AttemptDropped, LandedUnseen]
        .into_iter()
        .find(|reason| reason_name(*reason) == name)
}

fn way_name(way: MergeWay) -> &'static str {
    match way {
        MergeWay::PullRequest => "pull_request",
        MergeWay::Local => "local",
        MergeWay::Direct => "direct",
        MergeWay::Outside => "outside",
    }
}

fn merge_way(name: &str) -> Option<MergeWay> {
    use MergeWay::*;
    [PullRequest, Local, Direct, Outside]
        .into_iter()
        .find(|way| way_name(*way) == name)
}

fn pull_state_name(state: PullState) -> &'static str {
    match state {
        PullState::Draft => "draft",
        PullState::Open => "open",
        PullState::Merged => "merged",
        PullState::Closed => "closed",
    }
}

fn pull_state(name: &str) -> Option<PullState> {
    use PullState::*;
    [Draft, Open, Merged, Closed]
        .into_iter()
        .find(|state| pull_state_name(*state) == name)
}

fn checks_name(checks: Checks) -> &'static str {
    match checks {
        Checks::Passing => "passing",
        Checks::Failing => "failing",
        Checks::Pending => "pending",
    }
}

fn checks_named(name: &str) -> Option<Checks> {
    use Checks::*;
    [Passing, Failing, Pending]
        .into_iter()
        .find(|checks| checks_name(*checks) == name)
}

#[cfg(test)]
mod tests;
