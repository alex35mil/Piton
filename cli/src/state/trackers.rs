//! Projects' connections to trackers (`crate::tracker::connection`) and the issues known through them: `trackers` and
//! `remote_items`. The only writer of both. Each operation is one transaction.
//!
//! A connection's row is never removed. Switching and disconnecting set it and its issues aside, and connecting the same
//! place again brings them back, so an item's link to its issue is kept (#35). Nothing here changes an item.
//!
//! An issue is an item's other copy, or one Piton only knows about, which items can wait for (`item_blockers.rs`). What an
//! item's copy agrees on, and what's on its way there, is `copies.rs`'s.

use rusqlite::{Connection, OptionalExtension, params};

use super::{
    State, StateError,
    items::{Items, Result},
    sqlite,
};
use crate::{
    agreements::{Answer, Subject},
    project::identity::ProjectId,
    relations::{TrackerItemId, blocker::Standing},
    tracker::connection::{KeptConnection, Period, Proposal, TrackerId, TrackerPlace, Yes},
    work::{Blocking, Followed, Item, ItemId, ItemRefusal, RemoteReading, WaitEnd, issue_finished},
};

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "reading from and writing to a tracker (#1151, #1152) is the first use"
    )
)]
pub(super) mod copies;

/// What the user's no to a tracker did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Declined {
    /// It isn't asked about again.
    Kept,
    /// That, and the connection to it ended.
    Disconnected,
    /// Nothing: the project was connected after they were asked.
    Outdated,
}

impl State {
    /// `project`'s connection, with the newest yes.
    pub fn tracker_connection(&self, project: ProjectId) -> std::result::Result<Option<KeptConnection>, StateError> {
        connection(self.conn(), project)
            .map_err(|source| sqlite(self.path(), source))?
            .map(|(period, yes, connected_at)| {
                let yes = serde_json::from_str(&yes).map_err(|e| StateError::Encoding {
                    path: self.path().to_path_buf(),
                    reason: format!("tracker {}: what the user said yes to: {e}", period.tracker.0),
                })?;
                Ok(KeptConnection {
                    period,
                    yes,
                    connected_at,
                })
            })
            .transpose()
    }

    /// Connects `project` with exactly `yes`, which replaces any earlier one. Another place's connection ends. A place that
    /// was connected before gets its row back, and the links it had. An earlier no to the tracker is taken back.
    pub fn connect_tracker(&self, project: ProjectId, yes: &Yes, at: u64) -> Result<Period> {
        let place = yes.proposal.place();
        let (name, provider) = (place.to_string(), place.provider());
        let no = Subject::Connection(yes.proposal.clone()).snapshot();
        self.change_items(|items| {
            let snapshot = serde_json::to_string(yes).map_err(|e| items.corrupt(e.to_string()))?;
            let id = project.0 as i64;
            items.write(
                "DELETE FROM agreements WHERE project = ?1 AND subject = ?2",
                params![id, no],
            )?;
            let connected: Option<String> = items.sql(
                items
                    .conn
                    .query_row(
                        "SELECT place FROM trackers WHERE project = ?1 AND disconnected_at IS NULL",
                        params![id],
                        |row| row.get(0),
                    )
                    .optional(),
            )?;
            if connected.is_some_and(|connected| connected != name) {
                items.sql(set_aside(items.conn, project, at))?;
            }
            let period = items.sql(items.conn.query_row(
                "INSERT INTO trackers (project, provider, place, yes, connected_at) VALUES (?1, ?2, ?3, ?4, ?5) \
                 ON CONFLICT (project, place) DO UPDATE SET yes = excluded.yes, disconnected_at = NULL, \
                 times = times + (disconnected_at IS NOT NULL), \
                 connected_at = CASE WHEN disconnected_at IS NULL THEN connected_at ELSE excluded.connected_at END \
                 RETURNING id, times",
                params![id, provider, name, snapshot, at as i64],
                |row| {
                    Ok(Period {
                        tracker: TrackerId(row.get::<_, i64>(0)? as u64),
                        nth: row.get(1)?,
                    })
                },
            ))?;
            items.write(
                "UPDATE remote_items SET retired = NULL WHERE tracker = ?1 AND retired = 'disconnected'",
                params![period.tracker.0 as i64],
            )?;
            Ok(period)
        })
    }

    /// The user's no to `proposal`, asked while `asked_over` was the connection. When `project` is connected to that tracker,
    /// with these settings or others, the connection ends: their newest answer is the no, so going back to what they once
    /// said yes to mustn't connect it again. A connection made or changed since the question is their newer answer, and the
    /// no isn't kept.
    pub fn decline_tracker(
        &self,
        project: ProjectId,
        proposal: &Proposal,
        asked_over: Option<&KeptConnection>,
        at: u64,
    ) -> std::result::Result<Declined, StateError> {
        self.whole(|| {
            let connected = self.tracker_connection(project)?;
            if connected.is_some() && connected.as_ref() != asked_over {
                return Ok(Declined::Outdated);
            }
            let ends = connected.is_some_and(|kept| kept.yes.proposal.place() == proposal.place());
            if ends {
                set_aside(self.conn(), project, at).map_err(|source| sqlite(self.path(), source))?;
            }
            self.keep_agreement(project, &Subject::Connection(proposal.clone()), Answer::Denied, at)?;
            Ok(match ends {
                true => Declined::Disconnected,
                false => Declined::Kept,
            })
        })
    }

    /// Ends `project`'s connection, when it has one: whether it had. Its items and links stay. `no` is a tracker not to ask
    /// about again.
    pub fn disconnect_tracker(
        &self,
        project: ProjectId,
        no: Option<&Subject>,
        at: u64,
    ) -> std::result::Result<bool, StateError> {
        self.whole(|| {
            let had = set_aside(self.conn(), project, at).map_err(|source| sqlite(self.path(), source))?;
            if let Some(no) = no {
                self.keep_agreement(project, no, Answer::Denied, at)?;
            }
            Ok(had)
        })
    }
}

/// The connection's row: its period, the yes as it's stored, and since when.
fn connection(conn: &Connection, project: ProjectId) -> rusqlite::Result<Option<(Period, String, u64)>> {
    conn.query_row(
        "SELECT id, times, yes, connected_at FROM trackers WHERE project = ?1 AND disconnected_at IS NULL",
        params![project.0 as i64],
        |row| {
            Ok((
                Period {
                    tracker: TrackerId(row.get::<_, i64>(0)? as u64),
                    nth: row.get(1)?,
                },
                row.get(2)?,
                row.get::<_, i64>(3)? as u64,
            ))
        },
    )
    .optional()
}

/// Ends the connection `project` has, and sets its issues aside: whether there was one.
fn set_aside(conn: &Connection, project: ProjectId, at: u64) -> rusqlite::Result<bool> {
    let id = project.0 as i64;
    conn.execute(
        "UPDATE remote_items SET retired = 'disconnected' WHERE retired IS NULL AND tracker IN \
         (SELECT id FROM trackers WHERE project = ?1 AND disconnected_at IS NULL)",
        params![id],
    )?;
    conn.execute(
        "UPDATE trackers SET disconnected_at = ?2, yes = NULL WHERE project = ?1 AND disconnected_at IS NULL",
        params![id, at as i64],
    )
    .map(|ended| ended > 0)
}

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "its callers come with the sync Tasks of #1070")
)]
impl State {
    /// Keeps what a read through the connection `through` said of `issue` at `at`. Nothing happens when nobody knows the issue
    /// there, when that connection ended meanwhile, connected again or not, or when a later read is kept.
    pub fn read_remote_item(
        &self,
        through: Period,
        issue: &TrackerItemId,
        reading: RemoteReading,
        at: u64,
    ) -> Result<()> {
        self.change_items(|items| match items.remote_item(through, issue)? {
            Some(known) => items.keep_reading(&known, issue, reading, at),
            None => Ok(()),
        })
    }

    /// `issue`, as read through the connection `through` of `item`'s project, is that item's other copy from now on. What
    /// waited for the issue waits for the item.
    pub fn link_item(
        &self,
        item: ItemId,
        issue: &TrackerItemId,
        through: Period,
        standing: Standing,
        at: u64,
    ) -> Result<()> {
        self.change_items(|items| {
            let project = items.known(item)?.project;
            let read = items.live(project, through, issue)?;
            if !read.place.holds(issue) {
                return Err(ItemRefusal::NotOnTracker.into());
            }
            match items.owner(issue)? {
                Some(own) if own == item => {
                    return match items.remote_item(through, issue)? {
                        Some(_) => Ok(()),
                        None => Err(ItemRefusal::LinkSetAside.into()),
                    };
                }
                Some(_) => return Err(ItemRefusal::IssueTaken.into()),
                None => {}
            }
            if items.has_copy(item)? {
                return Err(ItemRefusal::HasCopy.into());
            }
            let known = items.know(&read, standing, at)?;
            items.write(
                "UPDATE remote_items SET item = ?2 WHERE id = ?1",
                params![known, item.0 as i64],
            )?;
            items.issue_became(issue, item, at)
        })
    }

    /// The issue that's `item`'s copy on the tracker its project is connected to now. None while its creation isn't confirmed.
    pub fn item_copy(&self, item: ItemId) -> Result<Option<TrackerItemId>> {
        let items = self.items();
        let copy: Option<String> = items.sql(
            items
                .conn
                .query_row(
                    "SELECT remote_id FROM remote_items WHERE item = ?1 AND retired IS NULL AND remote_id IS NOT NULL",
                    params![item.0 as i64],
                    |row| row.get(0),
                )
                .optional(),
        )?;
        copy.map(|copy| {
            TrackerItemId::parse(&copy).ok_or_else(|| items.corrupt(format!("item {}: its copy {copy:?}", item.0)))
        })
        .transpose()
    }
}

/// An issue as it was read through a connection that still holds: made only by [`Items::live`], and needed by everything that
/// keeps something because of such a read, so none that outlived its connection gets in.
pub(super) struct LiveRead<'a> {
    project: ProjectId,
    through: Period,
    place: TrackerPlace,
    pub(super) issue: &'a TrackerItemId,
}

/// An issue as `remote_items` has it.
pub(super) struct RemoteItem {
    id: i64,
    item: Option<ItemId>,
    finished: bool,
    read_at: u64,
}

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "its callers come with the next Tasks of #1070")
)]
impl Items<'_> {
    /// `issue`, read through `through`, when that's still the connection `project` has, and its tracker reaches the issue.
    /// That's for its records: whether anything may come in or go out now is [`crate::tracker::connection::look`]'s to say.
    pub(super) fn live<'a>(
        &self,
        project: ProjectId,
        through: Period,
        issue: &'a TrackerItemId,
    ) -> Result<LiveRead<'a>> {
        let place = self.connected(project, through)?;
        match place.reaches(issue) {
            true => Ok(LiveRead {
                project,
                through,
                place,
                issue,
            }),
            false => Err(ItemRefusal::NotOnTracker.into()),
        }
    }

    /// The place `project` is connected to, when `through` is still that connection.
    fn connected(&self, project: ProjectId, through: Period) -> Result<TrackerPlace> {
        let Some((period, yes, _)) = self.sql(connection(self.conn, project))? else {
            return Err(ItemRefusal::NoTracker.into());
        };
        if period != through {
            return Err(ItemRefusal::ConnectionChanged.into());
        }
        let yes: Yes = serde_json::from_str(&yes)
            .map_err(|e| self.corrupt(format!("tracker {}: its yes: {e}", period.tracker.0)))?;
        Ok(yes.proposal.place())
    }

    /// `issue` under the connection `through`, while that lasts.
    fn remote_item(&self, through: Period, issue: &TrackerItemId) -> Result<Option<RemoteItem>> {
        self.sql(
            self.conn
                .query_row(
                    "SELECT r.id, r.item, r.finished, r.read_at FROM trackers t JOIN remote_items r ON r.tracker = t.id \
                     WHERE t.id = ?1 AND t.times = ?2 AND t.disconnected_at IS NULL AND r.retired IS NULL \
                     AND r.remote_id = ?3",
                    params![through.tracker.0 as i64, through.nth, issue.to_string()],
                    |row| {
                        Ok(RemoteItem {
                            id: row.get(0)?,
                            item: row.get::<_, Option<i64>>(1)?.map(|item| ItemId(item as u64)),
                            finished: row.get(2)?,
                            read_at: row.get::<_, i64>(3)? as u64,
                        })
                    },
                )
                .optional(),
        )
    }

    /// The item that `issue` is the other copy of, in any project, also while that one's tracker is disconnected.
    pub(super) fn owner(&self, issue: &TrackerItemId) -> Result<Option<ItemId>> {
        self.sql(
            self.conn
                .query_row(
                    "SELECT item FROM remote_items WHERE remote_id = ?1 AND item IS NOT NULL",
                    params![issue.to_string()],
                    |row| row.get::<_, i64>(0),
                )
                .optional(),
        )
        .map(|item| item.map(|item| ItemId(item as u64)))
    }

    /// Makes the issue of `read` known under its connection; its row.
    pub(super) fn know(&self, read: &LiveRead<'_>, standing: Standing, at: u64) -> Result<i64> {
        let LiveRead {
            project,
            through,
            issue,
            ..
        } = *read;
        let titled: bool = self.sql(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM tracker_items WHERE id = ?1)",
            params![issue.to_string()],
            |row| row.get(0),
        ))?;
        if !titled {
            return Err(ItemRefusal::UnknownIssue.into());
        }
        if let Some(known) = self.remote_item(through, issue)? {
            self.keep_reading(&known, issue, RemoteReading::Standing(standing), at)?;
            return Ok(known.id);
        }
        self.write(
            "INSERT INTO remote_items (tracker, project, remote_id, finished, read_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                through.tracker.0 as i64,
                project.0 as i64,
                issue.to_string(),
                issue_finished(standing),
                at as i64
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    fn keep_reading(&self, known: &RemoteItem, issue: &TrackerItemId, reading: RemoteReading, at: u64) -> Result<()> {
        if known.read_at > at {
            return Ok(());
        }
        let (finished, gone_at) = match reading {
            RemoteReading::Standing(standing) => (issue_finished(standing), None),
            // How far it was stays: nobody can tell whether it was finished.
            RemoteReading::Gone => (known.finished, Some(at as i64)),
        };
        self.write(
            "UPDATE remote_items SET finished = ?2, read_at = ?3, gone_at = ?4 WHERE id = ?1",
            params![known.id, finished, at as i64, gone_at],
        )?;
        // What waits for an item's copy waits for the item.
        match known.item.is_none() && finished != known.finished {
            true => self.remote_moved(known.id, issue, finished),
            false => Ok(()),
        }
    }

    /// `issue` is `item`'s copy now: whatever waited for the issue, in any project, waits for the item instead.
    fn issue_became(&self, issue: &TrackerItemId, item: ItemId, at: u64) -> Result<()> {
        let Item { state, project, .. } = self.known(item)?;
        let closed = state.closed_at().is_some();
        let held = self.rows(
            "SELECT b.id, b.item, b.waived_at IS NOT NULL, r.finished FROM blockers b \
             JOIN remote_items r ON r.id = b.by_remote WHERE r.remote_id = ?1 ORDER BY b.id",
            params![issue.to_string()],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    ItemId(row.get::<_, i64>(1)? as u64),
                    row.get::<_, bool>(2)?,
                    row.get::<_, bool>(3)?,
                ))
            },
        )?;
        let by = Blocking::Item { item, project };
        for (blocker, waiting, waived, finished) in held {
            let waits = !finished && !waived;
            let twice: bool = self.sql(self.conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM blockers WHERE item = ?1 AND by_item = ?2)",
                params![waiting.0 as i64, item.0 as i64],
                |row| row.get(0),
            ))?;
            if waiting == item || twice {
                self.write("DELETE FROM blockers WHERE id = ?1", params![blocker])?;
            } else {
                self.write(
                    "UPDATE blockers SET by_remote = NULL, by_item = ?2, \
                     waived_at = CASE WHEN ?3 THEN NULL ELSE waived_at END WHERE id = ?1",
                    params![blocker, item.0 as i64, closed],
                )?;
            }
            // Of two relations that became one, the one the user didn't waive goes on holding it up.
            if twice && waits && !closed {
                self.write(
                    "UPDATE blockers SET waived_at = NULL WHERE item = ?1 AND by_item = ?2",
                    params![waiting.0 as i64, item.0 as i64],
                )?;
            }
            self.touch(waiting, at)?;
            match (waiting == item, waits, closed) {
                (true, true, _) => {
                    let theirs = Blocking::Issue {
                        issue: issue.clone(),
                        followed: Followed::Read,
                    };
                    self.wait_may_be_over(waiting, &theirs, WaitEnd::Removed, None)?;
                }
                (false, true, true) => self.wait_may_be_over(waiting, &by, WaitEnd::Finished, None)?,
                (false, false, false) if crate::work::waits(&self.item_blockers(waiting)?) => {
                    self.waits_again(waiting)?
                }
                (true, false, _) | (false, true, false) | (false, false, _) => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
