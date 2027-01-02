//! The changes of the user's work that an app asked for and that were applied, by the app's own key for each: `app_changes`.
//! An app sends a change until it hears back, so one whose answer got lost comes again. Its key says that it's done. The key
//! is kept in the transaction of the change, so there's never one without the other.

use rusqlite::{OptionalExtension, params};

use super::{StateError, db::State};
use crate::work::ItemId;

/// How long a key is kept: an app that couldn't reach the host for a while still finds its own.
const KEPT: u64 = 90 * 24 * 60 * 60 * 1000;

/// An app's own name for one change it makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeKey(String);

impl ChangeKey {
    /// `text` as one: what an app makes up, 8 to 64 letters, digits, and dashes.
    pub fn parse(text: &str) -> Option<Self> {
        let plain = text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        ((8..=64).contains(&text.len()) && plain).then(|| Self(text.to_string()))
    }
}

impl State {
    /// The item that the change `key` was about, when it was applied already.
    pub fn applied(&self, key: &ChangeKey) -> Result<Option<ItemId>, StateError> {
        let found = self
            .conn()
            .query_row("SELECT item FROM app_changes WHERE key = ?1", params![key.0], |row| {
                row.get::<_, i64>(0)
            });
        Ok(self.sql(found.optional())?.map(|item| ItemId(item as u64)))
    }

    /// Runs `change` unless `key` was applied before, and keeps the key with it: both or neither. Answers with the item it
    /// was about. One that's refused keeps no key.
    pub fn once<E: From<StateError>>(
        &self,
        key: &ChangeKey,
        at: u64,
        change: impl FnOnce() -> Result<ItemId, E>,
    ) -> Result<ItemId, E> {
        self.all_or_nothing(|| {
            if let Some(item) = self.applied(key)? {
                return Ok(item);
            }
            let item = change()?;
            let kept = self
                .conn()
                .execute(
                    "INSERT INTO app_changes (key, item, at) VALUES (?1, ?2, ?3)",
                    params![key.0, item.0 as i64, at as i64],
                )
                .and_then(|_| {
                    self.conn().execute(
                        "DELETE FROM app_changes WHERE at < ?1",
                        params![at.saturating_sub(KEPT) as i64],
                    )
                });
            self.sql(kept)?;
            Ok(item)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        project::place::CheckoutPlace,
        work::{CommentAuthor, ItemError, ItemKind, ItemRefusal, ItemState, Mover, NewItem, Writer, plain_rules},
    };

    fn key(text: &str) -> ChangeKey {
        ChangeKey::parse(text).unwrap()
    }

    #[test]
    fn a_key_is_a_short_plain_word() {
        for text in ["8D0A1F5E-4C1B-4B0C-9C55-5B1B6C1F0A11", "abcd1234"] {
            assert!(ChangeKey::parse(text).is_some(), "{text}");
        }
        for text in ["", "short", "with space 1", "ünicode-key", &"x".repeat(65)] {
            assert_eq!(ChangeKey::parse(text), None, "{text}");
        }
    }

    #[test]
    fn a_change_and_its_key_are_kept_together_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("piton.db");
        let state = State::open(&path).unwrap();
        let source = CheckoutPlace::at(dir.path()).unwrap().source().to_path_buf();
        let project = state.project_at(&source).unwrap().unwrap().id;
        let rules = plain_rules(&source);
        let item = state
            .add_item(
                NewItem {
                    project,
                    kind: ItemKind::Epic,
                    title: "A".into(),
                    text: String::new(),
                    writer: Writer::User,
                    state: ItemState::Todo,
                    by: Mover::User,
                    priority: None,
                    parent: None,
                    labels: Vec::new(),
                },
                &rules,
                1,
            )
            .unwrap()
            .id;
        let say = |state: &State, by: &str, at: u64, text: &str| {
            state.once(&key(by), at, || {
                let said = state.add_item_comment(item, CommentAuthor::User, text, &rules, at)?;
                Ok::<_, ItemError>(said.item)
            })
        };
        assert_eq!(say(&state, "change-1", 5, "Hi").unwrap(), item);
        drop(state);

        // Again, after a restart.
        let state = State::open(&path).unwrap();
        assert_eq!(say(&state, "change-1", 6, "Hi").unwrap(), item);
        assert_eq!(state.item_comments(item).unwrap().len(), 1);

        // Refused, it can be tried again.
        let refused = say(&state, "change-2", 7, " ").unwrap_err();
        assert!(matches!(refused, ItemError::Refused(ItemRefusal::EmptyComment)));
        assert_eq!(state.applied(&key("change-2")).unwrap(), None);
        say(&state, "change-2", 8, "Ho").unwrap();
        assert_eq!(state.item_comments(item).unwrap().len(), 2);

        // What was done before a failure is undone with it.
        let failed = state.once(&key("change-3"), 9, || {
            state.add_item_comment(item, CommentAuthor::User, "Lost", &rules, 9)?;
            Err::<ItemId, ItemError>(ItemRefusal::UnknownItem.into())
        });
        assert!(failed.is_err());
        assert_eq!(state.item_comments(item).unwrap().len(), 2);
        assert_eq!(state.applied(&key("change-3")).unwrap(), None);

        // A failure after the key was written undoes both. The key from before the trigger is old enough to go.
        let fails = "CREATE TRIGGER full BEFORE DELETE ON app_changes BEGIN SELECT RAISE (ABORT, 'full'); END";
        state.conn().execute_batch(fails).unwrap();
        let failed = say(&state, "change-5", 5 + KEPT + 1, "Lost too").unwrap_err();
        assert!(matches!(failed, ItemError::State(_)), "{failed}");
        assert_eq!(state.item_comments(item).unwrap().len(), 2);
        assert_eq!(state.applied(&key("change-5")).unwrap(), None);
        state.conn().execute_batch("DROP TRIGGER full").unwrap();

        // Keys go after a while.
        say(&state, "change-4", 5 + KEPT + 1, "Later").unwrap();
        assert_eq!(state.applied(&key("change-1")).unwrap(), None);
        assert!(state.applied(&key("change-2")).unwrap().is_some());
    }
}
