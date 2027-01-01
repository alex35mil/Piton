//! What the user said to what a project's files propose (`crate::agreements`): one answer per project and subject, by the
//! subject's whole snapshot. A subject that changed in any way has none.

use rusqlite::{OptionalExtension, params};

use super::{State, StateError, sqlite};
use crate::{
    agreements::{Answer, Subject},
    project::identity::ProjectId,
};

impl State {
    /// The user's answer to exactly `subject` in `project`.
    pub fn agreement(&self, project: ProjectId, subject: &Subject) -> Result<Option<Answer>, StateError> {
        self.conn()
            .query_row(
                "SELECT answer = 'allowed' FROM agreements WHERE project = ?1 AND subject = ?2",
                params![project.0 as i64, subject.snapshot()],
                |row| row.get::<_, bool>(0),
            )
            .optional()
            .map(|allowed| {
                allowed.map(|allowed| match allowed {
                    true => Answer::Allowed,
                    false => Answer::Denied,
                })
            })
            .map_err(|source| sqlite(self.path(), source))
    }

    pub fn keep_agreement(
        &self,
        project: ProjectId,
        subject: &Subject,
        answer: Answer,
        at: u64,
    ) -> Result<(), StateError> {
        let answer = match answer {
            Answer::Allowed => "allowed",
            Answer::Denied => "denied",
        };
        self.conn()
            .execute(
                "INSERT INTO agreements (project, subject, answer, answered_at) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT (project, subject) DO UPDATE SET answer = excluded.answer, answered_at = excluded.answered_at",
                params![project.0 as i64, subject.snapshot(), answer, at as i64],
            )
            .map(drop)
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Forgets every answer of `project`'s: how many there were.
    pub fn forget_agreements(&self, project: ProjectId) -> Result<usize, StateError> {
        self.conn()
            .execute("DELETE FROM agreements WHERE project = ?1", params![project.0 as i64])
            .map_err(|source| sqlite(self.path(), source))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::{agreements::remotes::Remotes, config::tables::shipping::Landing};

    #[test]
    fn an_answer_is_for_one_subject_of_one_project() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("piton.db");
        let state = State::open(&db).unwrap();
        let project = |path: &str| state.project_at(Path::new(path)).unwrap().unwrap().id;
        let (app, other) = (project("/p/app"), project("/p/other"));
        let landing = |lands_by| Subject::Landing {
            lands_by,
            remotes: Remotes::for_tests(&["git@github.com:o/r"], &[], None),
        };
        let (push, commits) = (landing(Landing::PushOnly), landing(Landing::CommitsOnTarget));
        state.keep_agreement(app, &push, Answer::Allowed, 1).unwrap();
        state.keep_agreement(app, &commits, Answer::Denied, 2).unwrap();
        // Kept over a restart.
        drop(state);
        let state = State::open(&db).unwrap();
        assert_eq!(state.agreement(app, &push).unwrap(), Some(Answer::Allowed));
        assert_eq!(state.agreement(app, &commits).unwrap(), Some(Answer::Denied));
        assert_eq!(state.agreement(other, &push).unwrap(), None);
        state.keep_agreement(app, &push, Answer::Denied, 3).unwrap();
        assert_eq!(state.agreement(app, &push).unwrap(), Some(Answer::Denied));
        state.keep_agreement(other, &push, Answer::Allowed, 4).unwrap();
        assert_eq!(state.forget_agreements(app).unwrap(), 2);
        assert_eq!(state.agreement(app, &push).unwrap(), None);
        assert_eq!(state.agreement(other, &push).unwrap(), Some(Answer::Allowed));
    }
}
