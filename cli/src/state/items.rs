//! The user's work (`crate::work`) in the state database: `items`, `comments`, `labels`, `item_labels`, and
//! `stage_changes`. The only writer of them. Each operation is one transaction: it checks the rules, writes, and answers
//! with what's stored, or refuses and changes nothing. The attempts at an item are `attempts.rs`'s, in the same transaction:
//! an item's state and its attempts change together. So are the blockers of items, `item_blockers.rs`'s: closing one may end
//! what another waits for.
//!
//! An item's number comes from its project's `next_item`, in the transaction that adds the item. Rows are never removed.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

use super::{StateError, db::State, sqlite};
use crate::{
    project::identity::ProjectId,
    sync::Field,
    work::{
        AttemptId, AuthoredText, Beside, Comment, CommentAuthor, CommentId, Edit, Item, ItemChange, ItemError, ItemId,
        ItemKind, ItemNumber, ItemRefusal, ItemRules, ItemState, Mover, Nested, NewItem, Priority, Rank, Revision,
        StateChange, TaskKind, WrittenWith, nests, same_label, title,
    },
};

pub(super) type Result<T> = std::result::Result<T, ItemError>;

impl State {
    /// Adds an item, last in its project's order. Rules of another project's configuration are refused.
    pub fn add_item(&self, new: NewItem, rules: &ItemRules, at: u64) -> Result<Item> {
        self.change_items(|items| {
            self.check_rules(new.project, rules)?;
            items.add(new, rules, at)
        })
    }

    /// Changes one item. Rules of another project's configuration are refused.
    pub fn change_item(&self, item: ItemId, change: ItemChange, rules: &ItemRules, at: u64) -> Result<Item> {
        self.change_items(|items| {
            let was = items.known(item)?;
            self.check_rules(was.project, rules)?;
            items.change(was, change, rules, at)
        })
    }

    /// Whether `rules` are from the configuration of `project`: the one whose source they were read from.
    pub(super) fn check_rules(&self, project: ProjectId, rules: &ItemRules) -> Result<()> {
        if self.project(project)?.is_none() {
            return Err(ItemRefusal::UnknownProject { project }.into());
        }
        match self.source_at(rules.source())? {
            Some((_, theirs)) if theirs == project => Ok(()),
            Some(_) | None => Err(ItemRefusal::AnotherProjectsRules {
                rules: rules.source().to_path_buf(),
            }
            .into()),
        }
    }

    pub fn item(&self, item: ItemId) -> Result<Option<Item>> {
        self.items().item(item)
    }

    /// The item of `project` with this number.
    pub fn item_numbered(&self, project: ProjectId, number: ItemNumber) -> Result<Option<Item>> {
        let items = self.items().items(
            "project = ?1 AND number = ?2",
            params![project.0 as i64, i64::from(number.0)],
        )?;
        Ok(items.into_iter().next())
    }

    /// Every item of `project`, in the user's order.
    pub fn project_items(&self, project: ProjectId) -> Result<Vec<Item>> {
        self.items().items("project = ?1", params![project.0 as i64])
    }

    /// The states `item` had, the oldest first. The stages of its attempts are `State::attempt_stages`'.
    pub fn item_history(&self, item: ItemId) -> Result<Vec<StateChange>> {
        self.items().history(item)
    }

    /// Adds a comment to `item`. Rules of another project's configuration are refused, as for any change of the item.
    pub fn add_item_comment(
        &self,
        item: ItemId,
        author: CommentAuthor,
        text: &str,
        rules: &ItemRules,
        at: u64,
    ) -> Result<Comment> {
        self.change_items(|items| {
            self.check_rules(items.known(item)?.project, rules)?;
            items.add_comment(item, author, text, at)
        })
    }

    /// Changes a comment's words, when whoever does may. Rules of another project's configuration are refused.
    pub fn edit_item_comment(
        &self,
        comment: CommentId,
        edit: Edit,
        revision: Revision,
        rules: &ItemRules,
        at: u64,
    ) -> Result<Comment> {
        self.change_items(|items| {
            let was = items.comment(comment)?;
            self.check_rules(items.known(was.item)?.project, rules)?;
            items.edit_comment(was, edit, revision, at)
        })
    }

    pub fn item_comment(&self, comment: CommentId) -> Result<Comment> {
        self.items().comment(comment)
    }

    /// `item`'s comments, the oldest first.
    pub fn item_comments(&self, item: ItemId) -> Result<Vec<Comment>> {
        self.items().comments("item = ?1", item.0)
    }

    pub(super) fn items(&self) -> Items<'_> {
        Items {
            conn: self.conn(),
            path: self.path(),
        }
    }

    /// Runs `change` whole or not at all, also as a part of something larger (`app_changes.rs`).
    pub(super) fn change_items<T>(&self, change: impl FnOnce(&Items<'_>) -> Result<T>) -> Result<T> {
        self.all_or_nothing(|| change(&self.items()))
    }
}

/// The items' tables and their attempts', on the database's connection.
pub(super) struct Items<'a> {
    pub(super) conn: &'a Connection,
    path: &'a Path,
}

const COLUMNS: &str = "id, project, number, kind, work, title, text, text_written_with, state, priority, rank, parent, \
                       created_at, updated_at, closed_at";

/// An `items` row as stored.
struct ItemRow {
    id: i64,
    project: i64,
    number: i64,
    kind: String,
    work: Option<String>,
    title: String,
    text: String,
    text_written_with: Option<String>,
    state: String,
    priority: Option<i64>,
    rank: String,
    parent: Option<i64>,
    created_at: i64,
    updated_at: i64,
    closed_at: Option<i64>,
}

impl ItemRow {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(ItemRow {
            id: row.get(0)?,
            project: row.get(1)?,
            number: row.get(2)?,
            kind: row.get(3)?,
            work: row.get(4)?,
            title: row.get(5)?,
            text: row.get(6)?,
            text_written_with: row.get(7)?,
            state: row.get(8)?,
            priority: row.get(9)?,
            rank: row.get(10)?,
            parent: row.get(11)?,
            created_at: row.get(12)?,
            updated_at: row.get(13)?,
            closed_at: row.get(14)?,
        })
    }
}

impl Items<'_> {
    pub(super) fn sql<T>(&self, result: rusqlite::Result<T>) -> Result<T> {
        result.map_err(|source| sqlite(self.path, source).into())
    }

    pub(super) fn write(&self, statement: &str, values: impl rusqlite::Params) -> Result<usize> {
        self.sql(self.conn.execute(statement, values))
    }

    pub(super) fn rows<T>(
        &self,
        query: &str,
        values: impl rusqlite::Params,
        read: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        let rows = self
            .conn
            .prepare(query)
            .and_then(|mut statement| statement.query_map(values, read).and_then(Iterator::collect));
        self.sql(rows)
    }

    pub(super) fn corrupt(&self, what: String) -> ItemError {
        let path = self.path.to_path_buf();
        StateError::Encoding { path, reason: what }.into()
    }

    fn encode(&self, with: Option<&WrittenWith>) -> Result<Option<String>> {
        with.map(serde_json::to_string)
            .transpose()
            .map_err(|e| self.corrupt(e.to_string()))
    }

    fn written_with(&self, kept: Option<String>) -> Result<Option<WrittenWith>> {
        kept.map(|kept| serde_json::from_str(&kept))
            .transpose()
            .map_err(|e| self.corrupt(format!("what a text was written with: {e}")))
    }

    // ───── Reading ─────

    fn item(&self, item: ItemId) -> Result<Option<Item>> {
        let items = self.items("id = ?1", params![item.0 as i64])?;
        Ok(items.into_iter().next())
    }

    pub(super) fn known(&self, item: ItemId) -> Result<Item> {
        self.item(item)?.ok_or_else(|| ItemRefusal::UnknownItem.into())
    }

    /// The items `filter` takes, in the user's order.
    fn items(&self, filter: &str, values: &[&dyn rusqlite::ToSql]) -> Result<Vec<Item>> {
        let rows = self.rows(
            &format!("SELECT {COLUMNS} FROM items WHERE {filter} ORDER BY rank, id"),
            values,
            ItemRow::read,
        )?;
        let labels = self.rows(
            &format!(
                "SELECT il.item, l.name FROM item_labels il JOIN labels l ON l.id = il.label \
                 WHERE il.item IN (SELECT id FROM items WHERE {filter}) ORDER BY l.name"
            ),
            values,
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )?;
        let mut of_item = std::collections::HashMap::<i64, Vec<String>>::new();
        for (item, label) in labels {
            of_item.entry(item).or_default().push(label);
        }
        rows.into_iter()
            .map(|row| {
                let labels = of_item.remove(&row.id).unwrap_or_default();
                self.read(row, labels)
            })
            .collect()
    }

    fn read(&self, row: ItemRow, labels: Vec<String>) -> Result<Item> {
        let wrong = |what: &str| self.corrupt(format!("item {}: {what}", row.id));
        let kind = item_kind(&row.kind, row.work.as_deref()).ok_or_else(|| wrong("its kind"))?;
        let state = match (item_state(&row.state), row.closed_at) {
            (Some(state @ (ItemState::Backlog | ItemState::Todo | ItemState::InProgress)), None) => state.entered(0),
            (Some(state @ (ItemState::Done | ItemState::Canceled)), Some(at)) => state.entered(at as u64),
            (Some(_) | None, _) => return Err(wrong("its state")),
        };
        Ok(Item {
            id: ItemId(row.id as u64),
            project: ProjectId(row.project as u64),
            number: ItemNumber(u32::try_from(row.number).map_err(|_| wrong("its number"))?),
            kind,
            state,
            priority: row
                .priority
                .map(|place| u32::try_from(place).map(Priority))
                .transpose()
                .map_err(|_| wrong("its Priority"))?,
            rank: Rank::parse(&row.rank).ok_or_else(|| wrong("its place in the order"))?,
            parent: row.parent.map(|parent| ItemId(parent as u64)),
            title: row.title,
            text: AuthoredText {
                text: row.text,
                written_with: self.written_with(row.text_written_with)?,
            },
            labels,
            created_at: row.created_at as u64,
            updated_at: row.updated_at as u64,
        })
    }

    fn history(&self, item: ItemId) -> Result<Vec<StateChange>> {
        self.rows(
            "SELECT was, became, by, at FROM stage_changes WHERE item = ?1 AND attempt IS NULL ORDER BY id",
            params![item.0 as i64],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            },
        )?
        .into_iter()
        .map(|(was, became, by, at)| {
            let state = |name: &str| {
                item_state(name).ok_or_else(|| self.corrupt(format!("item {}: a state it had: {name:?}", item.0)))
            };
            Ok(StateChange {
                was: was.as_deref().map(state).transpose()?,
                became: state(&became)?,
                by: mover(&by).ok_or_else(|| self.corrupt(format!("item {}: who moved it: {by:?}", item.0)))?,
                at: at as u64,
            })
        })
        .collect()
    }

    // ───── Items ─────

    fn add(&self, new: NewItem, rules: &ItemRules, at: u64) -> Result<Item> {
        let project = new.project.0 as i64;
        let number = self.sql(
            self.conn
                .query_row(
                    "UPDATE projects SET next_item = next_item + 1 WHERE id = ?1 RETURNING next_item - 1",
                    params![project],
                    |row| row.get::<_, i64>(0),
                )
                .optional(),
        )?;
        let number = number.ok_or(ItemRefusal::UnknownProject { project: new.project })?;
        let title = title(&new.title)?;
        let priority = new.priority.map(|place| rules.priority(place)).transpose()?;
        let labels = rules.labels(new.kind, &new.labels)?;
        let last = self.neighbor(new.project, "ORDER BY rank DESC LIMIT 1", params![project])?;
        let rank = last.as_ref().map_or_else(Rank::start, Rank::after);
        let text = AuthoredText::new(new.text, new.writer);
        let (kind, work) = kind_names(new.kind);
        self.write(
            "INSERT INTO items (project, number, kind, work, title, text, text_written_with, state, priority, rank, \
             created_at, updated_at, closed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, ?12)",
            params![
                project,
                number,
                kind,
                work,
                title,
                text.text,
                self.encode(text.written_with.as_ref())?,
                state_name(new.state),
                priority.map(|priority| priority.0),
                rank.as_str(),
                at as i64,
                new.state.entered(at).closed_at().map(|at| at as i64),
            ],
        )?;
        let item = ItemId(self.conn.last_insert_rowid() as u64);
        self.record(item, None, None, state_name(new.state), new.by, at)?;
        if let Some(parent) = new.parent {
            self.put_parent(&self.known(item)?, Some(parent))?;
        }
        for label in labels {
            self.put_label(new.project, item, &label)?;
        }
        self.known(item)
    }

    pub(super) fn change(&self, was: Item, change: ItemChange, rules: &ItemRules, at: u64) -> Result<Item> {
        let item = was.id;
        let row = item.0 as i64;
        match change {
            ItemChange::Title(edit) => {
                let title = title(&edit.over(&was.title)?)?;
                self.write("UPDATE items SET title = ?2 WHERE id = ?1", params![row, title])?;
                if title != was.title {
                    self.edited(item, Field::Title, at)?;
                }
            }
            ItemChange::Text { edit, revision } => {
                let text = was.text.revised(edit.over(&was.text.text)?, revision);
                self.write(
                    "UPDATE items SET text = ?2, text_written_with = ?3 WHERE id = ?1",
                    params![row, text.text, self.encode(text.written_with.as_ref())?],
                )?;
                if text.text != was.text.text {
                    self.edited(item, Field::Text, at)?;
                }
            }
            ItemChange::TaskKind(kind) => match was.kind {
                ItemKind::Task { .. } => {
                    let (_, work) = kind_names(ItemKind::Task { kind: Some(kind) });
                    self.write("UPDATE items SET work = ?2 WHERE id = ?1", params![row, work])?;
                }
                ItemKind::Epic | ItemKind::Review => return Err(ItemRefusal::NotATask.into()),
            },
            ItemChange::State { to, by } => {
                if was.state.state() == to {
                    return Ok(was);
                }
                self.may_move_status(item, at, || {
                    self.end_attempts_for(&was, to, by, at)?;
                    self.put_state(&was, to, by, at)
                })?;
            }
            ItemChange::Priority(place) => {
                let priority = place.map(|place| rules.priority(place)).transpose()?;
                self.write(
                    "UPDATE items SET priority = ?2 WHERE id = ?1",
                    params![row, priority.map(|priority| priority.0)],
                )?;
                if priority != was.priority {
                    self.edited(item, Field::Priority, at)?;
                }
            }
            ItemChange::Parent(parent) => self.put_parent(&was, parent)?,
            ItemChange::AddLabel(name) => {
                let label = rules.label(was.kind, &name)?;
                for other in &label.instead_of {
                    self.drop_label(item, other)?;
                }
                self.put_label(was.project, item, &label.name)?;
            }
            ItemChange::RemoveLabel(name) => self.drop_label(item, &name)?,
            ItemChange::Move(beside) => {
                let rank = self.place(&was, beside)?;
                self.write("UPDATE items SET rank = ?2 WHERE id = ?1", params![row, rank.as_str()])?;
                // Its place says nothing about the item itself.
                return self.known(item);
            }
        }
        self.touch(item, at)?;
        self.known(item)
    }

    pub(super) fn touch(&self, item: ItemId, at: u64) -> Result<()> {
        self.write(
            "UPDATE items SET updated_at = ?2 WHERE id = ?1",
            params![item.0 as i64, at as i64],
        )
        .map(drop)
    }

    /// Moves `was` to the state `to`, with its record. Nothing happens when it's there already. Its attempts have to fit:
    /// a closed one has no live ones.
    pub(super) fn put_state(&self, was: &Item, to: ItemState, by: Mover, at: u64) -> Result<()> {
        let from = was.state.state();
        if from == to {
            return Ok(());
        }
        // From Done to Canceled or back it was closed all along.
        let closed = to.entered(was.state.closed_at().unwrap_or(at)).closed_at();
        self.write(
            "UPDATE items SET state = ?2, closed_at = ?3 WHERE id = ?1",
            params![was.id.0 as i64, state_name(to), closed.map(|at| at as i64)],
        )?;
        self.record(was.id, None, Some(state_name(from)), state_name(to), by, at)?;
        self.touch(was.id, at)?;
        match (was.state.closed_at(), closed) {
            (None, Some(_)) => self.item_moved(was.id, was.project, true),
            (Some(_), None) => self.item_moved(was.id, was.project, false),
            (None, None) | (Some(_), Some(_)) => Ok(()),
        }
    }

    /// Adds to the history: a state of `item`, or a stage of its `attempt`, by their names in the rows.
    pub(super) fn record(
        &self,
        item: ItemId,
        attempt: Option<AttemptId>,
        was: Option<&str>,
        became: &str,
        by: Mover,
        at: u64,
    ) -> Result<()> {
        self.write(
            "INSERT INTO stage_changes (item, attempt, was, became, by, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                item.0 as i64,
                attempt.map(|attempt| attempt.0 as i64),
                was,
                became,
                mover_name(by),
                at as i64
            ],
        )
        .map(drop)
    }

    fn put_parent(&self, child: &Item, parent: Option<ItemId>) -> Result<()> {
        if let Some(parent) = parent {
            if parent == child.id {
                return Err(ItemRefusal::OwnParent.into());
            }
            let parent = self.known(parent)?;
            if parent.project != child.project {
                return Err(ItemRefusal::AnotherProject.into());
            }
            nests(self.nested(child)?, self.nested(&parent)?)?;
            self.takes_subtasks(&parent)?;
        }
        self.write(
            "UPDATE items SET parent = ?2 WHERE id = ?1",
            params![child.id.0 as i64, parent.map(|parent| parent.0 as i64)],
        )
        .map(drop)
    }

    pub(super) fn has_children(&self, item: ItemId) -> Result<bool> {
        self.sql(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM items WHERE parent = ?1)",
            params![item.0 as i64],
            |row| row.get(0),
        ))
    }

    fn nested(&self, item: &Item) -> Result<Nested> {
        Ok(Nested {
            kind: item.kind,
            under: match item.parent {
                Some(parent) => Some(self.known(parent)?.kind),
                None => None,
            },
            has_children: self.has_children(item.id)?,
        })
    }

    // ───── Order ─────

    /// The place beside another item of the same project.
    fn place(&self, moved: &Item, beside: Beside) -> Result<Rank> {
        let other = match beside {
            Beside::Above(other) | Beside::Below(other) => other,
        };
        if other == moved.id {
            return Err(ItemRefusal::BesideItself.into());
        }
        let other = self.known(other)?;
        if other.project != moved.project {
            return Err(ItemRefusal::AnotherProject.into());
        }
        let next = |rest: &str| {
            self.neighbor(
                moved.project,
                rest,
                params![moved.project.0 as i64, other.rank.as_str(), moved.id.0 as i64],
            )
        };
        Ok(match beside {
            Beside::Above(_) => match next("AND rank < ?2 AND id <> ?3 ORDER BY rank DESC LIMIT 1")? {
                Some(above) => Rank::between(&above, &other.rank),
                None => Rank::before(&other.rank),
            },
            Beside::Below(_) => match next("AND rank > ?2 AND id <> ?3 ORDER BY rank LIMIT 1")? {
                Some(below) => Rank::between(&other.rank, &below),
                None => Rank::after(&other.rank),
            },
        })
    }

    /// The place of the item of `project` (`?1`) that `rest` picks.
    fn neighbor(&self, project: ProjectId, rest: &str, values: &[&dyn rusqlite::ToSql]) -> Result<Option<Rank>> {
        let found = self.conn.query_row(
            &format!("SELECT rank FROM items WHERE project = ?1 {rest}"),
            values,
            |row| row.get::<_, String>(0),
        );
        let Some(rank) = self.sql(found.optional())? else {
            return Ok(None);
        };
        let rank = Rank::parse(&rank).ok_or_else(|| self.corrupt(format!("project {project}: a place {rank:?}")))?;
        Ok(Some(rank))
    }

    // ───── Labels ─────

    /// The project's label called `name`, in whatever case.
    fn label(&self, project: ProjectId, name: &str) -> Result<Option<i64>> {
        let labels = self.rows(
            "SELECT id, name FROM labels WHERE project = ?1",
            params![project.0 as i64],
            |row| Ok((row.get(0)?, row.get::<_, String>(1)?)),
        )?;
        Ok(labels
            .into_iter()
            .find_map(|(label, own)| same_label(&own, name).then_some(label)))
    }

    /// Gives `item` the label `name`, which its project has from now on. One it has already keeps its first spelling, since
    /// other items have it too (`ItemRules::shown_labels` spells it for each).
    fn put_label(&self, project: ProjectId, item: ItemId, name: &str) -> Result<()> {
        let label = match self.label(project, name)? {
            Some(label) => label,
            None => {
                self.write(
                    "INSERT INTO labels (project, name) VALUES (?1, ?2)",
                    params![project.0 as i64, name],
                )?;
                self.conn.last_insert_rowid()
            }
        };
        self.write(
            "INSERT OR IGNORE INTO item_labels (item, label, project) VALUES (?1, ?2, ?3)",
            params![item.0 as i64, label, project.0 as i64],
        )
        .map(drop)
    }

    fn drop_label(&self, item: ItemId, name: &str) -> Result<()> {
        let labels = self.rows(
            "SELECT l.id, l.name FROM item_labels il JOIN labels l ON l.id = il.label WHERE il.item = ?1",
            params![item.0 as i64],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )?;
        for (label, _) in labels.iter().filter(|(_, own)| same_label(own, name)) {
            self.write(
                "DELETE FROM item_labels WHERE item = ?1 AND label = ?2",
                params![item.0 as i64, label],
            )?;
        }
        Ok(())
    }

    // ───── Comments ─────

    fn comments(&self, filter: &str, id: u64) -> Result<Vec<Comment>> {
        self.rows(
            &format!(
                "SELECT id, item, author, person, written_with, text, created_at, edited_at FROM comments \
                 WHERE {filter} ORDER BY created_at, id"
            ),
            params![id as i64],
            |row| {
                Ok((
                    (row.get::<_, i64>(0)?, row.get::<_, i64>(1)?),
                    (
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                    ),
                    row.get::<_, String>(5)?,
                    (row.get::<_, i64>(6)?, row.get::<_, Option<i64>>(7)?),
                ))
            },
        )?
        .into_iter()
        .map(|((id, item), (author, person, with), text, (created_at, edited_at))| {
            let author = match (author.as_str(), person, self.written_with(with)?) {
                ("user", None, None) => CommentAuthor::User,
                ("agent", None, Some(with)) => CommentAuthor::Agent(with),
                ("person", Some(name), None) => CommentAuthor::Person { name },
                _ => return Err(self.corrupt(format!("comment {id}: its author"))),
            };
            Ok(Comment {
                id: CommentId(id as u64),
                item: ItemId(item as u64),
                author,
                text,
                created_at: created_at as u64,
                edited_at: edited_at.map(|at| at as u64),
            })
        })
        .collect()
    }

    fn comment(&self, comment: CommentId) -> Result<Comment> {
        let found = self.comments("id = ?1", comment.0)?.into_iter().next();
        found.ok_or_else(|| ItemRefusal::UnknownComment.into())
    }

    fn add_comment(&self, item: ItemId, author: CommentAuthor, text: &str, at: u64) -> Result<Comment> {
        said(text)?;
        let (name, person, with) = author_columns(&author);
        self.write(
            "INSERT INTO comments (item, author, person, written_with, text, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![item.0 as i64, name, person, self.encode(with)?, text, at as i64],
        )?;
        let comment = CommentId(self.conn.last_insert_rowid() as u64);
        self.touch(item, at)?;
        self.comment(comment)
    }

    fn edit_comment(&self, was: Comment, edit: Edit, revision: Revision, at: u64) -> Result<Comment> {
        let comment = was.id;
        let author = was.author.after(revision)?;
        let text = edit.over(&was.text)?;
        said(&text)?;
        let (name, person, with) = author_columns(&author);
        self.write(
            "UPDATE comments SET text = ?2, author = ?3, person = ?4, written_with = ?5, edited_at = ?6 WHERE id = ?1",
            params![comment.0 as i64, text, name, person, self.encode(with)?, at as i64],
        )?;
        self.touch(was.item, at)?;
        self.comment(comment)
    }
}

fn said(comment: &str) -> std::result::Result<(), ItemRefusal> {
    match comment.trim().is_empty() {
        true => Err(ItemRefusal::EmptyComment),
        false => Ok(()),
    }
}

// ───── Names in the rows ─────

/// The `author`, `person`, and `written_with` columns.
fn author_columns(author: &CommentAuthor) -> (&'static str, Option<&str>, Option<&WrittenWith>) {
    match author {
        CommentAuthor::User => ("user", None, None),
        CommentAuthor::Agent(with) => ("agent", None, Some(with)),
        CommentAuthor::Person { name } => ("person", Some(name), None),
    }
}

pub(super) fn state_name(state: ItemState) -> &'static str {
    match state {
        ItemState::Backlog => "backlog",
        ItemState::Todo => "todo",
        ItemState::InProgress => "in_progress",
        ItemState::Done => "done",
        ItemState::Canceled => "canceled",
    }
}

pub(super) fn item_state(name: &str) -> Option<ItemState> {
    use ItemState::*;
    [Backlog, Todo, InProgress, Done, Canceled]
        .into_iter()
        .find(|state| state_name(*state) == name)
}

fn mover_name(mover: Mover) -> &'static str {
    match mover {
        Mover::User => "user",
        Mover::Agent => "agent",
        Mover::Tracker => "tracker",
        Mover::Piton => "piton",
    }
}

pub(super) fn mover(name: &str) -> Option<Mover> {
    [Mover::User, Mover::Agent, Mover::Tracker, Mover::Piton]
        .into_iter()
        .find(|mover| mover_name(*mover) == name)
}

/// The `kind` and `work` columns.
fn kind_names(kind: ItemKind) -> (&'static str, Option<&'static str>) {
    match kind {
        ItemKind::Epic => ("epic", None),
        ItemKind::Review => ("review", None),
        ItemKind::Task { kind } => ("task", kind.map(task_kind_name)),
    }
}

fn task_kind_name(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::Feature => "feature",
        TaskKind::Bugfix => "bugfix",
        TaskKind::Refactor => "refactor",
        TaskKind::Chore => "chore",
        TaskKind::Research => "research",
        TaskKind::Audit => "audit",
    }
}

pub(super) fn item_kind(kind: &str, work: Option<&str>) -> Option<ItemKind> {
    match (kind, work) {
        ("task", None) => Some(ItemKind::Task { kind: None }),
        ("task", Some(work)) => task_kind(work).map(|kind| ItemKind::Task { kind: Some(kind) }),
        ("epic", None) => Some(ItemKind::Epic),
        ("review", None) => Some(ItemKind::Review),
        _ => None,
    }
}

fn task_kind(name: &str) -> Option<TaskKind> {
    use TaskKind::*;
    [Feature, Bugfix, Refactor, Chore, Research, Audit]
        .into_iter()
        .find(|kind| task_kind_name(*kind) == name)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::{
        project::place::CheckoutPlace,
        work::{KeptState, Writer, github_rules, linear_rules, plain_rules, spaced_rules},
    };

    const TASK: ItemKind = ItemKind::Task { kind: None };

    struct Db {
        dir: tempfile::TempDir,
        state: State,
        project: ProjectId,
        rules: ItemRules,
    }

    /// The folder `name` in `dir`, made when it isn't there, by its canonical path.
    fn folder(dir: &tempfile::TempDir, name: &str) -> PathBuf {
        let path = dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        CheckoutPlace::at(&path).unwrap().source().to_path_buf()
    }

    /// A database with a project that has no tracker.
    fn db() -> Db {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        let source = folder(&dir, "app");
        let project = state.project_at(&source).unwrap().unwrap().id;
        let rules = plain_rules(&source);
        Db {
            dir,
            state,
            project,
            rules,
        }
    }

    fn new(project: ProjectId, kind: ItemKind, title: &str) -> NewItem {
        NewItem {
            project,
            kind,
            title: title.into(),
            text: String::new(),
            writer: Writer::User,
            state: ItemState::Backlog,
            by: Mover::User,
            priority: None,
            parent: None,
            labels: Vec::new(),
        }
    }

    impl Db {
        fn add(&self, title: &str) -> Item {
            self.add_with(TASK, title, |_| {}).unwrap()
        }

        fn add_with(&self, kind: ItemKind, title: &str, with: impl FnOnce(&mut NewItem)) -> Result<Item> {
            let mut item = new(self.project, kind, title);
            with(&mut item);
            self.state.add_item(item, &self.rules, 10)
        }

        fn change(&self, item: &Item, change: ItemChange) -> Result<Item> {
            self.state.change_item(item.id, change, &self.rules, 20)
        }

        /// An item of another project, which has no tracker.
        fn elsewhere(&self, kind: ItemKind) -> Item {
            let source = self.source("other");
            let other = self.state.project_at(&source).unwrap().unwrap().id;
            let item = new(other, kind, "There");
            self.state.add_item(item, &plain_rules(&source), 10).unwrap()
        }

        fn source(&self, name: &str) -> PathBuf {
            folder(&self.dir, name)
        }

        fn labels(&self, item: &Item) -> Vec<String> {
            self.state.item(item.id).unwrap().unwrap().labels
        }

        fn titles(&self) -> Vec<String> {
            let items = self.state.project_items(self.project).unwrap();
            items.into_iter().map(|item| item.title).collect()
        }

        fn reopened(self) -> Db {
            let Db {
                dir,
                state,
                project,
                rules,
            } = self;
            drop(state);
            let state = State::open(&dir.path().join("piton.db")).unwrap();
            Db {
                dir,
                state,
                project,
                rules,
            }
        }
    }

    fn refused<T: std::fmt::Debug>(result: Result<T>) -> ItemRefusal {
        match result {
            Err(ItemError::Refused(refusal)) => refusal,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    fn with(model: &str) -> WrittenWith {
        WrittenWith {
            harness: "Pi".into(),
            model: model.into(),
        }
    }

    fn edit(from: &str, to: &str) -> Edit {
        Edit {
            from: from.into(),
            to: to.into(),
        }
    }

    /// What needs a tracker today: an Epic, its Task, a subtask, a Backlog item with a Priority, and a review.
    #[test]
    fn a_project_without_a_tracker_has_all_kinds_of_work() {
        let db = db();
        let epic = db.add_with(ItemKind::Epic, "Local work", |_| {}).unwrap();
        let task = db
            .add_with(
                ItemKind::Task {
                    kind: Some(TaskKind::Feature),
                },
                "Items",
                |new| {
                    new.parent = Some(epic.id);
                    new.state = ItemState::InProgress;
                    new.text = "Keep them.".into();
                    new.writer = Writer::Agent(with("a/one"));
                },
            )
            .unwrap();
        let subtask = db.add_with(TASK, "Tables", |new| new.parent = Some(task.id)).unwrap();
        let later = db.add_with(TASK, "Later", |new| new.priority = Some(2)).unwrap();
        let review = db.add_with(ItemKind::Review, "Their fix", |_| {}).unwrap();
        let all = [epic, task, subtask, later, review];
        let numbers: Vec<String> = all.iter().map(|item| item.number.to_string()).collect();
        assert_eq!(numbers, ["P-1", "P-2", "P-3", "P-4", "P-5"]);

        let db = db.reopened();
        assert_eq!(db.state.project_items(db.project).unwrap(), all);
        assert_eq!(all[1].text.written_with, Some(with("a/one")));
        assert_eq!(db.rules.priority_name(all[3].priority.unwrap()), Some("High"));
        let found = |text| {
            let number = ItemNumber::parse(text).unwrap();
            db.state.item_numbered(db.project, number).unwrap()
        };
        assert_eq!(found("p2").as_ref(), Some(&all[1]));
        assert_eq!(found("P-6"), None);
    }

    #[test]
    fn a_number_is_never_given_twice() {
        let db = db();
        assert_eq!(db.add("One").number, ItemNumber(1));
        // Refused before and after the row was written: neither uses a number.
        assert_eq!(refused(db.add_with(TASK, " ", |_| {})), ItemRefusal::EmptyTitle);
        let unknown = db.add_with(TASK, "Two", |new| new.parent = Some(ItemId(99)));
        assert_eq!(refused(unknown), ItemRefusal::UnknownItem);
        assert_eq!(db.titles(), ["One"]);
        let db = db.reopened();
        let two = db.add("Two");
        assert_eq!(two.number, ItemNumber(2));
        db.change(
            &two,
            ItemChange::State {
                to: ItemState::Canceled,
                by: Mover::User,
            },
        )
        .unwrap();
        assert_eq!(db.add("Three").number, ItemNumber(3));
        // Each project counts its own.
        assert_eq!(db.elsewhere(TASK).number, ItemNumber(1));
        assert_eq!(
            db.state
                .item_numbered(db.project, ItemNumber(1))
                .unwrap()
                .unwrap()
                .title,
            "One"
        );
        let nowhere = db.state.add_item(new(ProjectId(99), TASK, "x"), &db.rules, 10);
        assert_eq!(refused(nowhere), ItemRefusal::UnknownProject { project: ProjectId(99) });
    }

    #[test]
    fn every_move_is_recorded_once_with_who_made_it() {
        let db = db();
        let item = db.add_with(TASK, "One", |new| new.by = Mover::Agent).unwrap();
        let to = |state, by, at| {
            db.state
                .change_item(item.id, ItemChange::State { to: state, by }, &db.rules, at)
                .unwrap()
        };
        assert_eq!(to(ItemState::InProgress, Mover::User, 20).state, KeptState::InProgress);
        // Where it already is: nothing changes.
        assert_eq!(to(ItemState::InProgress, Mover::Agent, 25).updated_at, 20);
        assert_eq!(
            to(ItemState::Done, Mover::Tracker, 30).state,
            KeptState::Done { at: 30 }
        );
        assert_eq!(
            to(ItemState::Canceled, Mover::Piton, 40).state,
            KeptState::Canceled { at: 30 },
            "it was closed at 30, whatever as"
        );
        assert_eq!(to(ItemState::Todo, Mover::User, 50).state, KeptState::Todo);
        assert_eq!(
            to(ItemState::Canceled, Mover::User, 60).state,
            KeptState::Canceled { at: 60 }
        );
        // A refused move leaves the item and its history as they were.
        let before = db.state.item(item.id).unwrap();
        db.elsewhere(TASK);
        let others = plain_rules(&db.source("other"));
        let reopen = ItemChange::State {
            to: ItemState::Todo,
            by: Mover::User,
        };
        let moved = db.state.change_item(item.id, reopen, &others, 70);
        assert!(matches!(refused(moved), ItemRefusal::AnotherProjectsRules { .. }));
        assert_eq!(db.state.item(item.id).unwrap(), before);

        let db = db.reopened();
        let entry = |was, became, by, at| StateChange { was, became, by, at };
        assert_eq!(
            db.state.item_history(item.id).unwrap(),
            [
                entry(None, ItemState::Backlog, Mover::Agent, 10),
                entry(Some(ItemState::Backlog), ItemState::InProgress, Mover::User, 20),
                entry(Some(ItemState::InProgress), ItemState::Done, Mover::Tracker, 30),
                entry(Some(ItemState::Done), ItemState::Canceled, Mover::Piton, 40),
                entry(Some(ItemState::Canceled), ItemState::Todo, Mover::User, 50),
                entry(Some(ItemState::Todo), ItemState::Canceled, Mover::User, 60),
            ]
        );
        let closed = db
            .add_with(TASK, "Closed already", |new| new.state = ItemState::Done)
            .unwrap();
        assert_eq!(closed.state, KeptState::Done { at: 10 });
    }

    #[test]
    fn an_edit_of_words_that_were_replaced_is_refused() {
        let db = db();
        let item = db.add_with(TASK, "One", |new| new.text = "a".into()).unwrap();
        let text = |from, to, revision| {
            let edit = edit(from, to);
            db.change(&item, ItemChange::Text { edit, revision })
        };
        let changed = |now: &str, to: &str| ItemRefusal::Changed {
            now: now.into(),
            refused: to.into(),
        };
        // Two writes from one read: the first stays, and the second gets both.
        text("a", "b", Revision::Agent(with("a/one"))).unwrap();
        assert_eq!(refused(text("a", "c", Revision::UserEdit)), changed("b", "c"));
        db.change(&item, ItemChange::Title(edit("One", " Uno "))).unwrap();
        assert_eq!(
            refused(db.change(&item, ItemChange::Title(edit("One", "Eins")))),
            changed("Uno", "Eins")
        );
        let edited = text("b", "b, and more", Revision::UserEdit).unwrap();
        assert_eq!((edited.title.as_str(), edited.updated_at), ("Uno", 20));
    }

    /// The user's edit of an agent's text keeps its mark; their own words, also passed on by an agent, have none.
    #[test]
    fn whose_words_a_text_is_survives_a_restart() {
        let mut db = db();
        for (revision, mark) in [
            (Revision::UserEdit, Some(with("a/one"))),
            (Revision::Agent(with("b/two")), Some(with("b/two"))),
            (Revision::UserRewrite, None),
            (Revision::Relayed, None),
        ] {
            let agents = |new: &mut NewItem| {
                new.text = "a".into();
                new.writer = Writer::Agent(with("a/one"));
            };
            let item = db.add_with(TASK, "One", agents).unwrap();
            let edit = edit("a", "b");
            let change = ItemChange::Text {
                edit,
                revision: revision.clone(),
            };
            db.change(&item, change).unwrap();
            db = db.reopened();
            let text = db.state.item(item.id).unwrap().unwrap().text;
            assert_eq!((text.text.as_str(), text.written_with), ("b", mark), "{revision:?}");
        }
    }

    /// Whoever changes an item needs its own project's rules: another's could allow what they forbid.
    #[test]
    fn another_projects_rules_are_refused() {
        let mut db = db();
        db.rules = github_rules(&db.source("app"));
        let item = db.add("One");
        db.elsewhere(TASK);
        let others = plain_rules(&db.source("other"));
        let refusal = ItemRefusal::AnotherProjectsRules {
            rules: db.source("other"),
        };
        let label = ItemChange::AddLabel("Kind: feature".into());
        for change in [label, ItemChange::Priority(Some(4)), ItemChange::Priority(None)] {
            let changed = db.state.change_item(item.id, change, &others, 20);
            assert_eq!(refused(changed), refusal);
        }
        let added = db.state.add_item(new(db.project, TASK, "Two"), &others, 20);
        assert_eq!(refused(added), refusal);
        assert_eq!(db.state.item(item.id).unwrap().unwrap(), item);
        // Its comments are the item's too.
        let user = CommentAuthor::User;
        let comment = db.state.add_item_comment(item.id, user.clone(), "Mine", &db.rules, 30);
        let comment = comment.unwrap();
        let said = db.state.add_item_comment(item.id, user, "More", &others, 40);
        assert_eq!(refused(said), refusal);
        let edited = db
            .state
            .edit_item_comment(comment.id, edit("Mine", "x"), Revision::UserEdit, &others, 40);
        assert_eq!(refused(edited), refusal);
        assert_eq!(db.state.item_comments(item.id).unwrap(), [comment]);
        assert_eq!(db.state.item(item.id).unwrap().unwrap().updated_at, 30);
        // Nor are those of a folder that's no project's.
        let nobodys = plain_rules(&db.source("new"));
        let changed = db.state.change_item(item.id, ItemChange::Priority(None), &nobodys, 20);
        assert!(matches!(refused(changed), ItemRefusal::AnotherProjectsRules { .. }));
        assert_eq!(db.add("Two").number, ItemNumber(2));
    }

    #[test]
    fn what_a_task_is_and_its_priority_change() {
        let db = db();
        let task = db.add("One");
        let changed = db.change(&task, ItemChange::TaskKind(TaskKind::Audit)).unwrap();
        assert_eq!(
            changed.kind,
            ItemKind::Task {
                kind: Some(TaskKind::Audit)
            }
        );
        let epic = db.add_with(ItemKind::Epic, "Two", |_| {}).unwrap();
        assert_eq!(
            refused(db.change(&epic, ItemChange::TaskKind(TaskKind::Audit))),
            ItemRefusal::NotATask
        );
        assert_eq!(
            db.change(&task, ItemChange::Priority(Some(4))).unwrap().priority,
            Some(Priority(4))
        );
        assert!(matches!(
            refused(db.change(&task, ItemChange::Priority(Some(5)))),
            ItemRefusal::UnknownPriority { place: 5, .. }
        ));
        // The project has fewer now: what was set stays, without a name.
        let fewer = github_rules(&db.source("app"));
        let renamed = db
            .state
            .change_item(task.id, ItemChange::TaskKind(TaskKind::Chore), &fewer, 30)
            .unwrap();
        assert_eq!(renamed.priority, Some(Priority(4)));
        assert_eq!(fewer.priority_name(Priority(4)), None);
        assert_eq!(db.change(&task, ItemChange::Priority(None)).unwrap().priority, None);
    }

    #[test]
    fn items_nest_two_deep_in_one_project() {
        let db = db();
        let epic = db.add_with(ItemKind::Epic, "Epic", |_| {}).unwrap();
        let task = db.add("Task");
        let subtask = db.add("Subtask");
        let parent = |child: &Item, parent: Option<ItemId>| db.change(child, ItemChange::Parent(parent));
        assert_eq!(parent(&subtask, Some(task.id)).unwrap().parent, Some(task.id));
        // A Task with subtasks still fits under an Epic, not under a Task.
        assert_eq!(parent(&task, Some(epic.id)).unwrap().parent, Some(epic.id));
        let other = db.add("Other");
        assert_eq!(refused(parent(&task, Some(other.id))), ItemRefusal::TooDeep);
        assert_eq!(refused(parent(&other, Some(subtask.id))), ItemRefusal::TooDeep);
        // Neither can items form a circle.
        assert_eq!(refused(parent(&task, Some(subtask.id))), ItemRefusal::TooDeep);
        assert_eq!(refused(parent(&task, Some(task.id))), ItemRefusal::OwnParent);
        assert_eq!(
            refused(parent(&epic, Some(task.id))),
            ItemRefusal::TakesNoParent { kind: ItemKind::Epic }
        );
        assert_eq!(parent(&subtask, None).unwrap().parent, None);

        let there = db.elsewhere(ItemKind::Epic);
        assert_eq!(refused(parent(&other, Some(there.id))), ItemRefusal::AnotherProject);
        // The database refuses it too.
        let forced = db.state.conn().execute(
            "UPDATE items SET parent = ?2 WHERE id = ?1",
            params![other.id.0 as i64, there.id.0 as i64],
        );
        assert!(forced.is_err());
    }

    #[test]
    fn labels_follow_their_groups() {
        let mut db = db();
        db.rules = github_rules(&db.source("app"));
        let item = db
            .add_with(TASK, "One", |new| {
                new.labels = vec!["small".into(), "Area: CLI".into(), "mine".into()]
            })
            .unwrap();
        assert_eq!(item.labels, ["Area: CLI", "Small", "mine"]);
        let add = |name: &str| db.change(&item, ItemChange::AddLabel(name.into()));
        // One size, several areas.
        assert_eq!(add("LARGE").unwrap().labels, ["Area: CLI", "Large", "mine"]);
        assert_eq!(
            add("Area: Apps").unwrap().labels,
            ["Area: Apps", "Area: CLI", "Large", "mine"]
        );
        assert_eq!(
            refused(add("Kind: feature")),
            ItemRefusal::KindLabel {
                name: "Kind: feature".into()
            }
        );
        let removed = db.change(&item, ItemChange::RemoveLabel("area: cli".into())).unwrap();
        assert_eq!(removed.labels, ["Area: Apps", "Large", "mine"]);
        assert_eq!(
            refused(db.add_with(TASK, "Two", |new| new.labels = vec!["Small".into(), "Large".into()])),
            ItemRefusal::OnlyOneLabel {
                names: vec!["Small".into(), "Large".into()]
            }
        );
        // An item without the labels its groups ask for is kept, and says which it misses.
        let bare = db.add("Three");
        assert_eq!(db.rules.missing_labels(bare.kind, &bare.labels), ["area", "size"]);

        // One name is one label of the project, however it's written, spelled as it was first.
        db.change(&bare, ItemChange::AddLabel("Mine".into())).unwrap();
        let db = db.reopened();
        let labels: i64 = db
            .state
            .conn()
            .query_row("SELECT count(*) FROM labels WHERE lower(name) = 'mine'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(labels, 1);
        assert_eq!(db.labels(&item), ["Area: Apps", "Large", "mine"]);
        assert_eq!(db.labels(&bare), ["mine"]);
        // The database refuses a label of another project.
        let there = db.elsewhere(TASK);
        let forced = db.state.conn().execute(
            "INSERT INTO item_labels (item, label, project) SELECT ?1, id, ?2 FROM labels LIMIT 1",
            params![there.id.0 as i64, there.project.0 as i64],
        );
        assert!(forced.is_err());
    }

    /// A configured name with a space nobody sees is one label with or without it, from adding to removing.
    #[test]
    fn a_configured_name_can_have_a_space_at_its_end() {
        let mut db = db();
        db.rules = spaced_rules(&db.source("app"));
        let item = db
            .add_with(TASK, "One", |new| new.labels = vec!["Small ".into()])
            .unwrap();
        assert_eq!(item.labels, ["Small "]);
        assert_eq!(db.rules.missing_labels(item.kind, &item.labels), [""; 0]);
        let change = |change: fn(String) -> ItemChange, name: &str| db.change(&item, change(name.into())).unwrap();
        assert_eq!(change(ItemChange::AddLabel, "Large").labels, ["Large"]);
        assert_eq!(change(ItemChange::AddLabel, "small").labels, ["Small "]);
        assert_eq!(change(ItemChange::RemoveLabel, "Small").labels, [""; 0]);
        assert_eq!(change(ItemChange::AddLabel, "Small").labels, ["Small "]);
        assert_eq!(change(ItemChange::RemoveLabel, "Small ").labels, [""; 0]);
    }

    /// On Linear an Epic's and a Task's label can differ only in case: each item shows its own, and giving it to one
    /// changes nothing about the other.
    #[test]
    fn each_item_shows_a_label_as_its_own_group_spells_it() {
        let mut db = db();
        db.rules = linear_rules(&db.source("app"));
        let labeled = |new: &mut NewItem| new.labels = vec!["core".into()];
        let epic = db.add_with(ItemKind::Epic, "Epic", labeled).unwrap();
        let task = db.add_with(TASK, "Task", labeled).unwrap();
        let db = db.reopened();
        let kept = |item: &Item| db.state.item(item.id).unwrap().unwrap();
        assert_eq!((kept(&epic), kept(&task)), (epic.clone(), task.clone()));
        let shown = |item: &Item| {
            let labels = db.rules.shown_labels(item.kind, &item.labels).into_iter();
            labels.map(str::to_string).collect::<Vec<_>>()
        };
        assert_eq!(shown(&kept(&epic)), ["Core"]);
        assert_eq!(shown(&kept(&task)), ["CORE"]);
        let removed = db.change(&task, ItemChange::RemoveLabel("Core".into())).unwrap();
        assert_eq!(removed.labels, [""; 0]);
        assert_eq!(shown(&kept(&epic)), ["Core"]);
    }

    #[test]
    fn items_keep_the_order_they_are_dragged_into() {
        let db = db();
        let items: Vec<Item> = ["a", "b", "c", "d"].iter().map(|title| db.add(title)).collect();
        assert_eq!(db.titles(), ["a", "b", "c", "d"]);
        let ranks = || -> Vec<(ItemId, Rank)> {
            let items = db.state.project_items(db.project).unwrap();
            let mut ranks: Vec<_> = items.into_iter().map(|item| (item.id, item.rank)).collect();
            ranks.sort();
            ranks
        };
        let before = ranks();
        let moved = db
            .change(&items[3], ItemChange::Move(Beside::Below(items[0].id)))
            .unwrap();
        assert_eq!(db.titles(), ["a", "d", "b", "c"]);
        assert_eq!(moved.updated_at, 10, "a move isn't a change of the item");
        // Only the moved item was written.
        let changed = ranks().iter().zip(&before).filter(|(now, was)| now != was).count();
        assert_eq!(changed, 1);
        let mv = |item: usize, beside| db.change(&items[item], ItemChange::Move(beside)).unwrap();
        mv(2, Beside::Above(items[0].id));
        assert_eq!(db.titles(), ["c", "a", "d", "b"]);
        mv(2, Beside::Below(items[1].id));
        assert_eq!(db.titles(), ["a", "d", "b", "c"]);
        // To where it is already.
        mv(3, Beside::Below(items[0].id));
        assert_eq!(db.titles(), ["a", "d", "b", "c"]);
        // Its state doesn't move it, and a new item is last.
        db.change(
            &items[0],
            ItemChange::State {
                to: ItemState::Done,
                by: Mover::User,
            },
        )
        .unwrap();
        db.add("e");
        assert_eq!(
            refused(db.change(&items[0], ItemChange::Move(Beside::Above(items[0].id)))),
            ItemRefusal::BesideItself
        );
        let there = db.elsewhere(TASK);
        assert_eq!(
            refused(db.change(&items[0], ItemChange::Move(Beside::Above(there.id)))),
            ItemRefusal::AnotherProject
        );
        assert_eq!(db.reopened().titles(), ["a", "d", "b", "c", "e"]);
    }

    #[test]
    fn comments_keep_their_author() {
        let db = db();
        let item = db.add("One");
        let comment = |author, text: &str, at| db.state.add_item_comment(item.id, author, text, &db.rules, at);
        let say = |author, text: &str, at| comment(author, text, at).unwrap();
        let edit_at =
            |of: CommentId, edit: Edit, revision, at| db.state.edit_item_comment(of, edit, revision, &db.rules, at);
        let own = say(CommentAuthor::User, "Mine", 20);
        let agents = say(CommentAuthor::Agent(with("a/one")), "Theirs", 30);
        let ann = say(CommentAuthor::Person { name: "ann".into() }, "Hers", 40);
        assert_eq!(db.state.item(item.id).unwrap().unwrap().updated_at, 40);

        let change = |comment: &Comment, from: &str, revision| edit_at(comment.id, edit(from, "New"), revision, 50);
        for by_agent in [Revision::Agent(with("a/one")), Revision::Relayed] {
            assert_eq!(refused(change(&own, "Mine", by_agent)), ItemRefusal::UsersComment);
        }
        assert_eq!(
            refused(change(&ann, "Hers", Revision::UserEdit)),
            ItemRefusal::PersonsComment { name: "ann".into() }
        );
        let edited = change(&agents, "Theirs", Revision::Agent(with("b/two"))).unwrap();
        assert_eq!(
            (edited.author.clone(), edited.edited_at),
            (CommentAuthor::Agent(with("b/two")), Some(50))
        );
        let late = edit_at(agents.id, edit("Theirs", "Late"), Revision::UserEdit, 60);
        let changed = ItemRefusal::Changed {
            now: "New".into(),
            refused: "Late".into(),
        };
        assert_eq!(refused(late), changed);
        let empty = comment(CommentAuthor::User, " \n", 60);
        assert_eq!(refused(empty), ItemRefusal::EmptyComment);
        let emptied = edit_at(own.id, edit("Mine", ""), Revision::UserEdit, 60);
        assert_eq!(refused(emptied), ItemRefusal::EmptyComment);
        let gone = edit_at(CommentId(99), edit("", "x"), Revision::UserEdit, 60);
        assert_eq!(refused(gone), ItemRefusal::UnknownComment);

        // The user's words in an agent's comment make it theirs, and no agent changes it from then on.
        let relayed = say(CommentAuthor::Agent(with("a/one")), "Draft", 45);
        let relayed = change(&relayed, "Draft", Revision::Relayed).unwrap();
        assert_eq!(relayed.author, CommentAuthor::User);
        assert_eq!(
            refused(change(&relayed, "New", Revision::Agent(with("a/one")))),
            ItemRefusal::UsersComment
        );

        let db = db.reopened();
        assert_eq!(db.state.item_comments(item.id).unwrap(), [own, edited, ann, relayed]);
    }
}
