//! What blocks the user's items (`crate::work::BlockedBy`) in the state database: `blockers`, `known_issues`, and
//! `attempts.wait_over`. The only writer of them. Each operation is one transaction, as for the items (`items.rs`), which
//! say here when one was closed or reopened ([`Items::blocker_moved`]).
//!
//! What ended a wait is kept with the change that ended it, for each attempt whose agent waited, until that agent was told
//! or it's old news: the item waits again, or the attempt is Ready or over.
//!
//! What blocks started workflow entities is `blockers.rs`'s.

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, params};

use super::{
    db::State,
    items::{Items, Result},
};
use crate::{
    messages::{Delivery, MessageId, NewMessage},
    project::identity::ProjectId,
    relations::{TrackerItemId, blocker::Standing},
    work::{
        AttemptId, BlockedBy, Blocker, BlockerChange, Blocking, Hold, ItemId, ItemRefusal, Mover, NewBlocker,
        StageName, WaitEnd, WaitOver, check_waive, held_up, issue_finished, told_of, waits,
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

    /// Keeps how far a tracker's issue is, as read at `at`. Nothing happens when nothing waits for it, or when a later read
    /// is kept.
    pub fn read_known_issue(&self, issue: &TrackerItemId, standing: Standing, at: u64) -> Result<()> {
        self.change_items(|items| match items.known_issue(issue)? {
            Some(_) => items.read_issue(issue, standing, at).map(drop),
            None => Ok(()),
        })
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
        "SELECT b.item, b.waived_at IS NOT NULL, by.id, by.project, by.closed_at IS NOT NULL, k.tracker_item, \
         k.finished FROM items i JOIN blockers b ON b.item = i.id LEFT JOIN items by ON by.id = b.by_item \
         LEFT JOIN known_issues k ON k.id = b.by_remote WHERE {filter} ORDER BY b.item, b.id"
    )
}

/// The filter for a whole project.
const OF_PROJECT: &str = "i.project = ?1";

/// The condition for the blockers by one item or issue, and its value.
struct ByColumn {
    condition: &'static str,
    id: i64,
}

impl Items<'_> {
    // ───── Reading ─────

    /// The blockers `filter` takes ([`blockers_query`]).
    fn blockers(&self, filter: &str, id: u64) -> Result<Vec<(ItemId, Blocker)>> {
        self.rows(&blockers_query(filter), params![id as i64], |row| {
            Ok((
                (row.get::<_, i64>(0)?, row.get::<_, bool>(1)?),
                (
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, bool>(4)?,
                ),
                (row.get::<_, Option<String>>(5)?, row.get::<_, Option<bool>>(6)?),
            ))
        })?
        .into_iter()
        .map(|((item, waived), (by, project, closed), (issue, finished))| {
            let (by, finished) = match (by, project, issue, finished) {
                (Some(by), Some(project), None, None) => (
                    Blocking::Item {
                        item: ItemId(by as u64),
                        project: ProjectId(project as u64),
                    },
                    closed,
                ),
                (None, None, Some(issue), Some(finished)) => {
                    let id = TrackerItemId::parse(&issue)
                        .ok_or_else(|| self.corrupt(format!("item {item}: it waits for {issue:?}")))?;
                    (Blocking::Issue(id), finished)
                }
                _ => return Err(self.corrupt(format!("item {item}: what blocks it"))),
            };
            let hold = Hold::of(finished, waived);
            Ok((ItemId(item as u64), Blocker { by, hold }))
        })
        .collect()
    }

    fn item_blockers(&self, item: ItemId) -> Result<Vec<Blocker>> {
        let blockers = self.blockers("i.id = ?1", item.0)?;
        Ok(blockers.into_iter().map(|(_, blocker)| blocker).collect())
    }

    fn known_issue(&self, issue: &TrackerItemId) -> Result<Option<i64>> {
        self.sql(
            self.conn
                .query_row(
                    "SELECT id FROM known_issues WHERE tracker_item = ?1",
                    params![issue.to_string()],
                    |row| row.get(0),
                )
                .optional(),
        )
    }

    /// Where `by` is in the rows; none for an issue nothing waited for yet.
    fn by_column(&self, by: &BlockedBy) -> Result<Option<ByColumn>> {
        Ok(match by {
            BlockedBy::Item(item) => Some(ByColumn {
                condition: "by_item = ?1",
                id: item.0 as i64,
            }),
            BlockedBy::Issue(issue) => self.known_issue(issue)?.map(|id| ByColumn {
                condition: "by_remote = ?1",
                id,
            }),
        })
    }

    // ───── Changes ─────

    fn change_blockers(&self, item: ItemId, change: BlockerChange, by: Mover, at: u64) -> Result<()> {
        self.known(item)?;
        let before = self.item_blockers(item)?;
        let has = |by: &BlockedBy| before.iter().find(|kept| kept.by.named() == *by);
        match change {
            BlockerChange::Add(new) => {
                let by = match &new {
                    NewBlocker::Item(blocker) => BlockedBy::Item(*blocker),
                    NewBlocker::Issue { issue, .. } => BlockedBy::Issue(issue.clone()),
                };
                if has(&by).is_some() {
                    return Ok(());
                }
                let (column, id) = match new {
                    NewBlocker::Item(blocker) if blocker == item => return Err(ItemRefusal::BlocksItself.into()),
                    NewBlocker::Item(blocker) => ("by_item", self.known(blocker)?.id.0 as i64),
                    NewBlocker::Issue { issue, standing, at } => ("by_remote", self.read_issue(&issue, standing, at)?),
                };
                self.write(
                    &format!("INSERT INTO blockers (item, {column}) VALUES (?1, ?2)"),
                    params![item.0 as i64, id],
                )?;
                if waits(&self.item_blockers(item)?) {
                    self.waits_again(item)?;
                }
            }
            BlockerChange::Remove { blocker, by_attempt } => {
                let Some(removed) = has(&blocker) else {
                    return Ok(());
                };
                if let Some(column) = self.by_column(&blocker)? {
                    self.write(
                        &format!("DELETE FROM blockers WHERE {} AND item = ?2", column.condition),
                        params![column.id, item.0 as i64],
                    )?;
                }
                if waits(&before) {
                    self.wait_may_be_over(item, &removed.by, WaitEnd::Removed, by_attempt)?;
                }
            }
            BlockerChange::Waive => {
                check_waive(by)?;
                for blocker in &before {
                    match (blocker.hold, self.by_column(&blocker.by.named())?) {
                        (Hold::Waits, Some(column)) => {
                            self.write(
                                &format!(
                                    "UPDATE blockers SET waived_at = ?3 WHERE {} AND item = ?2",
                                    column.condition
                                ),
                                params![column.id, item.0 as i64, at as i64],
                            )?;
                        }
                        (Hold::Waits, None) | (Hold::Waived | Hold::Finished, _) => {}
                    }
                }
            }
        }
        match self.item_blockers(item)? == before {
            true => Ok(()),
            false => self.touch(item, at),
        }
    }

    /// Keeps how far `issue` is, as read at `at`, unless a later read is kept; its row.
    fn read_issue(&self, issue: &TrackerItemId, standing: Standing, at: u64) -> Result<i64> {
        let known = self.sql(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM tracker_items WHERE id = ?1)",
            params![issue.to_string()],
            |row| row.get::<_, bool>(0),
        ))?;
        if !known {
            return Err(ItemRefusal::UnknownIssue.into());
        }
        let finished = issue_finished(standing);
        let kept = self.sql(
            self.conn
                .query_row(
                    "SELECT id, finished, read_at FROM known_issues WHERE tracker_item = ?1",
                    params![issue.to_string()],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?, row.get::<_, i64>(2)?)),
                )
                .optional(),
        )?;
        match kept {
            None => {
                self.write(
                    "INSERT INTO known_issues (tracker_item, finished, read_at) VALUES (?1, ?2, ?3)",
                    params![issue.to_string(), finished, at as i64],
                )?;
                Ok(self.conn.last_insert_rowid())
            }
            Some((id, _, read_at)) if read_at > at as i64 => Ok(id),
            Some((id, was, _)) => {
                self.write(
                    "UPDATE known_issues SET finished = ?2, read_at = ?3 WHERE id = ?1",
                    params![id, finished, at as i64],
                )?;
                if was != finished {
                    self.blocker_moved(&Blocking::Issue(issue.clone()), finished)?;
                }
                Ok(id)
            }
        }
    }

    // ───── The end of a wait ─────

    /// `by` was just finished or reopened: what waited for it may go on, or waits again.
    pub(super) fn blocker_moved(&self, by: &Blocking, finished: bool) -> Result<()> {
        let Some(column) = self.by_column(&by.named())? else {
            return Ok(());
        };
        let held: Vec<(ItemId, bool)> = self.rows(
            &format!(
                "SELECT item, waived_at IS NOT NULL FROM blockers WHERE {} ORDER BY id",
                column.condition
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
            &format!("UPDATE blockers SET waived_at = NULL WHERE {}", column.condition),
            params![column.id],
        )?;
        // One the user had waived held nothing up.
        for (item, _) in held.into_iter().filter(|(_, waived)| !waived) {
            self.wait_may_be_over(item, by, WaitEnd::Finished, None)?;
        }
        Ok(())
    }

    /// `item` waited until `by` was gone by `end`. When it doesn't wait any more, that's owed to the attempts it held up,
    /// but `knows`.
    fn wait_may_be_over(
        &self,
        item: ItemId,
        by: &Blocking,
        end: fn(BlockedBy) -> WaitEnd,
        knows: Option<AttemptId>,
    ) -> Result<()> {
        if waits(&self.item_blockers(item)?) || !told_of(self.known(item)?.project, by) {
            return Ok(());
        }
        let end = self.end_json(&end(by.named()))?;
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
    fn waits_again(&self, item: ItemId) -> Result<()> {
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
