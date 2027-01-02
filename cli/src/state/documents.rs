//! The documents of attempts' work folders (`crate::work_files::Document`) in the state database: `documents`,
//! `document_revisions`, `working_copies`, and `document_conflicts`. The only writer of them. Each operation is one
//! transaction.
//!
//! - **A text is a revision before anything is decided about it.** So whatever becomes of it, it's in the history.
//! - **The revision a file has is known** (`working_copies`), so a change is always compared with what it was made from, also
//!   after a crash between saving a merge and writing it back.

use rusqlite::{OptionalExtension, params};

use super::{StateError, db::State};
use crate::{
    project::identity::FolderId,
    work::{AttemptId, Writer, WrittenWith},
    work_files::{
        ConflictId, Document, DocumentConflict, DocumentId, DocumentRevision, Edited, Fit, FoundIn, RevisionBy,
        RevisionNumber, SeenConflict, WorkPath, fit,
    },
};

/// Why an edit isn't taken.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DocumentRefusal {
    #[error("there's no such attempt")]
    UnknownAttempt,
    #[error("{path} has no revision {base}")]
    UnknownRevision { path: WorkPath, base: RevisionNumber },
    #[error("there's no such conflict, or it's settled already")]
    NoConflict,
    #[error("{path} changed since you looked at the two versions: look again")]
    ConflictWentOn {
        path: WorkPath,
        /// What there is to choose between now.
        now: SeenConflict,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum DocumentError {
    #[error(transparent)]
    Refused(#[from] DocumentRefusal),
    #[error(transparent)]
    State(#[from] StateError),
}

type Result<T> = std::result::Result<T, StateError>;

/// Where a text that's joined with the shown one came from.
#[derive(Clone, Copy)]
enum Origin {
    File(FolderId),
    Edit,
}

impl State {
    /// The attempt's documents by their paths, removed ones too. `folder` is the source whose files are asked about.
    pub fn documents(&self, attempt: AttemptId, folder: FolderId) -> Result<Vec<Document>> {
        self.documents_where("d.attempt = ?2", attempt.0, folder)
    }

    /// A document's revisions, the oldest first.
    pub fn document_revisions(&self, document: DocumentId) -> Result<Vec<DocumentRevision>> {
        let rows: Vec<(u32, String, Option<String>, i64)> = self.sql(
            self.conn()
                .prepare(
                    "SELECT number, by, written_with, at FROM document_revisions WHERE document = ?1 ORDER BY number",
                )
                .and_then(|mut statement| {
                    statement
                        .query_map(params![document.0 as i64], |row| row.try_into())
                        .and_then(Iterator::collect)
                }),
        )?;
        rows.into_iter()
            .map(|(number, by, with, at)| {
                let wrong = |what: &str| self.corrupt(format!("document {}, revision {number}: {what}", document.0));
                let with = with
                    .map(|with| serde_json::from_str::<WrittenWith>(&with))
                    .transpose()
                    .map_err(|_| wrong("what it was written with"))?;
                Ok(DocumentRevision {
                    number,
                    by: match (by.as_str(), with) {
                        ("user", None) => RevisionBy::User,
                        ("agent", Some(with)) => RevisionBy::Agent(with),
                        ("folder", None) => RevisionBy::Folder,
                        ("piton", None) => RevisionBy::Piton,
                        _ => return Err(wrong("who wrote it")),
                    },
                    at: at as u64,
                })
            })
            .collect()
    }

    /// The text of one revision. None when there's no such one.
    pub fn document_text(&self, document: DocumentId, revision: RevisionNumber) -> Result<Option<String>> {
        let found = self.conn().query_row(
            "SELECT text FROM document_revisions WHERE document = ?1 AND number = ?2",
            params![document.0 as i64, revision],
            |row| row.get(0),
        );
        self.sql(found.optional())
    }

    /// Takes in what the file at `path` has now.
    pub fn take_in_document(
        &self,
        attempt: AttemptId,
        folder: FolderId,
        path: &WorkPath,
        text: &str,
        at: u64,
    ) -> Result<()> {
        self.whole(|| {
            let Some(doc) = self.document_at(attempt, folder, path)? else {
                if let Some(new) = self.add_document(attempt, path, text, &RevisionBy::Folder, at)? {
                    self.put_copy(new, folder, 1)?;
                }
                return Ok(());
            };
            self.revive(doc.id)?;
            if self.revision_text(doc.id, doc.shown)? == text {
                self.end_folder_conflict(&doc, at)?;
                return match doc.in_folder == Some(doc.shown) {
                    true => Ok(()),
                    false => self.put_copy(doc.id, folder, doc.shown),
                };
            }
            let had = match doc.in_folder {
                Some(had) => Some((had, self.revision_text(doc.id, had)?)),
                None => None,
            };
            let (theirs, base) = match (had, doc.folder_conflict()) {
                // The file is as it was: another text is shown by now, which it's to get, or may fit with by now.
                (Some((had, was)), Some(conflict)) if was == text => (had, conflict.base),
                (Some((_, was)), None) if was == text => return Ok(()),
                (had, conflict) => {
                    let theirs = self.add_revision(doc.id, text, &RevisionBy::Folder, at)?;
                    self.put_copy(doc.id, folder, theirs)?;
                    let base = match conflict {
                        Some(conflict) => conflict.base,
                        None => had.map(|(had, _)| had),
                    };
                    (theirs, base)
                }
            };
            self.join(&doc, base, (theirs, text), Origin::File(folder), at)
                .map(drop)
        })
    }

    /// Takes an edit made in an app or with a tool, whose text was made from the revision `base`: none for a new document.
    pub fn edit_document(
        &self,
        attempt: AttemptId,
        folder: FolderId,
        path: &WorkPath,
        base: Option<RevisionNumber>,
        (text, writer): (&str, &Writer),
        at: u64,
    ) -> std::result::Result<Edited, DocumentError> {
        let by = written_by(writer);
        self.whole(|| {
            let Some(doc) = self.document_at(attempt, folder, path)? else {
                if let Some(base) = base {
                    return Ok(Err(DocumentRefusal::UnknownRevision {
                        path: path.clone(),
                        base,
                    }));
                }
                return Ok(match self.add_document(attempt, path, text, &by, at)? {
                    Some(_) => Ok(Edited::Shown),
                    None => Err(DocumentRefusal::UnknownAttempt),
                });
            };
            if let Some(base) = base
                && self.document_text(doc.id, base)?.is_none()
            {
                return Ok(Err(DocumentRefusal::UnknownRevision {
                    path: path.clone(),
                    base,
                }));
            }
            self.revive(doc.id)?;
            if self.revision_text(doc.id, doc.shown)? == text {
                return Ok(Ok(Edited::Shown));
            }
            let theirs = self.add_revision(doc.id, text, &by, at)?;
            self.join(&doc, base, (theirs, text), Origin::Edit, at).map(Ok)
        })?
        .map_err(DocumentError::from)
    }

    /// The user chose `text` for an open conflict: one of the two, or their own. Whose document it is.
    pub fn settle_document(
        &self,
        seen: SeenConflict,
        (text, writer): (&str, &Writer),
        at: u64,
    ) -> std::result::Result<AttemptId, DocumentError> {
        self.whole(|| {
            let found = self.conn().query_row(
                "SELECT c.document, c.theirs, d.shown, d.attempt, d.path FROM document_conflicts c JOIN documents d ON d.id = c.document \
                 WHERE c.id = ?1 AND c.settled_at IS NULL",
                params![seen.id.0 as i64],
                |row| {
                    Ok((
                        DocumentId(row.get::<_, i64>(0)? as u64),
                        row.get(1)?,
                        row.get(2)?,
                        AttemptId(row.get::<_, i64>(3)? as u64),
                        row.get::<_, String>(4)?,
                    ))
                },
            );
            let Some((document, theirs, shown, attempt, path)) = self.sql(found.optional())? else {
                return Ok(Err(DocumentRefusal::NoConflict));
            };
            if (shown, theirs) != (seen.shown, seen.theirs) {
                let path = self.work_path(path)?;
                let now = SeenConflict {
                    id: seen.id,
                    shown,
                    theirs,
                };
                return Ok(Err(DocumentRefusal::ConflictWentOn { path, now }));
            }
            if self.revision_text(document, theirs)? == text {
                self.show(document, theirs)?;
            } else if self.revision_text(document, shown)? != text {
                let chosen = self.add_revision(document, text, &written_by(writer), at)?;
                self.show(document, chosen)?;
            }
            self.end_conflict(seen.id, at)?;
            self.reconsider_edits(document, at)?;
            Ok(Ok(attempt))
        })?
        .map_err(DocumentError::from)
    }

    /// The document's file was given this revision.
    pub fn gave_document(&self, document: DocumentId, folder: FolderId, revision: RevisionNumber) -> Result<()> {
        self.put_copy(document, folder, revision)
    }

    /// The document's file is gone, from a folder that's there. It's removed, unless it shows something the file never had:
    /// then it's to be written again.
    pub fn document_gone(&self, doc: &Document, folder: FolderId, at: u64) -> Result<()> {
        self.whole(|| match doc.in_folder {
            None => Ok(()),
            Some(had) if had == doc.shown => self.change(
                "UPDATE documents SET removed_at = ?2 WHERE id = ?1 AND removed_at IS NULL",
                params![doc.id.0 as i64, at as i64],
            ),
            Some(_) => {
                self.end_folder_conflict(doc, at)?;
                self.change(
                    "DELETE FROM working_copies WHERE document = ?1 AND folder = ?2",
                    params![doc.id.0 as i64, folder.0 as i64],
                )
            }
        })
    }

    /// The attempt's folder isn't there, with all its files: they're to be written again. A clashing version that only the
    /// file had is still to be settled.
    pub fn folder_gone(&self, attempt: AttemptId, folder: FolderId) -> Result<()> {
        let ids = params![attempt.0 as i64, folder.0 as i64];
        self.whole(|| {
            self.change(
                "DELETE FROM working_copies WHERE folder = ?2 AND document IN (SELECT id FROM documents WHERE attempt = ?1)",
                ids,
            )?;
            self.change(
                "UPDATE document_conflicts SET folder = NULL WHERE folder = ?2 AND settled_at IS NULL \
                 AND document IN (SELECT id FROM documents WHERE attempt = ?1)",
                ids,
            )
        })
    }

    // ───── Inside a transaction ─────

    /// Puts the new revision `theirs`, made from `base`, together with what `doc` shows.
    fn join(
        &self,
        doc: &Document,
        base: Option<RevisionNumber>,
        (theirs, text): (RevisionNumber, &str),
        from: Origin,
        at: u64,
    ) -> Result<Edited> {
        let started = match base {
            Some(base) => self.revision_text(doc.id, base)?,
            None => String::new(),
        };
        let shown = match fit(&started, &self.revision_text(doc.id, doc.shown)?, text) {
            Fit::Shown => None,
            Fit::Theirs => Some(theirs),
            Fit::Merged(both) => Some(self.add_revision(doc.id, &both, &RevisionBy::Piton, at)?),
            Fit::Clash => {
                self.clash(doc, base, theirs, from, at)?;
                return Ok(Edited::Clashes);
            }
        };
        if let Some(shown) = shown {
            self.show(doc.id, shown)?;
        }
        match from {
            Origin::File(_) => self.end_folder_conflict(doc, at)?,
            Origin::Edit => {}
        }
        self.reconsider_edits(doc.id, at)?;
        Ok(Edited::Shown)
    }

    /// Ends each open conflict of an edit that fits with what the document shows by now, and shows both. The file's own
    /// conflict is looked at whenever its file is.
    fn reconsider_edits(&self, document: DocumentId, at: u64) -> Result<()> {
        'again: loop {
            let shown: RevisionNumber = self.sql(self.conn().query_row(
                "SELECT shown FROM documents WHERE id = ?1",
                params![document.0 as i64],
                |row| row.get(0),
            ))?;
            let shown = self.revision_text(document, shown)?;
            for conflict in self.open_conflicts(document)? {
                match conflict.found {
                    FoundIn::Folder => continue,
                    FoundIn::Edit => {}
                }
                let base = match conflict.base {
                    Some(base) => self.revision_text(document, base)?,
                    None => String::new(),
                };
                match fit(&base, &shown, &self.revision_text(document, conflict.theirs)?) {
                    Fit::Clash => continue,
                    Fit::Shown => {}
                    Fit::Theirs => self.show(document, conflict.theirs)?,
                    Fit::Merged(both) => {
                        let both = self.add_revision(document, &both, &RevisionBy::Piton, at)?;
                        self.show(document, both)?;
                    }
                }
                self.end_conflict(conflict.id, at)?;
                continue 'again;
            }
            return Ok(());
        }
    }

    fn clash(
        &self,
        doc: &Document,
        base: Option<RevisionNumber>,
        theirs: RevisionNumber,
        from: Origin,
        at: u64,
    ) -> Result<()> {
        let folder = match (from, doc.folder_conflict()) {
            // The file's side went on.
            (Origin::File(_), Some(open)) => {
                return self.change(
                    "UPDATE document_conflicts SET theirs = ?2 WHERE id = ?1",
                    params![open.id.0 as i64, theirs],
                );
            }
            (Origin::File(folder), None) => Some(folder.0 as i64),
            (Origin::Edit, _) => None,
        };
        self.change(
            "INSERT INTO document_conflicts (document, project, base, theirs, folder, found_at) \
             SELECT id, project, ?2, ?3, ?4, ?5 FROM documents WHERE id = ?1",
            params![doc.id.0 as i64, base, theirs, folder, at as i64],
        )
    }

    /// A new document with its first revision. None when there's no such attempt.
    fn add_document(
        &self,
        attempt: AttemptId,
        path: &WorkPath,
        text: &str,
        by: &RevisionBy,
        at: u64,
    ) -> Result<Option<DocumentId>> {
        let added = self.sql(self.conn().execute(
            "INSERT INTO documents (item, project, attempt, path, shown) \
             SELECT item, project, id, ?2, 1 FROM attempts WHERE id = ?1",
            params![attempt.0 as i64, path.as_str()],
        ))?;
        if added == 0 {
            return Ok(None);
        }
        let document = DocumentId(self.conn().last_insert_rowid() as u64);
        self.add_revision(document, text, by, at)?;
        Ok(Some(document))
    }

    fn add_revision(&self, document: DocumentId, text: &str, by: &RevisionBy, at: u64) -> Result<RevisionNumber> {
        let (by, with) = match by {
            RevisionBy::User => ("user", None),
            RevisionBy::Agent(with) => ("agent", Some(with)),
            RevisionBy::Folder => ("folder", None),
            RevisionBy::Piton => ("piton", None),
        };
        let with = with
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| self.corrupt(e.to_string()))?;
        self.sql(self.conn().query_row(
            "INSERT INTO document_revisions (document, number, text, by, written_with, at) \
             SELECT ?1, ifnull(max(number), 0) + 1, ?2, ?3, ?4, ?5 FROM document_revisions WHERE document = ?1 \
             RETURNING number",
            params![document.0 as i64, text, by, with, at as i64],
            |row| row.get(0),
        ))
    }

    fn revision_text(&self, document: DocumentId, revision: RevisionNumber) -> Result<String> {
        self.document_text(document, revision)?
            .ok_or_else(|| self.corrupt(format!("document {} has no revision {revision}", document.0)))
    }

    fn show(&self, document: DocumentId, revision: RevisionNumber) -> Result<()> {
        self.change(
            "UPDATE documents SET shown = ?2 WHERE id = ?1",
            params![document.0 as i64, revision],
        )
    }

    fn revive(&self, document: DocumentId) -> Result<()> {
        self.change(
            "UPDATE documents SET removed_at = NULL WHERE id = ?1 AND removed_at IS NOT NULL",
            params![document.0 as i64],
        )
    }

    fn end_folder_conflict(&self, doc: &Document, at: u64) -> Result<()> {
        match doc.folder_conflict() {
            Some(conflict) => self.end_conflict(conflict.id, at),
            None => Ok(()),
        }
    }

    fn end_conflict(&self, conflict: ConflictId, at: u64) -> Result<()> {
        self.change(
            "UPDATE document_conflicts SET settled_at = ?2 WHERE id = ?1",
            params![conflict.0 as i64, at as i64],
        )
    }

    fn put_copy(&self, document: DocumentId, folder: FolderId, revision: RevisionNumber) -> Result<()> {
        self.change(
            "INSERT INTO working_copies (folder, document, project, revision) SELECT ?2, id, project, ?3 FROM documents \
             WHERE id = ?1 ON CONFLICT (folder, document) DO UPDATE SET revision = excluded.revision",
            params![document.0 as i64, folder.0 as i64, revision],
        )
    }

    fn change(&self, statement: &str, values: impl rusqlite::Params) -> Result<()> {
        self.sql(self.conn().execute(statement, values)).map(drop)
    }

    fn document_at(&self, attempt: AttemptId, folder: FolderId, path: &WorkPath) -> Result<Option<Document>> {
        let found = self.conn().query_row(
            "SELECT id FROM documents WHERE attempt = ?1 AND path = ?2",
            params![attempt.0 as i64, path.as_str()],
            |row| row.get::<_, i64>(0),
        );
        match self.sql(found.optional())? {
            Some(id) => Ok(self.documents_where("d.id = ?2", id as u64, folder)?.pop()),
            None => Ok(None),
        }
    }

    fn documents_where(&self, filter: &str, id: u64, folder: FolderId) -> Result<Vec<Document>> {
        type Row = (i64, i64, String, u32, Option<u32>, Option<i64>);
        let rows: Vec<Row> = self.sql(
            self.conn()
                .prepare(&format!(
                    "SELECT d.id, d.attempt, d.path, d.shown, c.revision, d.removed_at FROM documents d \
                     LEFT JOIN working_copies c ON c.document = d.id AND c.folder = ?1 WHERE {filter} ORDER BY d.path"
                ))
                .and_then(|mut statement| {
                    statement
                        .query_map(params![folder.0 as i64, id as i64], |row| row.try_into())
                        .and_then(Iterator::collect)
                }),
        )?;
        rows.into_iter()
            .map(|(id, attempt, path, shown, in_folder, removed_at)| {
                let id = DocumentId(id as u64);
                Ok(Document {
                    id,
                    attempt: AttemptId(attempt as u64),
                    path: self.work_path(path)?,
                    shown,
                    in_folder,
                    conflicts: self.open_conflicts(id)?,
                    removed_at: removed_at.map(|at| at as u64),
                })
            })
            .collect()
    }

    fn open_conflicts(&self, document: DocumentId) -> Result<Vec<DocumentConflict>> {
        self.sql(
            self.conn()
                .prepare_cached(
                    "SELECT id, base, theirs, folder, found_at FROM document_conflicts \
                     WHERE document = ?1 AND settled_at IS NULL ORDER BY id",
                )
                .and_then(|mut statement| {
                    statement
                        .query_map(params![document.0 as i64], |row| {
                            Ok(DocumentConflict {
                                id: ConflictId(row.get::<_, i64>(0)? as u64),
                                base: row.get(1)?,
                                theirs: row.get(2)?,
                                found: match row.get::<_, Option<i64>>(3)? {
                                    Some(_) => FoundIn::Folder,
                                    None => FoundIn::Edit,
                                },
                                found_at: row.get::<_, i64>(4)? as u64,
                            })
                        })
                        .and_then(Iterator::collect)
                }),
        )
    }

    /// A path as it's kept: always one inside the folder.
    pub(super) fn work_path(&self, path: String) -> Result<WorkPath> {
        WorkPath::parse(&path).map_err(|e| self.corrupt(format!("a work file's path: {e}")))
    }
}

fn written_by(writer: &Writer) -> RevisionBy {
    match writer {
        Writer::User => RevisionBy::User,
        Writer::Agent(with) => RevisionBy::Agent(with.clone()),
    }
}
