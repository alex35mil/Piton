//! Previews (`previews`, `preview_revisions`, `crate::previews`): each session's, by title, with its revisions, their
//! variants (JSON), and the folder their pages are in. A preview's project is always its session's: both are read from the
//! session's row, here only.

use std::collections::{BTreeMap, HashSet};

use rusqlite::{OptionalExtension, params};

use super::{StateError, db::State, sqlite};
use crate::{
    previews::{Folder, Preview, PreviewId, PreviewsMark, Revision, RevisionNumber, RevisionRef, Variant},
    session::SessionKey,
};

impl State {
    /// Adds a revision, shown at `now` (Unix ms), to `session`'s preview of `title`: a new preview when it has none. `None`
    /// when there's no such session any more.
    pub fn add_preview_revision(
        &self,
        session: SessionKey,
        title: &str,
        variants: &[Variant],
        folder: &Folder,
        now: u64,
    ) -> Result<Option<RevisionRef>, StateError> {
        let variants = serde_json::to_string(variants).map_err(|e| self.preview_error(e.to_string()))?;
        let add = || -> rusqlite::Result<Option<RevisionRef>> {
            let tx = self.conn().unchecked_transaction()?;
            tx.execute(
                "INSERT OR IGNORE INTO previews (session, project, title) SELECT id, project, ?2 FROM sessions WHERE id = ?1",
                params![session as i64, title],
            )?;
            let preview: Option<i64> = tx
                .query_row(
                    "SELECT id FROM previews WHERE session = ?1 AND title = ?2",
                    params![session as i64, title],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(preview) = preview else {
                return Ok(None);
            };
            let revision: RevisionNumber = tx.query_row(
                "SELECT COALESCE(MAX(number), 0) + 1 FROM preview_revisions WHERE preview = ?1",
                params![preview],
                |row| row.get(0),
            )?;
            tx.execute(
                "INSERT INTO preview_revisions (preview, number, at, variants, folder) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![preview, revision, now as i64, variants, folder.as_str()],
            )?;
            tx.commit()?;
            Ok(Some(RevisionRef {
                preview: preview as PreviewId,
                revision,
            }))
        };
        add().map_err(|source| sqlite(self.path(), source))
    }

    /// `session`'s previews, oldest first.
    pub fn previews(&self, session: SessionKey) -> Result<Vec<Preview>, StateError> {
        type Row = (i64, String, RevisionNumber, RevisionNumber, i64, String);
        let rows: Vec<Row> = self
            .conn()
            .prepare(
                "SELECT p.id, p.title, p.seen, r.number, r.at, r.variants FROM previews p \
                 JOIN preview_revisions r ON r.preview = p.id WHERE p.session = ?1 ORDER BY p.id, r.number",
            )
            .and_then(|mut s| {
                s.query_map(params![session as i64], |row| row.try_into())
                    .and_then(Iterator::collect)
            })
            .map_err(|source| sqlite(self.path(), source))?;
        let mut comments = self.comments(session)?;
        let mut previews: Vec<Preview> = Vec::new();
        for (id, title, seen, number, at, variants) in rows {
            let revision = Revision {
                number,
                at: at as u64,
                variants: serde_json::from_str(&variants)
                    .map_err(|e| self.preview_error(format!("a preview's variants: {e}")))?,
            };
            match previews.last_mut() {
                Some(preview) if preview.id == id as PreviewId => preview.revisions.push(revision),
                Some(_) | None => previews.push(Preview {
                    id: id as PreviewId,
                    title,
                    seen,
                    revisions: vec![revision],
                    comments: comments.remove(&(id as PreviewId)).unwrap_or_default(),
                }),
            }
        }
        Ok(previews)
    }

    /// Where a revision's pages are; `None` for one that isn't kept.
    pub fn preview_folder(&self, of: RevisionRef) -> Result<Option<Folder>, StateError> {
        self.conn()
            .query_row(
                "SELECT folder FROM preview_revisions WHERE preview = ?1 AND number = ?2",
                params![of.preview as i64, of.revision],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map(|folder| folder.and_then(Folder::kept))
            .map_err(|source| sqlite(self.path(), source))
    }

    /// The user opened a revision. Whether that's news: a newer one than they had.
    pub fn see_preview(&self, seen: RevisionRef) -> Result<bool, StateError> {
        self.conn()
            .execute(
                "UPDATE previews SET seen = ?2 WHERE id = ?1 AND seen < ?2",
                params![seen.preview as i64, seen.revision],
            )
            .map(|changed| changed > 0)
            .map_err(|source| sqlite(self.path(), source))
    }

    /// What the list says of every session that has previews.
    pub fn preview_marks(&self) -> Result<BTreeMap<SessionKey, PreviewsMark>, StateError> {
        // Each preview's newest revision, the one shown last at the end.
        let rows: Vec<(i64, i64, RevisionNumber, bool, i64)> = self
            .conn()
            .prepare(
                "SELECT p.session, p.id, r.number, r.number > p.seen, p.changes FROM previews p \
                 JOIN preview_revisions r ON r.preview = p.id \
                 WHERE r.number = (SELECT MAX(number) FROM preview_revisions WHERE preview = p.id) \
                 ORDER BY r.at, r.rowid",
            )
            .and_then(|mut s| s.query_map([], |row| row.try_into()).and_then(Iterator::collect))
            .map_err(|source| sqlite(self.path(), source))?;
        let mut marks: BTreeMap<SessionKey, PreviewsMark> = BTreeMap::new();
        for (session, preview, revision, unseen, changes) in rows {
            let newest = RevisionRef {
                preview: preview as PreviewId,
                revision,
            };
            marks
                .entry(session as SessionKey)
                .and_modify(|mark| {
                    mark.newest = newest;
                    mark.unseen |= unseen;
                    mark.changes += changes as u64;
                })
                .or_insert(PreviewsMark {
                    newest,
                    unseen,
                    changes: changes as u64,
                });
        }
        Ok(marks)
    }

    /// `from`'s previews are `to`'s from now on, and of its project: `to` runs the chat `from` ran. One `to` already has
    /// under the same title stays `from`'s. `to` can be in another project, once the chat's own was moved: an item isn't,
    /// so the preview isn't for it any more.
    pub fn move_previews(&self, from: SessionKey, to: SessionKey) -> Result<(), StateError> {
        self.conn()
            .execute(
                "UPDATE OR IGNORE previews SET session = s.id, project = s.project, \
                 item = CASE WHEN previews.project IS s.project THEN previews.item END \
                 FROM sessions s WHERE previews.session = ?1 AND s.id = ?2",
                params![from as i64, to as i64],
            )
            .map(drop)
            .map_err(|source| sqlite(self.path(), source))
    }

    /// Where the pages of `session`'s previews are.
    pub fn session_preview_folders(&self, session: SessionKey) -> Result<HashSet<Folder>, StateError> {
        self.folders(
            "SELECT folder FROM preview_revisions WHERE preview IN (SELECT id FROM previews WHERE session = ?1)",
            params![session as i64],
        )
    }

    /// Where every kept page is.
    pub fn preview_folders(&self) -> Result<HashSet<Folder>, StateError> {
        self.folders("SELECT folder FROM preview_revisions", params![])
    }

    fn folders(&self, query: &str, params: impl rusqlite::Params) -> Result<HashSet<Folder>, StateError> {
        let names: Vec<String> = self
            .conn()
            .prepare(query)
            .and_then(|mut s| s.query_map(params, |row| row.get(0)).and_then(Iterator::collect))
            .map_err(|source| sqlite(self.path(), source))?;
        Ok(names.into_iter().filter_map(Folder::kept).collect())
    }

    pub(super) fn preview_error(&self, reason: String) -> StateError {
        StateError::Encoding {
            path: self.path().to_path_buf(),
            reason,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        previews::Content,
        project::identity::ProjectId,
        state::sessions::tests::put_in,
        work::{ItemKind, ItemState, Mover, NewItem, Writer, plain_rules},
    };

    /// A database with `sessions`, all of one project.
    fn with_sessions(path: &std::path::Path, sessions: &[SessionKey]) -> State {
        let state = State::open(path).unwrap();
        for key in sessions {
            put_in(&state, "/p/app", *key);
        }
        state
    }

    fn variants(names: &[&str]) -> Vec<Variant> {
        names
            .iter()
            .map(|name| Variant {
                name: (*name).into(),
                content: Content::Page,
            })
            .collect()
    }

    fn folder(name: &str) -> Folder {
        Folder::kept(name.into()).unwrap()
    }

    fn at(preview: PreviewId, revision: RevisionNumber) -> RevisionRef {
        RevisionRef { preview, revision }
    }

    #[test]
    fn a_title_shown_again_is_a_revision() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("piton.db");
        let state = with_sessions(&path, &[7, 8]);
        let add = |session, title, names: &[&str], now| {
            state
                .add_preview_revision(session, title, &variants(names), &folder("a1"), now)
                .unwrap()
                .unwrap()
        };
        let first = add(7, "Settings", &["A", "B"], 1);
        let other = add(7, "Login", &["A"], 2);
        assert_eq!(first.revision, 1);
        assert_ne!(first.preview, other.preview);
        assert_eq!(add(7, "Settings", &["B"], 3), at(first.preview, 2));
        // Another session's is its own.
        assert_eq!(add(8, "Settings", &["A"], 4).revision, 1);
        drop(state);

        let state = State::open(&path).unwrap();
        let previews = state.previews(7).unwrap();
        let titles: Vec<&str> = previews.iter().map(|p| p.title.as_str()).collect();
        assert_eq!(titles, ["Settings", "Login"]);
        assert_eq!(
            previews[0].revisions,
            [
                Revision {
                    number: 1,
                    at: 1,
                    variants: variants(&["A", "B"])
                },
                Revision {
                    number: 2,
                    at: 3,
                    variants: variants(&["B"])
                }
            ]
        );
        assert_eq!(state.preview_folder(at(first.preview, 2)).unwrap(), Some(folder("a1")));
        assert_eq!(state.preview_folder(at(first.preview, 3)).unwrap(), None);
    }

    #[test]
    fn the_mark_goes_once_every_newest_revision_was_opened() {
        let dir = tempfile::tempdir().unwrap();
        let state = with_sessions(&dir.path().join("piton.db"), &[7]);
        let add = |title, now| {
            state
                .add_preview_revision(7, title, &variants(&["A"]), &folder("a1"), now)
                .unwrap()
                .unwrap()
        };
        assert!(state.preview_marks().unwrap().is_empty());
        let (settings, login) = (add("Settings", 1), add("Login", 2));
        let mark = |newest, unseen| {
            BTreeMap::from([(
                7,
                PreviewsMark {
                    newest,
                    unseen,
                    changes: 0,
                },
            )])
        };
        assert_eq!(state.preview_marks().unwrap(), mark(login, true));
        assert!(state.see_preview(login).unwrap());
        assert!(!state.see_preview(login).unwrap());
        assert_eq!(state.preview_marks().unwrap(), mark(login, true));
        state.see_preview(settings).unwrap();
        assert_eq!(state.preview_marks().unwrap(), mark(login, false));
        let again = add("Settings", 3);
        assert_eq!(state.preview_marks().unwrap(), mark(again, true));
        // An older one opened again changes nothing.
        assert!(!state.see_preview(settings).unwrap());
        assert_eq!(state.preview_marks().unwrap(), mark(again, true));
    }

    #[test]
    fn previews_move_with_a_chat_and_go_with_their_session() {
        let dir = tempfile::tempdir().unwrap();
        let state = with_sessions(&dir.path().join("piton.db"), &[7, 8, 9]);
        let add = |session, title, name| {
            state
                .add_preview_revision(session, title, &variants(&["A"]), &folder(name), 1)
                .unwrap()
                .unwrap()
        };
        add(7, "Settings", "a1");
        add(7, "Settings", "a2");
        add(8, "Login", "b1");
        state.move_previews(7, 9).unwrap();
        assert!(state.previews(7).unwrap().is_empty());
        assert_eq!(state.previews(9).unwrap()[0].revisions.len(), 2);
        assert_eq!(
            state.session_preview_folders(9).unwrap(),
            HashSet::from([folder("a1"), folder("a2")])
        );
        state.delete_session(9).unwrap();
        assert!(state.previews(9).unwrap().is_empty());
        assert_eq!(state.preview_folders().unwrap(), HashSet::from([folder("b1")]));
    }

    /// A preview's project and item, as its row has them.
    fn belongs(state: &State, preview: PreviewId) -> (Option<i64>, Option<i64>) {
        let row = state.conn().query_row(
            "SELECT project, item FROM previews WHERE id = ?1",
            params![preview as i64],
            |row| row.try_into(),
        );
        row.unwrap()
    }

    fn project(state: &State, source: &str) -> ProjectId {
        state.project_at(source.as_ref()).unwrap().unwrap().id
    }

    /// A new item of the project at `source`, by its number in the database.
    fn add_item(state: &State, source: &str) -> i64 {
        let item = NewItem {
            project: project(state, source),
            kind: ItemKind::Task { kind: None },
            title: "Fix login".into(),
            text: String::new(),
            writer: Writer::User,
            state: ItemState::Todo,
            by: Mover::User,
            priority: None,
            parent: None,
            labels: Vec::new(),
        };
        state.add_item(item, &plain_rules(source.as_ref()), 1).unwrap().id.0 as i64
    }

    #[test]
    fn a_preview_is_of_its_sessions_project_also_after_it_moved() {
        let dir = tempfile::tempdir().unwrap();
        // Folders that are there: a project's rules for its items are read from its own.
        let [app, other] = ["app", "other"].map(|name| {
            let source = dir.path().join(name);
            std::fs::create_dir(&source).unwrap();
            source.canonicalize().unwrap().to_string_lossy().into_owned()
        });
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        for (source, key) in [(&app, 7), (&app, 8), (&other, 9)] {
            put_in(&state, source, key);
        }
        state.use_assistant_folder("/assistant".as_ref()).unwrap();
        put_in(&state, "/assistant", 10);
        let add = |session| {
            let added = state.add_preview_revision(session, "Settings", &variants(&["A"]), &folder("a1"), 1);
            added.unwrap().unwrap().preview
        };
        let item = add_item(&state, &app);
        let others = add_item(&state, &other);
        let [app, other] = [app, other].map(|source| project(&state, &source).0 as i64);
        assert_eq!(belongs(&state, add(10)), (None, None));
        let preview = add(7);
        assert_eq!(belongs(&state, preview), (Some(app), None));

        // Its item is one of its project, and stays as long as that does.
        let name = |item: i64| {
            let statement = "UPDATE previews SET item = ?2 WHERE id = ?1";
            state.conn().execute(statement, params![preview as i64, item])
        };
        assert!(name(others).is_err());
        name(item).unwrap();
        state.move_previews(7, 8).unwrap();
        assert_eq!(belongs(&state, preview), (Some(app), Some(item)));
        state.move_previews(8, 9).unwrap();
        assert_eq!(belongs(&state, preview), (Some(other), None));
        assert_eq!(state.previews(9).unwrap()[0].id, preview);
        // To a session that's gone, nothing moves.
        state.move_previews(9, 11).unwrap();
        assert_eq!(state.previews(9).unwrap()[0].id, preview);
    }

    #[test]
    fn nothing_is_kept_of_a_session_or_preview_that_isn_t_there() {
        let dir = tempfile::tempdir().unwrap();
        let state = with_sessions(&dir.path().join("piton.db"), &[7]);
        put_in(&state, "/p/other", 8);
        let other = project(&state, "/p/other").0;
        for orphan in [
            "INSERT INTO previews (session, title) VALUES (99, 'x')".to_string(),
            // Of another project than its session.
            format!("INSERT INTO previews (session, project, title) VALUES (7, {other}, 'x')"),
            "INSERT INTO preview_revisions (preview, number, at, variants, folder) VALUES (99, 1, 1, '[]', 'a1')"
                .into(),
            "INSERT INTO preview_comments (preview, number, key, revision, variant, size, target, text, at) \
             VALUES (99, 1, 'k', 1, 0, '{}', '{}', 'x', 1)"
                .into(),
        ] {
            let refused = state.conn().execute(&orphan, []).unwrap_err().to_string();
            assert!(refused.contains("FOREIGN KEY"), "{orphan}: {refused}");
        }
    }
}
