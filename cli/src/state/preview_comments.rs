//! The user's comments on previews (`preview_comments`, `crate::previews::comments`), and each preview's count of
//! changes to them (`previews.changes`), which tells the apps to read them again.

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, Transaction, params};

use super::{StateError, db::State, sqlite};
use crate::{
    previews::{
        PreviewId, RevisionNumber, RevisionRef,
        comments::{Addressed, Comment, CommentKey, CommentNumber, CommentRef, CommentState, DRAFT_LIMIT, NewComment},
    },
    session::SessionKey,
};

/// What became of adding a comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Added {
    /// It's kept, now or by an earlier add with the same key.
    Kept(CommentNumber),
    /// The preview has as many drafts as it takes.
    Full,
}

/// A preview, for sending its comments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentedPreview {
    pub session: SessionKey,
    pub title: String,
    pub changes: u64,
}

const COLUMNS: &str = "number, revision, variant, size, target, text, at, sent_at, answered_in, answer, key";

/// A row, before its JSON is read.
struct Row {
    preview: PreviewId,
    number: CommentNumber,
    revision: RevisionNumber,
    variant: usize,
    size: String,
    target: String,
    text: String,
    at: u64,
    sent_at: Option<u64>,
    answer: Option<(RevisionNumber, String)>,
    key: String,
}

impl Row {
    fn read(preview: PreviewId, row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        let answered_in: Option<RevisionNumber> = row.get("answered_in")?;
        let answer: Option<String> = row.get("answer")?;
        Ok(Row {
            preview,
            number: row.get("number")?,
            revision: row.get("revision")?,
            variant: row.get::<_, i64>("variant")? as usize,
            size: row.get("size")?,
            target: row.get("target")?,
            text: row.get("text")?,
            at: row.get::<_, i64>("at")? as u64,
            sent_at: row.get::<_, Option<i64>>("sent_at")?.map(|at| at as u64),
            answer: answered_in.zip(answer),
            key: row.get("key")?,
        })
    }

    fn comment(self) -> serde_json::Result<Comment> {
        Ok(Comment {
            number: self.number,
            revision: self.revision,
            variant: self.variant,
            size: serde_json::from_str(&self.size)?,
            target: serde_json::from_str(&self.target)?,
            text: self.text,
            at: self.at,
            state: match (self.sent_at, self.answer) {
                (None, _) => CommentState::Draft,
                (Some(at), None) => CommentState::Sent { at },
                (Some(at), Some((revision, text))) => CommentState::Answered { at, revision, text },
            },
        })
    }
}

/// `preview`'s comments changed: every app reads them again.
fn changed(tx: &Transaction<'_>, preview: PreviewId) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE previews SET changes = changes + 1 WHERE id = ?1",
        params![preview as i64],
    )
    .map(drop)
}

impl State {
    /// Adds a draft, made at `now` (Unix ms).
    pub fn add_comment(&self, comment: &NewComment, now: u64) -> Result<Added, StateError> {
        let encoded = |json: serde_json::Result<String>| json.map_err(|e| self.preview_error(e.to_string()));
        let size = encoded(serde_json::to_string(&comment.size))?;
        let target = encoded(serde_json::to_string(&comment.target))?;
        let preview = comment.on.preview as i64;
        self.in_transaction(|tx| {
            let kept: Option<CommentNumber> = tx
                .query_row(
                    "SELECT number FROM preview_comments WHERE preview = ?1 AND key = ?2",
                    params![preview, comment.key.as_str()],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(number) = kept {
                return Ok(Added::Kept(number));
            }
            let (number, drafts): (CommentNumber, i64) = tx.query_row(
                "SELECT COALESCE(MAX(number), 0) + 1, COUNT(*) FILTER (WHERE sent_at IS NULL) \
                 FROM preview_comments WHERE preview = ?1",
                params![preview],
                |row| row.try_into(),
            )?;
            if drafts >= DRAFT_LIMIT as i64 {
                return Ok(Added::Full);
            }
            tx.execute(
                "INSERT INTO preview_comments (preview, number, key, revision, variant, size, target, text, at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    preview,
                    number,
                    comment.key.as_str(),
                    comment.on.revision,
                    comment.variant as i64,
                    size,
                    target,
                    comment.text,
                    now as i64
                ],
            )?;
            changed(tx, comment.on.preview)?;
            Ok(Added::Kept(number))
        })
    }

    /// Whether `of` was a draft, which has `text` now.
    pub fn edit_comment(&self, of: CommentRef, text: &str) -> Result<bool, StateError> {
        self.in_transaction(|tx| {
            let edited = tx.execute(
                "UPDATE preview_comments SET text = ?3 WHERE preview = ?1 AND number = ?2 AND sent_at IS NULL",
                params![of.preview as i64, of.number, text],
            )?;
            if edited > 0 {
                changed(tx, of.preview)?;
            }
            Ok(edited > 0)
        })
    }

    /// Removes a draft: the revision it was on and its key, which its picture is under. None when it isn't a draft.
    pub fn delete_comment(&self, of: CommentRef) -> Result<Option<(RevisionRef, CommentKey)>, StateError> {
        self.in_transaction(|tx| {
            let deleted: Option<(RevisionNumber, String)> = tx
                .query_row(
                    "DELETE FROM preview_comments WHERE preview = ?1 AND number = ?2 AND sent_at IS NULL \
                     RETURNING revision, key",
                    params![of.preview as i64, of.number],
                    |row| row.try_into(),
                )
                .optional()?;
            if deleted.is_some() {
                changed(tx, of.preview)?;
            }
            Ok(deleted.and_then(|(revision, key)| {
                let on = RevisionRef {
                    preview: of.preview,
                    revision,
                };
                Some((on, CommentKey::parse(&key)?))
            }))
        })
    }

    /// The preview comments are sent from; none when it isn't kept.
    pub fn commented_preview(&self, preview: PreviewId) -> Result<Option<CommentedPreview>, StateError> {
        self.conn()
            .query_row(
                "SELECT session, title, changes FROM previews WHERE id = ?1",
                params![preview as i64],
                |row| {
                    Ok(CommentedPreview {
                        session: row.get::<_, i64>(0)? as SessionKey,
                        title: row.get(1)?,
                        changes: row.get::<_, i64>(2)? as u64,
                    })
                },
            )
            .optional()
            .map_err(|source| sqlite(self.path(), source))
    }

    /// `preview`'s drafts by number, each with the key its picture is under.
    pub fn comment_drafts(&self, preview: PreviewId) -> Result<Vec<(Comment, CommentKey)>, StateError> {
        self.rows(
            &format!("SELECT {COLUMNS} FROM preview_comments WHERE preview = ?1 AND sent_at IS NULL ORDER BY number"),
            params![preview as i64],
            |row| Row::read(preview, row),
        )?
        .into_iter()
        .filter_map(|row| {
            let key = CommentKey::parse(&row.key)?;
            Some(self.comment(row).map(|comment| (comment, key)))
        })
        .collect()
    }

    /// `sent` went with the message `send` at `now` (Unix ms). One whose text changed meanwhile is still a draft: the
    /// agent doesn't have it as it is.
    pub fn mark_comments_sent(
        &self,
        preview: PreviewId,
        send: &str,
        sent: &[Comment],
        now: u64,
    ) -> Result<(), StateError> {
        self.in_transaction(|tx| {
            for comment in sent {
                tx.execute(
                    "UPDATE preview_comments SET sent_at = ?4, sent_with = ?5 \
                     WHERE preview = ?1 AND number = ?2 AND text = ?3 AND sent_at IS NULL",
                    params![preview as i64, comment.number, comment.text, now as i64, send],
                )?;
            }
            changed(tx, preview)
        })
    }

    /// The messages `sends` never reached their agent: their comments are drafts again. Whether there were any.
    pub fn give_comments_back(&self, sends: &[String]) -> Result<bool, StateError> {
        self.in_transaction(|tx| {
            let mut given = false;
            for send in sends {
                let preview: Option<i64> = tx
                    .query_row(
                        "SELECT preview FROM preview_comments WHERE sent_with = ?1 LIMIT 1",
                        params![send],
                        |row| row.get(0),
                    )
                    .optional()?;
                let Some(preview) = preview else { continue };
                tx.execute(
                    "UPDATE preview_comments SET sent_at = NULL, sent_with = NULL, answered_in = NULL, answer = NULL \
                     WHERE sent_with = ?1",
                    params![send],
                )?;
                changed(tx, preview as PreviewId)?;
                given = true;
            }
            Ok(given)
        })
    }

    /// The numbers of the comments on `session`'s preview of `title` that its agent has.
    pub fn sent_comments(&self, session: SessionKey, title: &str) -> Result<Vec<CommentNumber>, StateError> {
        self.rows(
            "SELECT number FROM preview_comments WHERE sent_at IS NOT NULL AND preview = \
             (SELECT id FROM previews WHERE session = ?1 AND title = ?2) ORDER BY number",
            params![session as i64, title],
            |row| row.get(0),
        )
    }

    /// The agent said what it did about comments, showing `shown`. A later answer replaces an earlier one.
    pub fn answer_comments(&self, shown: RevisionRef, answers: &[Addressed]) -> Result<(), StateError> {
        if answers.is_empty() {
            return Ok(());
        }
        self.in_transaction(|tx| {
            for answer in answers {
                tx.execute(
                    "UPDATE preview_comments SET answered_in = ?3, answer = ?4 \
                     WHERE preview = ?1 AND number = ?2 AND sent_at IS NOT NULL",
                    params![shown.preview as i64, answer.comment, shown.revision, answer.did],
                )?;
            }
            changed(tx, shown.preview)
        })
    }

    /// The comments on `session`'s previews, by preview and in the order they were made.
    pub(super) fn comments(&self, session: SessionKey) -> Result<BTreeMap<PreviewId, Vec<Comment>>, StateError> {
        let rows = self.rows(
            &format!(
                "SELECT preview, {COLUMNS} FROM preview_comments \
                 WHERE preview IN (SELECT id FROM previews WHERE session = ?1) ORDER BY preview, number"
            ),
            params![session as i64],
            |row| Row::read(row.get::<_, i64>("preview")? as PreviewId, row),
        )?;
        let mut comments: BTreeMap<PreviewId, Vec<Comment>> = BTreeMap::new();
        for row in rows {
            let preview = row.preview;
            comments.entry(preview).or_default().push(self.comment(row)?);
        }
        Ok(comments)
    }

    fn comment(&self, row: Row) -> Result<Comment, StateError> {
        row.comment()
            .map_err(|e| self.preview_error(format!("a preview's comment: {e}")))
    }

    fn rows<T>(
        &self,
        query: &str,
        params: impl rusqlite::Params,
        read: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>, StateError> {
        self.conn()
            .prepare(query)
            .and_then(|mut s| s.query_map(params, read).and_then(Iterator::collect))
            .map_err(|source| sqlite(self.path(), source))
    }

    fn in_transaction<T>(&self, work: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<T>) -> Result<T, StateError> {
        let run = || {
            let tx = self.conn().unchecked_transaction()?;
            let done = work(&tx)?;
            tx.commit()?;
            Ok(done)
        };
        run().map_err(|source| sqlite(self.path(), source))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        previews::{
            Content, Folder, Variant,
            comments::{SizeName, ViewSize},
        },
        state::sessions::tests::put_in,
        target::Target,
    };

    /// A database with two sessions of one project, 7 and 9.
    fn state() -> (tempfile::TempDir, State) {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        for key in [7, 9] {
            put_in(&state, "/p/app", key);
        }
        (dir, state)
    }

    fn shown(state: &State, session: SessionKey) -> RevisionRef {
        titled(state, session, "Settings")
    }

    fn titled(state: &State, session: SessionKey, title: &str) -> RevisionRef {
        let variants = [Variant {
            name: "A".into(),
            content: Content::Page,
        }];
        let folder = Folder::kept("a1".into()).unwrap();
        state
            .add_preview_revision(session, title, &variants, &folder, 1)
            .unwrap()
            .unwrap()
    }

    fn new(on: RevisionRef, key: &str, text: &str) -> NewComment {
        NewComment {
            on,
            variant: 0,
            key: CommentKey::parse(key).unwrap(),
            size: ViewSize {
                name: SizeName::Wide,
                width: 1440.0,
                height: 900.0,
            },
            target: Target::Position {
                on: crate::target::Surface::Page,
                x: 1.0,
                y: 2.0,
            },
            text: text.into(),
            picture: Vec::new(),
        }
    }

    fn states(state: &State, session: SessionKey) -> Vec<(CommentNumber, CommentState)> {
        let previews = state.previews(session).unwrap();
        previews[0]
            .comments
            .iter()
            .map(|c| (c.number, c.state.clone()))
            .collect()
    }

    fn drafts(state: &State, preview: PreviewId) -> Vec<Comment> {
        state
            .comment_drafts(preview)
            .unwrap()
            .into_iter()
            .map(|(comment, _)| comment)
            .collect()
    }

    #[test]
    fn a_comment_added_twice_is_one_and_its_number_stays() {
        let (_dir, state) = state();
        let on = shown(&state, 7);
        assert_eq!(state.add_comment(&new(on, "a", "One"), 5).unwrap(), Added::Kept(1));
        assert_eq!(state.add_comment(&new(on, "b", "Two"), 6).unwrap(), Added::Kept(2));
        assert_eq!(state.add_comment(&new(on, "a", "One"), 7).unwrap(), Added::Kept(1));
        let first = CommentRef {
            preview: on.preview,
            number: 1,
        };
        assert!(state.edit_comment(first, "Uno").unwrap());
        let (at, key) = state.delete_comment(first).unwrap().unwrap();
        assert_eq!((at, key.as_str()), (on, "a"));
        assert_eq!(state.delete_comment(first).unwrap(), None);
        assert_eq!(states(&state, 7), [(2, CommentState::Draft)]);
        assert_eq!(state.add_comment(&new(on, "c", "Three"), 8).unwrap(), Added::Kept(3));
    }

    #[test]
    fn a_preview_takes_so_many_drafts() {
        let (_dir, state) = state();
        let on = shown(&state, 7);
        for n in 0..DRAFT_LIMIT {
            state.add_comment(&new(on, &format!("k{n}"), "x"), 1).unwrap();
        }
        assert_eq!(state.add_comment(&new(on, "more", "x"), 1).unwrap(), Added::Full);
        state
            .mark_comments_sent(on.preview, "comments:1:1", &drafts(&state, on.preview), 2)
            .unwrap();
        assert_eq!(
            state.add_comment(&new(on, "more", "x"), 3).unwrap(),
            Added::Kept(DRAFT_LIMIT as u32 + 1)
        );
    }

    /// Sent, a comment is the agent's: it can't change, until its message turns out not to have reached the agent.
    #[test]
    fn a_sent_comment_is_answered_or_given_back() {
        let (_dir, state) = state();
        let on = shown(&state, 7);
        for key in ["a", "b", "c"] {
            state.add_comment(&new(on, key, key), 1).unwrap();
        }
        let mut sent = drafts(&state, on.preview);
        // Edited after the message was written.
        let third = CommentRef {
            preview: on.preview,
            number: 3,
        };
        state.edit_comment(third, "other").unwrap();
        state.mark_comments_sent(on.preview, "s1", &sent, 9).unwrap();
        let at = CommentState::Sent { at: 9 };
        assert_eq!(
            states(&state, 7),
            [(1, at.clone()), (2, at.clone()), (3, CommentState::Draft)]
        );
        assert_eq!(state.sent_comments(7, "Settings").unwrap(), [1, 2]);
        assert!(state.sent_comments(7, "Login").unwrap().is_empty());
        let first = CommentRef {
            preview: on.preview,
            number: 1,
        };
        assert!(!state.edit_comment(first, "late").unwrap());
        assert_eq!(state.delete_comment(first).unwrap(), None);

        sent = drafts(&state, on.preview);
        state.mark_comments_sent(on.preview, "s2", &sent, 10).unwrap();
        let next = shown(&state, 7);
        let did = |comment, did: &str| Addressed {
            comment,
            did: did.into(),
        };
        state
            .answer_comments(next, &[did(1, "Made it bigger"), did(3, "Kept")])
            .unwrap();
        let answered = |at, text: &str| CommentState::Answered {
            at,
            revision: 2,
            text: text.into(),
        };
        assert_eq!(
            states(&state, 7),
            [
                (1, answered(9, "Made it bigger")),
                (2, at.clone()),
                (3, answered(10, "Kept"))
            ]
        );
        assert!(state.give_comments_back(&["s2".into(), "unknown".into()]).unwrap());
        assert_eq!(states(&state, 7)[2], (3, CommentState::Draft));
        assert_eq!(states(&state, 7)[1], (2, at));
        assert!(!state.give_comments_back(&["s2".into()]).unwrap());
    }

    /// Every change is news to the apps, a deletion too.
    #[test]
    fn each_change_is_counted() {
        let (_dir, state) = state();
        let on = shown(&state, 7);
        let changes = || state.preview_marks().unwrap()[&7].changes;
        let of = CommentRef {
            preview: on.preview,
            number: 1,
        };
        assert_eq!(changes(), 0);
        state.add_comment(&new(on, "a", "x"), 1).unwrap();
        state.edit_comment(of, "y").unwrap();
        assert_eq!(changes(), 2);
        state.delete_comment(of).unwrap();
        state.edit_comment(of, "z").unwrap();
        assert_eq!(changes(), 3);
        assert_eq!(
            state.commented_preview(on.preview).unwrap().unwrap(),
            CommentedPreview {
                session: 7,
                title: "Settings".into(),
                changes: 3
            }
        );
    }

    /// The session a chat goes on in already showed something under the same title: both stay what and whose they were.
    #[test]
    fn a_title_the_next_session_has_keeps_both_previews_apart() {
        let (_dir, state) = state();
        let (old, other, new_one) = (shown(&state, 7), titled(&state, 7, "Login"), shown(&state, 9));
        for (on, text) in [(old, "old"), (other, "other"), (new_one, "new")] {
            state.add_comment(&new(on, "a", text), 1).unwrap();
        }
        let of = |session| -> Vec<(PreviewId, String, Vec<String>)> {
            let previews = state.previews(session).unwrap().into_iter();
            previews
                .map(|p| (p.id, p.title, p.comments.into_iter().map(|c| c.text).collect()))
                .collect()
        };
        let kept = |on: RevisionRef, title: &str, text: &str| (on.preview, title.to_string(), vec![text.to_string()]);
        state.move_previews(7, 9).unwrap();
        assert_eq!(of(7), [kept(old, "Settings", "old")]);
        assert_eq!(of(9), [kept(other, "Login", "other"), kept(new_one, "Settings", "new")]);
    }

    /// A session is saved again all the time, whatever it showed.
    #[test]
    fn a_session_saved_again_keeps_its_previews_and_comments() {
        let (_dir, state) = state();
        let on = shown(&state, 7);
        state.add_comment(&new(on, "a", "x"), 1).unwrap();
        let before = state.previews(7).unwrap();
        put_in(&state, "/p/app", 7);
        assert_eq!(state.previews(7).unwrap(), before);
    }

    #[test]
    fn comments_move_and_go_with_their_preview() {
        let (_dir, state) = state();
        let on = shown(&state, 7);
        state.add_comment(&new(on, "a", "x"), 1).unwrap();
        state.move_previews(7, 9).unwrap();
        assert_eq!(states(&state, 9), [(1, CommentState::Draft)]);
        state.delete_session(9).unwrap();
        assert!(drafts(&state, on.preview).is_empty());
        assert_eq!(state.commented_preview(on.preview).unwrap(), None);
    }
}
