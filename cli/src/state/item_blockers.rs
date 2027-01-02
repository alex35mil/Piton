//! What blocks the user's items (`crate::work::BlockedBy`) in the state database: `blockers` and
//! `attempts.wait_over`. The only writer of them, but for an issue that becomes an item's copy (`trackers.rs`, which also
//! has the issues themselves). Each operation is one transaction, as for the items (`items.rs`), which
//! say here when one was closed or reopened ([`Items::blocker_moved`]).
//!
//! What ended a wait is kept with the change that ended it, for each attempt whose agent waited, until that agent was told
//! or it's old news: the item waits again, or the attempt is Ready or over.
//!
//! What blocks started workflow entities is `blockers.rs`'s.

use std::collections::BTreeMap;

use rusqlite::params;

use super::{
    db::State,
    items::{Items, Result},
};
use crate::{
    messages::{Delivery, MessageId, NewMessage},
    project::identity::ProjectId,
    relations::TrackerItemId,
    work::{
        AttemptId, BlockedBy, Blocker, BlockerChange, Blocking, Followed, Hold, ItemId, ItemRefusal, Mover, NewBlocker,
        SeenBlocker, StageName, WaitEnd, WaitOver, check_waive, held_up, waits,
    },
};

impl State {
    /// Changes what blocks `item`; its blockers then. `by` is whose decision it is: the user's also when an agent passes on
    /// their word.
    pub fn change_item_blockers(
        &self,
        item: ItemId,
        change: BlockerChange,
        by: Mover,
        at: u64,
    ) -> Result<Vec<Blocker>> {
        self.change_items(|items| {
            items.change_blockers(item, change, by, at)?;
            items.item_blockers(item)
        })
    }

    /// What blocks `item`, finished ones too, in the order they were added.
    pub fn item_blockers(&self, item: ItemId) -> Result<Vec<Blocker>> {
        self.items().item_blockers(item)
    }

    /// What blocks each of `project`'s items, for the ones that have any.
    pub fn project_blockers(&self, project: ProjectId) -> Result<BTreeMap<ItemId, Vec<Blocker>>> {
        let mut of_item = BTreeMap::<ItemId, Vec<Blocker>>::new();
        for (item, blocker) in self.items().blockers(OF_PROJECT, project.0)? {
            of_item.entry(item).or_default().push(blocker);
        }
        Ok(of_item)
    }

    /// The waits that are over and whose agent hasn't been told.
    pub fn waits_over(&self) -> Result<Vec<WaitOver>> {
        let items = self.items();
        items
            .rows(
                "SELECT id, item, wait_over FROM attempts WHERE wait_over IS NOT NULL ORDER BY id",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?)),
            )?
            .into_iter()
            .map(|(attempt, item, end)| {
                Ok(WaitOver {
                    attempt: AttemptId(attempt as u64),
                    item: ItemId(item as u64),
                    end: serde_json::from_str(&end)
                        .map_err(|e| items.corrupt(format!("attempt {attempt}: what ended its wait: {e}")))?,
                })
            })
            .collect()
    }

    /// The agent of `over`'s attempt is told with `message`, stored in the transaction that marks it told, or nobody is left
    /// to tell. None, with nothing stored, without a message or when `over` is old news.
    pub fn tell_wait_over(&self, over: &WaitOver, message: Option<&NewMessage>, at: u64) -> Result<Option<MessageId>> {
        self.change_items(|items| {
            let still = items.write(
                "UPDATE attempts SET wait_over = NULL WHERE id = ?1 AND wait_over = ?2",
                params![over.attempt.0 as i64, items.end_json(&over.end)?],
            )?;
            match (still, message) {
                (0, _) | (_, None) => Ok(None),
                (_, Some(message)) => Ok(Some(self.put_message(message, Delivery::Waiting, at)?)),
            }
        })
    }
}

/// Reads the blockers `filter` takes, each with the item it blocks. `i` is the blocked item.
fn blockers_query(filter: &str) -> String {
    format!(
        "SELECT b.item, b.waived_at IS NOT NULL, by.id, by.project, by.closed_at IS NOT NULL, r.remote_id, \
         r.finished, r.gone_at IS NOT NULL, r.retired IS NOT NULL, b.id FROM items i JOIN blockers b ON b.item = i.id LEFT JOIN items by ON by.id = b.by_item \
         LEFT JOIN remote_items r ON r.id = b.by_remote WHERE {filter} ORDER BY b.item, b.id"
    )
}

/// The filter for a whole project.
const OF_PROJECT: &str = "i.project = ?1";

/// An issue that was just read.
fn followed(issue: &TrackerItemId) -> Blocking {
    Blocking::Issue {
        issue: issue.clone(),
        followed: Followed::Read,
    }
}

/// The column that says what blocks, and its value.
struct ByColumn {
    name: &'static str,
    id: i64,
}

/// A blocker with its row.
struct KeptBlocker {
    id: i64,
    blocker: Blocker,
}

impl Items<'_> {
    // ───── Reading ─────

    /// The blockers `filter` takes ([`blockers_query`]).
    fn blockers(&self, filter: &str, id: u64) -> Result<Vec<(ItemId, Blocker)>> {
        let kept = self.kept_blockers(filter, id)?;
        Ok(kept.into_iter().map(|(item, kept)| (item, kept.blocker)).collect())
    }

    fn kept_blockers(&self, filter: &str, id: u64) -> Result<Vec<(ItemId, KeptBlocker)>> {
        self.rows(&blockers_query(filter), params![id as i64], |row| {
            Ok((
                (row.get::<_, i64>(0)?, row.get::<_, bool>(1)?),
                (
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, bool>(4)?,
                ),
                (row.get::<_, Option<String>>(5)?, row.get::<_, Option<bool>>(6)?),
                (row.get::<_, bool>(7)?, row.get::<_, bool>(8)?),
                row.get::<_, i64>(9)?,
            ))
        })?
        .into_iter()
        .map(
            |((item, waived), (by, project, closed), (issue, finished), (gone, retired), id)| {
                let (by, finished) = match (by, project, issue, finished) {
                    (Some(by), Some(project), None, None) => (
                        Blocking::Item {
                            item: ItemId(by as u64),
                            project: ProjectId(project as u64),
                        },
                        closed,
                    ),
                    (None, None, Some(issue), Some(finished)) => {
                        let issue = TrackerItemId::parse(&issue)
                            .ok_or_else(|| self.corrupt(format!("item {item}: it waits for {issue:?}")))?;
                        let followed = match (retired, gone) {
                            (true, _) => Followed::Disconnected,
                            (false, true) => Followed::Gone,
                            (false, false) => Followed::Read,
                        };
                        (Blocking::Issue { issue, followed }, finished)
                    }
                    _ => return Err(self.corrupt(format!("item {item}: what blocks it"))),
                };
                let hold = Hold::of(finished, waived);
                let blocker = Blocker { by, hold };
                Ok((ItemId(item as u64), KeptBlocker { id, blocker }))
            },
        )
        .collect()
    }

    pub(super) fn item_blockers(&self, item: ItemId) -> Result<Vec<Blocker>> {
        let blockers = self.blockers("i.id = ?1", item.0)?;
        Ok(blockers.into_iter().map(|(_, blocker)| blocker).collect())
    }

    // ───── Changes ─────

    fn change_blockers(&self, item: ItemId, change: BlockerChange, by: Mover, at: u64) -> Result<()> {
        let project = self.known(item)?.project;
        let kept: Vec<KeptBlocker> = {
            let kept = self.kept_blockers("i.id = ?1", item.0)?;
            kept.into_iter().map(|(_, kept)| kept).collect()
        };
        let before: Vec<Blocker> = kept.iter().map(|kept| kept.blocker.clone()).collect();
        let has = |by: &BlockedBy| kept.iter().find(|kept| kept.blocker.by.named() == *by);
        match change {
            BlockerChange::Add(new) => {
                // An issue that's an item's copy blocks as that item does, once it's sure that the read still counts.
                let new = match new {
                    NewBlocker::Issue { ref issue, through, .. } => {
                        let read = self.live(project, through, issue)?;
                        match self.owner(read.issue)? {
                            Some(owner) => NewBlocker::Item(owner),
                            None => new,
                        }
                    }
                    NewBlocker::Item(_) => new,
                };
                let by = match &new {
                    NewBlocker::Item(blocker) => BlockedBy::Item(*blocker),
                    NewBlocker::Issue { issue, .. } => BlockedBy::Issue(issue.clone()),
                };
                if let Some(has) = has(&by) {
                    return match (&has.blocker.by, new) {
                        // It was known through a tracker that's disconnected, and is through the connected one now.
                        (
                            Blocking::Issue {
                                followed: Followed::Disconnected,
                                ..
                            },
                            NewBlocker::Issue {
                                issue,
                                through,
                                standing,
                                at,
                            },
                        ) => {
                            let remote = self.know(&self.live(project, through, &issue)?, standing, at)?;
                            self.follow_again(item, has.id, &issue, remote)?;
                            self.touch(item, at)
                        }
                        (Blocking::Item { .. } | Blocking::Issue { .. }, _) => Ok(()),
                    };
                }
                let ByColumn { name, id } = match new {
                    NewBlocker::Item(blocker) if blocker == item => return Err(ItemRefusal::BlocksItself.into()),
                    NewBlocker::Item(blocker) => ByColumn {
                        name: "by_item",
                        id: self.known(blocker)?.id.0 as i64,
                    },
                    NewBlocker::Issue {
                        issue,
                        through,
                        standing,
                        at,
                    } => ByColumn {
                        name: "by_remote",
                        id: self.know(&self.live(project, through, &issue)?, standing, at)?,
                    },
                };
                self.write(
                    &format!("INSERT INTO blockers (item, {name}) VALUES (?1, ?2)"),
                    params![item.0 as i64, id],
                )?;
                if waits(&self.item_blockers(item)?) {
                    self.waits_again(item)?;
                }
            }
            BlockerChange::Remove { blocker, by_attempt } => {
                let blocker = match blocker {
                    BlockedBy::Issue(issue) => match self.owner(&issue)? {
                        Some(owner) => BlockedBy::Item(owner),
                        None => BlockedBy::Issue(issue),
                    },
                    BlockedBy::Item(_) => blocker,
                };
                let Some(removed) = has(&blocker) else {
                    return Ok(());
                };
                self.write("DELETE FROM blockers WHERE id = ?1", params![removed.id])?;
                if waits(&before) {
                    self.wait_may_be_over(item, &removed.blocker.by, WaitEnd::Removed, by_attempt)?;
                }
            }
            BlockerChange::Waive => {
                check_waive(by)?;
                for KeptBlocker { id, blocker } in &kept {
                    match blocker.hold {
                        Hold::Waits => {
                            self.write(
                                "UPDATE blockers SET waived_at = ?2 WHERE id = ?1",
                                params![id, at as i64],
                            )?;
                        }
                        Hold::Waived | Hold::Finished => {}
                    }
                }
            }
        }
        match self.item_blockers(item)? == before {
            true => Ok(()),
            false => self.touch(item, at),
        }
    }

    /// By its relation `blocker`, `item` waits for `issue` through the row `remote` from now on. It was known through a tracker
    /// that's disconnected, and may have finished or been reopened since. It's the same blocker, so the item didn't change.
    fn follow_again(&self, item: ItemId, blocker: i64, issue: &TrackerItemId, remote: i64) -> Result<()> {
        let Some((_, was)) = self.blockers("b.id = ?1", blocker as u64)?.pop() else {
            return Ok(());
        };
        let finished: bool = self.sql(self.conn.query_row(
            "SELECT finished FROM remote_items WHERE id = ?1",
            params![remote],
            |row| row.get(0),
        ))?;
        self.write(
            "UPDATE blockers SET by_remote = ?2, waived_at = CASE WHEN ?3 THEN NULL ELSE waived_at END WHERE id = ?1",
            params![blocker, remote, finished],
        )?;
        match (was.hold, finished) {
            (Hold::Waits, true) => self.wait_may_be_over(item, &followed(issue), WaitEnd::Finished, None),
            (Hold::Finished, false) => self.waits_again(item),
            (Hold::Waits | Hold::Waived, false) | (Hold::Waived | Hold::Finished, true) => Ok(()),
        }
    }

    // ───── The end of a wait ─────

    /// The item `by` was just finished or reopened: what waited for it may go on, or waits again.
    pub(super) fn item_moved(&self, by: ItemId, project: ProjectId, finished: bool) -> Result<()> {
        let column = ByColumn {
            name: "by_item",
            id: by.0 as i64,
        };
        self.blocker_moved(column, &Blocking::Item { item: by, project }, finished)
    }

    /// The same of `issue`, which Piton only knows about, in its row `remote`.
    pub(super) fn remote_moved(&self, remote: i64, issue: &TrackerItemId, finished: bool) -> Result<()> {
        let column = ByColumn {
            name: "by_remote",
            id: remote,
        };
        self.blocker_moved(column, &followed(issue), finished)
    }

    fn blocker_moved(&self, column: ByColumn, by: &Blocking, finished: bool) -> Result<()> {
        let held: Vec<(ItemId, bool)> = self.rows(
            &format!(
                "SELECT item, waived_at IS NOT NULL FROM blockers WHERE {} = ?1 ORDER BY id",
                column.name
            ),
            params![column.id],
            |row| Ok((ItemId(row.get::<_, i64>(0)? as u64), row.get(1)?)),
        )?;
        if held.is_empty() {
            return Ok(());
        }
        if !finished {
            return held.into_iter().try_for_each(|(item, _)| self.waits_again(item));
        }
        self.write(
            &format!("UPDATE blockers SET waived_at = NULL WHERE {} = ?1", column.name),
            params![column.id],
        )?;
        // One the user had waived held nothing up.
        for (item, _) in held.into_iter().filter(|(_, waived)| !waived) {
            self.wait_may_be_over(item, by, WaitEnd::Finished, None)?;
        }
        Ok(())
    }

    /// `item` waited until `by` was gone by `end`. When it doesn't wait any more, that's owed to the attempts it held up,
    /// but `knows`. What's kept is what their agents may hear: it doesn't name another project's item.
    pub(super) fn wait_may_be_over(
        &self,
        item: ItemId,
        by: &Blocking,
        end: fn(SeenBlocker) -> WaitEnd,
        knows: Option<AttemptId>,
    ) -> Result<()> {
        if waits(&self.item_blockers(item)?) {
            return Ok(());
        }
        let end = self.end_json(&end(by.seen_in(self.known(item)?.project)))?;
        for attempt in self.attempts("item = ?1", item.0)? {
            if held_up(attempt.stage.name()) && Some(attempt.id) != knows {
                self.write(
                    "UPDATE attempts SET wait_over = ?2 WHERE id = ?1",
                    params![attempt.id.0 as i64, end],
                )?;
            }
        }
        Ok(())
    }

    /// What was owed to `item`'s attempts is old news.
    pub(super) fn waits_again(&self, item: ItemId) -> Result<()> {
        self.write(
            "UPDATE attempts SET wait_over = NULL WHERE item = ?1 AND wait_over IS NOT NULL",
            params![item.0 as i64],
        )
        .map(drop)
    }

    /// `attempt` is about to be at `stage`. That its wait is over is old news to work nothing holds up any more.
    pub(super) fn wait_matters(&self, attempt: AttemptId, stage: StageName) -> Result<()> {
        match held_up(stage) {
            true => Ok(()),
            false => self
                .write(
                    "UPDATE attempts SET wait_over = NULL WHERE id = ?1 AND wait_over IS NOT NULL",
                    params![attempt.0 as i64],
                )
                .map(drop),
        }
    }

    fn end_json(&self, end: &WaitEnd) -> Result<String> {
        serde_json::to_string(end).map_err(|e| self.corrupt(e.to_string()))
    }
}

#[cfg(test)]
mod tests;
