//! The other files of attempts' work folders (`crate::work_files::ItemFile`) in the state database: `item_files`, the newest
//! version of each. The only writer of it. Their contents are in the state folder (`work_files::Contents`), and whose
//! folder is whose is asked here too ([`State::attempt_folder`]).

use rusqlite::{OptionalExtension, params};

use super::{StateError, db::State};
use crate::{
    project::identity::{FolderId, ProjectId},
    work::{AttemptId, ItemId, ItemNumber},
    work_files::{AttemptFolder, ContentId, ItemFile, WorkPath},
};

type Result<T> = std::result::Result<T, StateError>;

impl State {
    /// The attempt's project and folder. None when there's no such attempt.
    pub fn attempt_folder(&self, attempt: AttemptId) -> Result<Option<(ProjectId, AttemptFolder)>> {
        let found = self.conn().query_row(
            "SELECT a.project, i.number, a.number FROM attempts a JOIN items i ON i.id = a.item WHERE a.id = ?1",
            params![attempt.0 as i64],
            |row| {
                Ok((
                    ProjectId(row.get::<_, i64>(0)? as u64),
                    AttemptFolder {
                        item: ItemNumber(row.get(1)?),
                        attempt: row.get(2)?,
                    },
                ))
            },
        );
        self.sql(found.optional())
    }

    /// The item it's an attempt at.
    pub fn attempt_item(&self, attempt: AttemptId) -> Result<Option<ItemId>> {
        let found = self.conn().query_row(
            "SELECT item FROM attempts WHERE id = ?1",
            params![attempt.0 as i64],
            |row| row.get::<_, i64>(0),
        );
        Ok(self.sql(found.optional())?.map(|item| ItemId(item as u64)))
    }

    /// The source the attempt's folder is in, or was in last, whether or not it can be reached now.
    pub fn attempt_source(&self, attempt: AttemptId) -> Result<Option<FolderId>> {
        let found = self.conn().query_row(
            "SELECT f.id FROM project_folders f JOIN attempts a ON a.project = f.project WHERE a.id = ?1 \
             AND f.kind = 'source' ORDER BY f.state = 'present' DESC, f.id DESC LIMIT 1",
            params![attempt.0 as i64],
            |row| row.get::<_, i64>(0),
        );
        Ok(self.sql(found.optional())?.map(|id| FolderId(id as u64)))
    }

    /// The number of the last attempt at the same item.
    pub fn last_attempt(&self, attempt: AttemptId) -> Result<u32> {
        self.sql(self.conn().query_row(
            "SELECT ifnull(max(number), 1) FROM attempts WHERE item = (SELECT item FROM attempts WHERE id = ?1)",
            params![attempt.0 as i64],
            |row| row.get(0),
        ))
    }

    /// Whose folder it is in `project`. None when there's no such item or attempt.
    pub fn attempt_in(&self, project: ProjectId, folder: AttemptFolder) -> Result<Option<AttemptId>> {
        let found = self.conn().query_row(
            "SELECT a.id FROM attempts a JOIN items i ON i.id = a.item \
             WHERE i.project = ?1 AND i.number = ?2 AND a.number = ?3",
            params![project.0 as i64, folder.item.0, folder.attempt],
            |row| row.get::<_, i64>(0),
        );
        Ok(self.sql(found.optional())?.map(|id| AttemptId(id as u64)))
    }

    /// The attempts that are worked on, with their projects.
    pub fn live_attempts(&self) -> Result<Vec<(ProjectId, AttemptId)>> {
        let rows = self
            .conn()
            .prepare("SELECT project, id FROM attempts WHERE ended_at IS NULL ORDER BY id")
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| {
                        Ok((
                            ProjectId(row.get::<_, i64>(0)? as u64),
                            AttemptId(row.get::<_, i64>(1)? as u64),
                        ))
                    })
                    .and_then(Iterator::collect)
            });
        self.sql(rows)
    }

    /// The ones at `item`.
    pub fn live_attempts_at(&self, item: ItemId) -> Result<Vec<AttemptId>> {
        let rows = self
            .conn()
            .prepare("SELECT id FROM attempts WHERE item = ?1 AND ended_at IS NULL ORDER BY id")
            .and_then(|mut statement| {
                statement
                    .query_map(params![item.0 as i64], |row| {
                        Ok(AttemptId(row.get::<_, i64>(0)? as u64))
                    })
                    .and_then(Iterator::collect)
            });
        self.sql(rows)
    }

    /// The attempt's files that aren't documents, by their paths, removed ones too.
    pub fn item_files(&self, attempt: AttemptId) -> Result<Vec<ItemFile>> {
        type Row = (String, String, i64, i64, Option<i64>);
        let rows: Vec<Row> = self.sql(
            self.conn()
                .prepare("SELECT path, content, size, at, removed_at FROM item_files WHERE attempt = ?1 ORDER BY path")
                .and_then(|mut statement| {
                    statement
                        .query_map(params![attempt.0 as i64], |row| row.try_into())
                        .and_then(Iterator::collect)
                }),
        )?;
        rows.into_iter()
            .map(|(path, content, size, at, removed_at)| {
                Ok(ItemFile {
                    content: self.content(content)?,
                    path: self.work_path(path)?,
                    size: size as u64,
                    at: at as u64,
                    removed_at: removed_at.map(|at| at as u64),
                })
            })
            .collect()
    }

    /// Keeps the newest version of a file, whose content is in the state folder already. The content it had, when no other
    /// file has that: it can go.
    pub fn keep_item_file(
        &self,
        attempt: AttemptId,
        path: &WorkPath,
        content: &ContentId,
        size: u64,
        at: u64,
    ) -> Result<Option<ContentId>> {
        self.whole(|| {
            let had = self.conn().query_row(
                "SELECT content FROM item_files WHERE attempt = ?1 AND path = ?2",
                params![attempt.0 as i64, path.as_str()],
                |row| row.get::<_, String>(0),
            );
            let had = self.sql(had.optional())?;
            self.sql(self.conn().execute(
                "INSERT INTO item_files (item, project, attempt, path, content, size, at) \
                 SELECT item, project, id, ?2, ?3, ?4, ?5 FROM attempts WHERE id = ?1 \
                 ON CONFLICT (attempt, path) DO UPDATE SET content = excluded.content, size = excluded.size, \
                 at = excluded.at, removed_at = NULL",
                params![
                    attempt.0 as i64,
                    path.as_str(),
                    content.as_str(),
                    size as i64,
                    at as i64
                ],
            ))?;
            let Some(had) = had else { return Ok(None) };
            let still = self.sql(self.conn().query_row(
                "SELECT EXISTS (SELECT 1 FROM item_files WHERE content = ?1)",
                params![had],
                |row| row.get::<_, bool>(0),
            ))?;
            match still {
                true => Ok(None),
                false => self.content(had).map(Some),
            }
        })
    }

    /// The file is gone, from a folder that's there.
    pub fn item_file_gone(&self, attempt: AttemptId, path: &WorkPath, at: u64) -> Result<()> {
        self.sql(self.conn().execute(
            "UPDATE item_files SET removed_at = ?3 WHERE attempt = ?1 AND path = ?2 AND removed_at IS NULL",
            params![attempt.0 as i64, path.as_str(), at as i64],
        ))
        .map(drop)
    }

    fn content(&self, name: String) -> Result<ContentId> {
        ContentId::kept(name)
            .ok_or_else(|| self.corrupt("a work file's content has another name than Piton gives".into()))
    }
}
