//! The agents that work for a session (`crate::session::subagent`) in the state database: `subagents`. The only writer of
//! it. One of an item's review starts and ends with it, in its transaction (`reviews.rs`). A row outlives its session.

use rusqlite::params;

use super::{
    StateError,
    db::State,
    items::{Items, Result},
};
use crate::{
    pi::models::{ModelRef, ThinkingLevel},
    session::{
        SessionKey,
        subagent::{Subagent, SubagentEnd, SubagentId, SubagentKind, SubagentModel, SubagentState},
    },
};

impl State {
    pub fn start_subagent(
        &self,
        session: SessionKey,
        kind: SubagentKind,
        runs_on: &SubagentModel,
        at: u64,
    ) -> Result<SubagentId> {
        self.items().start_subagent(session, kind, runs_on, at)
    }

    /// `session`'s own subagent `id`, while it runs.
    pub fn running_subagent(&self, session: SessionKey, id: SubagentId) -> Result<Option<Subagent>> {
        let items = self.items();
        let runs = items.sql(items.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM subagents WHERE id = ?1 AND session = ?2 AND state = 'running')",
            params![id.0 as i64, session as i64],
            |row| row.get(0),
        ))?;
        match runs {
            true => items.subagent(id.0 as i64).map(Some),
            false => Ok(None),
        }
    }

    /// Ends one that runs.
    pub fn end_subagent(&self, id: SubagentId, end: SubagentEnd, at: u64) -> Result<()> {
        self.items().end_subagent(id, end, at)
    }

    /// `session`'s pi ended, and its subagents with it.
    pub fn stop_subagents_of(&self, session: SessionKey, at: u64) -> std::result::Result<(), StateError> {
        self.sql(self.conn().execute(
            "UPDATE subagents SET state = 'stopped', ended_at = ?2 WHERE state = 'running' AND session = ?1",
            params![session as i64, at as i64],
        ))
        .map(drop)
    }

    /// No pi runs, so no subagent does.
    pub fn stop_all_subagents(&self, at: u64) -> std::result::Result<(), StateError> {
        self.sql(self.conn().execute(
            "UPDATE subagents SET state = 'stopped', ended_at = ?1 WHERE state = 'running'",
            params![at as i64],
        ))
        .map(drop)
    }
}

impl Items<'_> {
    pub(super) fn start_subagent(
        &self,
        session: SessionKey,
        kind: SubagentKind,
        runs_on: &SubagentModel,
        at: u64,
    ) -> Result<SubagentId> {
        self.write(
            "INSERT INTO subagents (session, kind, provider, model, thinking, state, started_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, 'running', ?6)",
            params![
                session as i64,
                kind_name(kind),
                runs_on.model.provider,
                runs_on.model.id,
                runs_on.thinking.map(ThinkingLevel::as_str),
                at as i64
            ],
        )?;
        Ok(SubagentId(self.conn.last_insert_rowid() as u64))
    }

    /// Ends one that runs.
    pub(super) fn end_subagent(&self, subagent: SubagentId, end: SubagentEnd, at: u64) -> Result<()> {
        self.write(
            "UPDATE subagents SET state = ?2, ended_at = ?3 WHERE id = ?1 AND state = 'running'",
            params![subagent.0 as i64, end_name(end), at as i64],
        )
        .map(drop)
    }

    pub(super) fn subagent(&self, id: i64) -> Result<Subagent> {
        let (session, kind, model, thinking, state, started_at, ended_at) = self.sql(self.conn.query_row(
            "SELECT session, kind, provider, model, thinking, state, started_at, ended_at FROM subagents WHERE id = ?1",
            [id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    ModelRef {
                        provider: row.get(2)?,
                        id: row.get(3)?,
                    },
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, Option<i64>>(7)?,
                ))
            },
        ))?;
        let wrong = |what: &str| self.corrupt(format!("subagent {id}: {what}"));
        let state = match (state.as_str(), ended_at) {
            ("running", None) => SubagentState::Running,
            (name, Some(at)) => SubagentState::Ended {
                end: end_named(name).ok_or_else(|| wrong("its state"))?,
                at: at as u64,
            },
            (_, None) => return Err(wrong("when it ended")),
        };
        Ok(Subagent {
            id: SubagentId(id as u64),
            session: session as SessionKey,
            kind: kind_named(&kind).ok_or_else(|| wrong("what it's for"))?,
            runs_on: SubagentModel {
                model,
                thinking: thinking
                    .map(|level| ThinkingLevel::parse(&level).ok_or_else(|| wrong("its thinking level")))
                    .transpose()?,
            },
            state,
            started_at: started_at as u64,
        })
    }
}

fn kind_name(kind: SubagentKind) -> &'static str {
    match kind {
        SubagentKind::Review => "review",
    }
}

fn kind_named(name: &str) -> Option<SubagentKind> {
    [SubagentKind::Review].into_iter().find(|kind| kind_name(*kind) == name)
}

fn end_name(end: SubagentEnd) -> &'static str {
    match end {
        SubagentEnd::Done => "done",
        SubagentEnd::Failed => "failed",
        SubagentEnd::Stopped => "stopped",
    }
}

fn end_named(name: &str) -> Option<SubagentEnd> {
    use SubagentEnd::*;
    [Done, Failed, Stopped].into_iter().find(|end| end_name(*end) == name)
}
