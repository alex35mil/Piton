//! What each run used (`crate::session::usage`) in the state database: `runs`, one row for each model and thinking level in
//! a run. The only writer of it. Rows are only added to, and outlive their session.

use rusqlite::params;

use super::{StateError, db::State, projects::HOST};
use crate::session::{
    SessionKey,
    subagent::SubagentId,
    usage::{Used, UsedBy},
};

/// Which run used something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunOf {
    pub session: SessionKey,
    /// None: the session's own agent.
    pub subagent: Option<SubagentId>,
    /// Unix ms.
    pub started_at: u64,
}

impl State {
    /// Adds what a response of `run` used, `at` its end.
    pub fn add_usage(&self, run: RunOf, used: &Used, at: u64) -> Result<(), StateError> {
        let (model, thinking) = match &used.by {
            UsedBy::Model { model, thinking } => (Some(model), *thinking),
            UsedBy::Unnamed => (None, None),
        };
        let tokens = |count: u64| i64::try_from(count).unwrap_or(i64::MAX);
        self.sql(
            self.conn()
                .prepare_cached(&format!(
                    "INSERT INTO runs (session, machine, subagent, provider, model, thinking, started_at, ended_at, \
                         input, output, cache_read, cache_write, cost) \
                     VALUES (?1, {HOST}, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
                     ON CONFLICT DO UPDATE SET ended_at = excluded.ended_at, input = input + excluded.input, \
                         output = output + excluded.output, cache_read = cache_read + excluded.cache_read, \
                         cache_write = cache_write + excluded.cache_write, cost = cost + excluded.cost"
                ))
                .and_then(|mut statement| {
                    statement.execute(params![
                        run.session as i64,
                        run.subagent.map(|id| id.0 as i64),
                        model.map(|model| &model.provider),
                        model.map(|model| &model.id),
                        thinking.map(|level| level.as_str()),
                        run.started_at as i64,
                        at as i64,
                        tokens(used.tokens.input),
                        tokens(used.tokens.output),
                        tokens(used.tokens.cache_read),
                        tokens(used.tokens.cache_write),
                        used.cost,
                    ])
                }),
        )
        .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        pi::models::{ModelRef, ThinkingLevel},
        session::{
            subagent::{SubagentKind, SubagentModel},
            usage::Tokens,
        },
    };

    fn used(by: UsedBy, input: u64, cost: Option<f64>) -> Used {
        let tokens = Tokens {
            input,
            output: 1,
            cache_read: 20,
            cache_write: 3,
        };
        Used { by, tokens, cost }
    }

    fn by(model: &str, thinking: ThinkingLevel) -> UsedBy {
        UsedBy::Model {
            model: ModelRef::new("faux", model),
            thinking: Some(thinking),
        }
    }

    fn rows(state: &State) -> Vec<String> {
        let mut statement = state
            .conn()
            .prepare(
                "SELECT concat_ws('|', session, ifnull(subagent, '-'), ifnull(model, '-'), ifnull(thinking, '-'), started_at, \
                 ended_at, input, output, cache_read, cache_write, ifnull(cost, '-')) FROM runs ORDER BY id",
            )
            .unwrap();
        let rows = statement.query_map([], |row| row.get(0)).unwrap();
        rows.collect::<rusqlite::Result<_>>().unwrap()
    }

    #[test]
    fn a_run_has_one_row_for_each_model_and_level() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("piton.db");
        let state = State::open(&path).unwrap();
        let reviewer = SubagentModel {
            model: ModelRef::new("faux", "a"),
            thinking: None,
        };
        let subagent = state.start_subagent(7, SubagentKind::Review, &reviewer, 1).unwrap();
        let run = |subagent, started_at| RunOf {
            session: 7,
            subagent,
            started_at,
        };
        let add = |run, by, at| state.add_usage(run, &used(by, 100, Some(0.5)), at).unwrap();
        use ThinkingLevel::{High, Low};
        for at in [11, 12] {
            add(run(None, 10), by("a", Low), at);
            add(run(None, 10), by("a", High), at);
            add(run(None, 10), by("b", Low), at);
            add(run(None, 10), UsedBy::Unnamed, at);
            add(run(Some(subagent), 10), by("a", Low), at);
        }
        add(run(None, 20), by("a", Low), 21);
        drop(state);
        assert_eq!(
            rows(&State::open(&path).unwrap()),
            [
                "7|-|a|low|10|12|200|2|40|6|1.0",
                "7|-|a|high|10|12|200|2|40|6|1.0",
                "7|-|b|low|10|12|200|2|40|6|1.0",
                "7|-|-|-|10|12|200|2|40|6|1.0",
                "7|1|a|low|10|12|200|2|40|6|1.0",
                "7|-|a|low|20|21|100|1|20|3|0.5",
            ]
        );
    }

    #[test]
    fn a_row_with_an_unknown_cost_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        let run = RunOf {
            session: 7,
            subagent: None,
            started_at: 10,
        };
        for cost in [Some(0.5), None, Some(0.5)] {
            state.add_usage(run, &used(UsedBy::Unnamed, 1, cost), 11).unwrap();
        }
        assert_eq!(rows(&state), ["7|-|-|-|10|11|3|3|60|9|-"]);
    }
}
