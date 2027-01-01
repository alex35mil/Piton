//! An item's copy on its tracker (`crate::sync`): what both last agreed on, when each field was changed in Piton, the write or
//! creation under way, and the questions that wait for the user. The columns of `remote_items` for that, and
//! `sync_conflicts`. Nothing is read from a tracker or sent here.
//!
//! - [`State::settle_copy`] takes what was read, decides by the rules, changes the item, and saves what has to be sent, in one
//!   transaction. The item is read in it, so an edit made while the tracker was read isn't missed.
//! - What it saved is finished before anything else happens to that copy: by the tracker's answer ([`State::write_answered`]), or
//!   by reading again when none came ([`State::write_reread`]). [`State::unfinished_copies`] has what a restart left.
//! - A creation is the same: [`State::begin_creation`], then [`State::creation_answered`], or [`State::creation_found`] and
//!   [`State::creation_not_found`] after looking for it. Only the user's word ([`State::forget_creation`]) allows another.
//!
//! Whether something may be sent at all isn't decided here: see [`Unchecked`].

use rusqlite::{OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};

use super::{
    super::{
        State,
        db::random_bytes,
        items::{Items, Result},
    },
    LiveRead,
};
use crate::{
    relations::{TrackerItemId, blocker::Standing},
    sync::{
        Agreed, Answer, Arrival, Created, Creation, Decision, Edited, Field, Found, Ours, Question, Reading, Resolved,
        SavedFor, StatusWatch, Take, Taken, ToCreate, ToWrite, Unchecked, Value, Versions, Write, decide, taken,
        worked_out,
    },
    tracker::connection::Period,
    work::{Edit, Item, ItemChange, ItemError, ItemId, ItemRefusal, ItemRules, Mover, Revision},
};

/// A question's number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct QuestionId(pub u64);

/// A question the user hasn't answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenQuestion {
    pub id: QuestionId,
    pub item: ItemId,
    pub question: Question,
    pub found_at: u64,
}

/// What the user wants both sides to have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    Ours,
    Theirs,
    /// A title or text of their own, made from both.
    Words(String),
}

/// What came of settling a reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settling {
    /// Nothing changed: the issue is no item's copy on this connection, or something newer is known already.
    Outdated,
    /// Nothing changed: this has to be finished first.
    Unfinished(SavedFor),
    Settled {
        /// Saved, and now to be checked and sent.
        send: Option<Box<Unchecked<ToWrite>>>,
        asked: Vec<QuestionId>,
        /// The item's rules refuse the tracker's value, so each side keeps its own.
        left: Vec<Field>,
    },
}

/// What came of finishing a write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finishing {
    /// Nothing changed: that write was finished already, or something newer is known.
    Outdated,
    Kept {
        /// Some of its fields still have no answer.
        unfinished: bool,
        asked: Option<QuestionId>,
    },
}

/// What was saved to be sent, and isn't finished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unfinished {
    pub saved: SavedFor,
    pub item: ItemId,
    pub what: UnfinishedKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnfinishedKind {
    /// To look for by its token. Unsure: it was, and the user has to say whether it's there.
    Creation { token: String, unsure: bool },
    Write {
        issue: TrackerItemId,
        /// The text that was sent, if one was: what to look for in the history of the issue's.
        text: Option<String>,
    },
}

/// An item's `remote_items` row.
struct Copy {
    id: i64,
    item: ItemId,
    issue: Option<TrackerItemId>,
    token: Option<String>,
    saved: Saved,
    agreed: Agreed,
    edited: Edited,
    watch: Option<StatusWatch>,
    read_at: u64,
}

/// What's saved of a copy and not finished.
enum Saved {
    Nothing,
    Creation { creation: Creation, unsure: bool },
    Write(Write),
}

impl Copy {
    fn saved_for(&self) -> Option<SavedFor> {
        let at = match &self.saved {
            Saved::Nothing => return None,
            Saved::Creation { creation, .. } => creation.saved_at(),
            Saved::Write(write) => write.saved_at(),
        };
        Some(SavedFor {
            copy: self.id as u64,
            at,
        })
    }
}

impl State {
    /// Settles what was read of `issue` through the connection `through` with the item it's a copy of.
    pub fn settle_copy(
        &self,
        through: Period,
        issue: &TrackerItemId,
        reading: Reading,
        rules: &ItemRules,
        at: u64,
    ) -> Result<Settling> {
        self.change_items(|items| {
            let known = items.remote_item(through, issue)?;
            let Some(copy) = known.map(|known| items.copy(known.id)).transpose()?.flatten() else {
                return Ok(Settling::Outdated);
            };
            if reading.at < copy.read_at {
                return Ok(Settling::Outdated);
            }
            if let Some(saved) = copy.saved_for() {
                return Ok(Settling::Unfinished(saved));
            }
            let item = items.known(copy.item)?;
            self.check_rules(item.project, rules)?;
            let ours = items.ours(&item, copy.edited)?;
            let open = items.open_fields(copy.id)?;
            let read_at = reading.at;
            let Decision {
                mut agreed,
                watch,
                take,
                send,
                ask,
            } = decide(copy.agreed.clone(), &ours, copy.watch, &open, reading);
            let mut left = Vec::new();
            for (field, change) in taking(&ours, take) {
                let value = match items.took(copy.item, change, rules, at)? {
                    // As it was kept: a title loses the spaces around it.
                    Some(item) => items.ours(&item, copy.edited)?.value(field),
                    None => {
                        left.push(field);
                        ours.value(field)
                    }
                };
                // What's taken and sent is merged: the pair has the tracker's alone.
                if !send.as_ref().is_some_and(|write| write.has(field)) {
                    agreed.ours_is(value);
                }
            }
            let write = send.map(|write| write.saved(at));
            // What's read before a write was sent can't tell what became of it.
            let read_at = write.as_ref().map_or(read_at, |write| read_at.max(write.saved_at()));
            items.keep_copy(copy.id, &agreed, watch, write.as_ref(), read_at)?;
            let asked = ask
                .iter()
                .map(|question| items.ask(copy.id, &item, question, at))
                .collect::<Result<_>>()?;
            let send = write.map(|write| {
                let saved = SavedFor {
                    copy: copy.id as u64,
                    at: write.saved_at(),
                };
                let issue = issue.clone();
                Box::new(Unchecked::new(saved, ToWrite { issue, through, write }))
            });
            Ok(Settling::Settled { send, asked, left })
        })
    }

    /// The tracker answered the write `saved`. That's kept whatever became of the connection since: it happened.
    pub fn write_answered(&self, saved: SavedFor, answer: Answer, rules: &ItemRules, at: u64) -> Result<Finishing> {
        self.finish_write(saved, None, rules, at, |write, agreed, watch, ours| {
            write.answered(agreed, watch, ours, answer)
        })
    }

    /// The write `saved` got no answer, and `reading` is what its issue has now, read through `through`. `arrival` is what the
    /// history of its text says.
    pub fn write_reread(
        &self,
        saved: SavedFor,
        through: Period,
        reading: &Reading,
        arrival: Arrival,
        rules: &ItemRules,
        at: u64,
    ) -> Result<Finishing> {
        let holds = self.items().holds(saved.copy as i64, through)?;
        if !holds {
            return Ok(Finishing::Outdated);
        }
        self.finish_write(saved, Some(reading.at), rules, at, |write, agreed, watch, ours| {
            write.reread(agreed, watch, ours, reading, arrival)
        })
    }

    /// `read_at`: when the reading it goes by began; none for the tracker's answer.
    fn finish_write(
        &self,
        saved: SavedFor,
        read_at: Option<u64>,
        rules: &ItemRules,
        at: u64,
        resolve: impl FnOnce(Write, Agreed, Option<StatusWatch>, &Ours) -> Resolved,
    ) -> Result<Finishing> {
        self.change_items(|items| {
            let Some(copy) = items
                .copy(saved.copy as i64)?
                .filter(|copy| copy.saved_for() == Some(saved))
            else {
                return Ok(Finishing::Outdated);
            };
            let item = items.known(copy.item)?;
            self.check_rules(item.project, rules)?;
            let ours = items.ours(&item, copy.edited)?;
            let write = match copy.saved {
                Saved::Write(write) => write,
                Saved::Nothing | Saved::Creation { .. } => return Ok(Finishing::Outdated),
            };
            let read_at = read_at.unwrap_or(copy.read_at);
            if read_at < copy.read_at {
                return Ok(Finishing::Outdated);
            }
            let Resolved {
                agreed,
                watch,
                rest,
                text,
                ask,
            } = resolve(write, copy.agreed, copy.watch, &ours);
            items.keep_copy(copy.id, &agreed, watch, rest.as_ref(), read_at)?;
            if let Some(text) = text {
                items.change(item.clone(), reword(&ours, text, Revision::Tracker), rules, at)?;
            }
            let asked = ask
                .map(|question| items.ask(copy.id, &item, &question, at))
                .transpose()?;
            Ok(Finishing::Kept {
                unfinished: rest.is_some(),
                asked,
            })
        })
    }

    /// Saves that an issue is created for `item` through `through`, as it is now. Whether it may be is the caller's to know.
    pub fn begin_creation(&self, item: ItemId, through: Period, at: u64) -> Result<Unchecked<ToCreate>> {
        let token = uuid(random_bytes(self.path())?);
        self.change_items(|items| {
            let item = items.known(item)?;
            items.connected(item.project, through)?;
            if items.has_copy(item.id)? {
                return Err(ItemRefusal::HasCopy.into());
            }
            let creation = Creation::of(item.title, item.text.text, at);
            items.write(
                "INSERT INTO remote_items (tracker, project, item, finished, read_at, token, creation, sending) \
                 VALUES (?1, ?2, ?3, 0, ?4, ?5, 'sending', ?6)",
                params![
                    through.tracker.0 as i64,
                    item.project.0 as i64,
                    item.id.0 as i64,
                    at as i64,
                    token,
                    items.json(&creation)?
                ],
            )?;
            let saved = SavedFor {
                copy: items.conn.last_insert_rowid() as u64,
                at,
            };
            Ok(Unchecked::new(
                saved,
                ToCreate {
                    token,
                    through,
                    creation,
                },
            ))
        })
    }

    /// The tracker answered the creation `saved` with `issue`.
    pub fn creation_answered(
        &self,
        saved: SavedFor,
        through: Period,
        issue: &TrackerItemId,
        now: Created,
        at: u64,
    ) -> Result<Finishing> {
        self.confirm(saved, through, issue, at, |creation| creation.created(now))
    }

    /// The creation `saved` got no answer, and `issue` was found by its token.
    pub fn creation_found(
        &self,
        saved: SavedFor,
        through: Period,
        issue: &TrackerItemId,
        found: Found,
        at: u64,
    ) -> Result<Finishing> {
        self.confirm(saved, through, issue, at, |creation| creation.found(found))
    }

    fn confirm(
        &self,
        saved: SavedFor,
        through: Period,
        issue: &TrackerItemId,
        at: u64,
        agree: impl FnOnce(Creation) -> Agreed,
    ) -> Result<Finishing> {
        self.change_items(|items| {
            let Some(copy) = items
                .copy(saved.copy as i64)?
                .filter(|copy| copy.saved_for() == Some(saved))
            else {
                return Ok(Finishing::Outdated);
            };
            let creation = match copy.saved {
                Saved::Creation { creation, .. } => creation,
                Saved::Nothing | Saved::Write(_) => return Ok(Finishing::Outdated),
            };
            let project = items.known(copy.item)?.project;
            let read = items.live(project, through, issue)?;
            if !read.place.holds(issue) {
                return Err(ItemRefusal::NotOnTracker.into());
            }
            if items.owner(issue)?.is_some() {
                return Err(ItemRefusal::IssueTaken.into());
            }
            items.became_known(&read, at)?;
            // A check may have seen the issue before its creation was confirmed: this is its row from now on.
            items.issue_became(issue, copy.item, at)?;
            items.write(
                "DELETE FROM remote_items WHERE tracker = ?1 AND remote_id = ?2",
                params![through.tracker.0 as i64, issue.to_string()],
            )?;
            items.write(
                "UPDATE remote_items SET remote_id = ?2, creation = NULL, sending = NULL, agreed = ?3 WHERE id = ?1",
                params![copy.id, issue.to_string(), items.json(&agree(creation))?],
            )?;
            Ok(Finishing::Kept {
                unfinished: false,
                asked: None,
            })
        })
    }

    /// The creation `saved` got no answer, and no issue has its token. It isn't asked for again unless the user says so.
    pub fn creation_not_found(&self, saved: SavedFor) -> Result<Finishing> {
        self.change_items(|items| {
            let Some(copy) = items
                .copy(saved.copy as i64)?
                .filter(|copy| copy.saved_for() == Some(saved))
            else {
                return Ok(Finishing::Outdated);
            };
            items.write(
                "UPDATE remote_items SET creation = 'unsure' WHERE id = ?1 AND creation = 'sending'",
                params![copy.id],
            )?;
            Ok(Finishing::Kept {
                unfinished: true,
                asked: None,
            })
        })
    }

    /// The user says that the unsure creation for `item` left no issue: it can be created again.
    pub fn forget_creation(&self, item: ItemId) -> Result<()> {
        self.change_items(|items| {
            let forgotten = items.write(
                "DELETE FROM remote_items WHERE item = ?1 AND creation = 'unsure' AND retired IS NULL",
                params![item.0 as i64],
            )?;
            match forgotten {
                0 => Err(ItemRefusal::NothingUnsure.into()),
                _ => Ok(()),
            }
        })
    }

    /// What was saved to be sent through the connection `through` and isn't finished, the oldest first. Not of an issue that's
    /// gone or can't be read: once it can be again, its write is finished first.
    pub fn unfinished_copies(&self, through: Period) -> Result<Vec<Unfinished>> {
        let items = self.items();
        let ids = items.rows(
            "SELECT r.id FROM remote_items r JOIN trackers t ON t.id = r.tracker WHERE t.id = ?1 AND t.times = ?2 \
             AND t.disconnected_at IS NULL AND r.sending IS NOT NULL AND r.retired IS NULL AND r.gone_at IS NULL \
             ORDER BY r.id",
            params![through.tracker.0 as i64, through.nth],
            |row| row.get::<_, i64>(0),
        )?;
        let mut unfinished = Vec::new();
        for id in ids {
            let Some(copy) = items.copy(id)? else { continue };
            let Some(saved) = copy.saved_for() else { continue };
            let what = match (copy.saved, copy.token, copy.issue) {
                (Saved::Creation { unsure, .. }, Some(token), _) => UnfinishedKind::Creation { token, unsure },
                (Saved::Write(write), _, Some(issue)) => UnfinishedKind::Write {
                    issue,
                    text: write.sent_text().map(str::to_string),
                },
                (Saved::Nothing | Saved::Creation { .. } | Saved::Write(_), _, _) => {
                    return Err(items.corrupt(format!("copy {id}: what's being sent")));
                }
            };
            unfinished.push(Unfinished {
                saved,
                item: copy.item,
                what,
            });
        }
        Ok(unfinished)
    }

    /// What `item` asks the user, the oldest first.
    pub fn open_questions(&self, item: ItemId) -> Result<Vec<OpenQuestion>> {
        self.items().questions(
            "r.item = ?1 AND r.retired IS NULL AND c.settled_at IS NULL",
            item.0 as i64,
        )
    }

    /// The user's answer to `question`, given while Piton's side showed `seen`. What the tracker has since is settled with the
    /// next reading, on top of the version they saw.
    pub fn answer_question(
        &self,
        question: QuestionId,
        choice: Choice,
        seen: &Value,
        rules: &ItemRules,
        at: u64,
    ) -> Result<Item> {
        self.change_items(|items| {
            let (row, asked) = items.open_question(question)?;
            let copy = items.copy(row)?.ok_or(ItemRefusal::UnknownQuestion)?;
            let item = items.known(asked.item)?;
            self.check_rules(item.project, rules)?;
            let field = asked.question.field();
            let takes_status = field == Field::Status && choice == Choice::Theirs;
            let ours = items.ours(&item, copy.edited)?;
            if ours.value(field) != *seen {
                return Err(ItemRefusal::QuestionChanged.into());
            }
            let change = match (choice, asked.question) {
                (Choice::Ours, _) => None,
                (Choice::Theirs, Question::Title(Versions { theirs: to, .. }))
                | (Choice::Words(to), Question::Title(_)) => Some(retitle(&ours, to)),
                (Choice::Theirs, Question::Text(Versions { theirs: to, .. }))
                | (Choice::Words(to), Question::Text(_)) => Some(reword(&ours, to, Revision::UserEdit)),
                (Choice::Theirs, Question::Priority(versions)) => Some(ItemChange::Priority(versions.theirs)),
                (Choice::Theirs, Question::Status(versions)) => match taken(&versions.theirs, ours.worked_on) {
                    Taken::Moves(to) => Some(ItemChange::State { to, by: Mover::User }),
                    Taken::Stands => None,
                },
                (Choice::Words(_), Question::Status(_) | Question::Priority(_)) => {
                    return Err(ItemRefusal::NotWords.into());
                }
            };
            if let Some(change) = change {
                items.change(item, change, rules, at)?;
            }
            if takes_status {
                // The tracker's Status stands, also one that Piton has no same one for.
                let item = items.known(asked.item)?;
                let mut agreed = copy.agreed;
                agreed.ours_is(items.ours(&item, copy.edited)?.value(Field::Status));
                items.write(
                    "UPDATE remote_items SET agreed = ?2 WHERE id = ?1",
                    params![copy.id, items.json(&agreed)?],
                )?;
            }
            // Their choice is a change of now, also when it's what Piton had.
            items.edited(asked.item, field, at)?;
            items.write(
                "UPDATE sync_conflicts SET settled_at = ?2 WHERE id = ?1",
                params![question.0 as i64, at as i64],
            )?;
            items.known(asked.item)
        })
    }
}

/// The changes that give the item what's taken from the tracker, over what it has.
fn taking(ours: &Ours, take: Take) -> Vec<(Field, ItemChange)> {
    let Take {
        title,
        text,
        priority,
        state,
    } = take;
    let by = Mover::Tracker;
    [
        title.map(|to| (Field::Title, retitle(ours, to))),
        text.map(|to| (Field::Text, reword(ours, to, Revision::Tracker))),
        priority.map(|priority| (Field::Priority, ItemChange::Priority(priority))),
        state.map(|to| (Field::Status, ItemChange::State { to, by })),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn retitle(ours: &Ours, to: String) -> ItemChange {
    let from = ours.title.clone();
    ItemChange::Title(Edit { from, to })
}

fn reword(ours: &Ours, to: String, revision: Revision) -> ItemChange {
    let from = ours.text.clone();
    let edit = Edit { from, to };
    ItemChange::Text { edit, revision }
}

/// `bytes` as a random UUID, which Linear takes as an issue's own ID.
fn uuid(mut bytes: [u8; 16]) -> String {
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    [&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]].join("-")
}

fn field_name(field: Field) -> &'static str {
    match field {
        Field::Title => "title",
        Field::Text => "text",
        Field::Status => "status",
        Field::Priority => "priority",
    }
}

fn field_named(name: &str) -> Option<Field> {
    [Field::Title, Field::Text, Field::Status, Field::Priority]
        .into_iter()
        .find(|field| field_name(*field) == name)
}

impl Items<'_> {
    // ───── When a field was changed in Piton ─────

    /// `field` of `item` was changed in Piton at `at`. Kept for its copies, also while their tracker is disconnected.
    pub(in crate::state) fn edited(&self, item: ItemId, field: Field, at: u64) -> Result<()> {
        self.write(
            "UPDATE remote_items SET edited = json_set(edited, '$.' || ?2, ?3) WHERE item = ?1 AND retired IS NOT 'replaced'",
            params![item.0 as i64, field_name(field), at as i64],
        )
        .map(drop)
    }

    /// Runs `change`, which may move `item`'s state, its attempts, or their pull requests, and notes when the Status that's
    /// worked out from them changes.
    pub(in crate::state) fn may_move_status<T>(
        &self,
        item: ItemId,
        at: u64,
        change: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let has_copy: bool = self.sql(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM remote_items WHERE item = ?1)",
            params![item.0 as i64],
            |row| row.get(0),
        ))?;
        if !has_copy {
            return change();
        }
        let status = || -> Result<_> {
            let state = self.known(item)?.state.state();
            Ok(worked_out(state, &self.attempts("item = ?1", item.0)?))
        };
        let before = status()?;
        let done = change()?;
        if status()? != before {
            self.edited(item, Field::Status, at)?;
        }
        Ok(done)
    }

    // ───── Rows ─────

    fn json(&self, value: &impl Serialize) -> Result<String> {
        serde_json::to_string(value).map_err(|e| self.corrupt(e.to_string()))
    }

    fn parsed<T: DeserializeOwned>(&self, copy: i64, what: &str, kept: &str) -> Result<T> {
        serde_json::from_str(kept).map_err(|e| self.corrupt(format!("copy {copy}: {what}: {e}")))
    }

    /// The row `id`, when it's an item's.
    fn copy(&self, id: i64) -> Result<Option<Copy>> {
        let row = self.sql(
            self.conn
                .query_row(
                    "SELECT item, remote_id, token, creation, sending, agreed, edited, status_written_at, \
                     status_repeated, read_at FROM remote_items WHERE id = ?1 AND item IS NOT NULL",
                    params![id],
                    |row| {
                        Ok((
                            (row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?),
                            (row.get::<_, Option<String>>(2)?, row.get::<_, Option<String>>(3)?),
                            row.get::<_, Option<String>>(4)?,
                            (row.get::<_, String>(5)?, row.get::<_, String>(6)?),
                            (row.get::<_, Option<i64>>(7)?, row.get::<_, bool>(8)?),
                            row.get::<_, i64>(9)?,
                        ))
                    },
                )
                .optional(),
        )?;
        let Some(((item, issue), (token, creation), sending, (agreed, edited), (written_at, repeated), read_at)) = row
        else {
            return Ok(None);
        };
        let saved = match (creation.as_deref(), sending) {
            (None, None) => Saved::Nothing,
            (None, Some(write)) => Saved::Write(self.parsed(id, "its write", &write)?),
            (Some(creation @ ("sending" | "unsure")), Some(saved)) => Saved::Creation {
                creation: self.parsed(id, "its creation", &saved)?,
                unsure: creation == "unsure",
            },
            (Some(_), _) => return Err(self.corrupt(format!("copy {id}: its creation"))),
        };
        let issue = issue
            .map(|issue| {
                TrackerItemId::parse(&issue).ok_or_else(|| self.corrupt(format!("copy {id}: its issue {issue:?}")))
            })
            .transpose()?;
        Ok(Some(Copy {
            id,
            item: ItemId(item as u64),
            issue,
            token,
            saved,
            agreed: self.parsed(id, "what's agreed", &agreed)?,
            edited: self.parsed(id, "when it was edited", &edited)?,
            watch: written_at.map(|at| StatusWatch {
                written_at: at as u64,
                repeated,
            }),
            read_at: read_at as u64,
        }))
    }

    fn keep_copy(
        &self,
        copy: i64,
        agreed: &Agreed,
        watch: Option<StatusWatch>,
        write: Option<&Write>,
        read_at: u64,
    ) -> Result<()> {
        self.write(
            "UPDATE remote_items SET agreed = ?2, sending = ?3, status_written_at = ?4, status_repeated = ?5, \
             read_at = ?6, gone_at = NULL WHERE id = ?1",
            params![
                copy,
                self.json(agreed)?,
                write.map(|write| self.json(write)).transpose()?,
                watch.map(|watch| watch.written_at as i64),
                watch.is_some_and(|watch| watch.repeated),
                read_at as i64
            ],
        )
        .map(drop)
    }

    /// Whether `copy` belongs to the connection `through`, and that still lasts.
    fn holds(&self, copy: i64, through: Period) -> Result<bool> {
        self.sql(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM remote_items r JOIN trackers t ON t.id = r.tracker WHERE r.id = ?1 \
             AND t.id = ?2 AND t.times = ?3 AND t.disconnected_at IS NULL AND r.retired IS NULL)",
            params![copy, through.tracker.0 as i64, through.nth],
            |row| row.get(0),
        ))
    }

    /// Whether `item` has a live copy, also one whose creation isn't confirmed.
    pub(super) fn has_copy(&self, item: ItemId) -> Result<bool> {
        self.sql(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM remote_items WHERE item = ?1 AND retired IS NULL)",
            params![item.0 as i64],
            |row| row.get(0),
        ))
    }

    fn ours(&self, item: &Item, edited: Edited) -> Result<Ours> {
        let attempts = self.attempts("item = ?1", item.id.0)?;
        let state = item.state.state();
        Ok(Ours {
            title: item.title.clone(),
            text: item.text.text.clone(),
            state,
            status: worked_out(state, &attempts),
            worked_on: attempts.iter().any(|attempt| attempt.live()),
            priority: item.priority.map(|priority| priority.0),
            edited,
        })
    }

    /// Makes a change that came from the tracker. None: the item's rules refuse it, and nothing changed.
    fn took(&self, item: ItemId, change: ItemChange, rules: &ItemRules, at: u64) -> Result<Option<Item>> {
        self.sql(self.conn.execute_batch("SAVEPOINT taking"))?;
        match self.change(self.known(item)?, change, rules, at) {
            Ok(item) => {
                self.sql(self.conn.execute_batch("RELEASE taking"))?;
                Ok(Some(item))
            }
            Err(ItemError::Refused(_)) => {
                self.sql(self.conn.execute_batch("ROLLBACK TO taking; RELEASE taking"))?;
                Ok(None)
            }
            Err(error @ ItemError::State(_)) => Err(error),
        }
    }

    /// The issue of `read`, whose title has to be kept already.
    fn became_known(&self, read: &LiveRead<'_>, at: u64) -> Result<()> {
        self.know(read, Standing::Open, at).map(drop)
    }

    // ───── Questions ─────

    fn ask(&self, copy: i64, item: &Item, question: &Question, at: u64) -> Result<QuestionId> {
        let versions = match question {
            Question::Title(versions) | Question::Text(versions) => self.json(versions)?,
            Question::Status(versions) => self.json(versions)?,
            Question::Priority(versions) => self.json(versions)?,
        };
        self.write(
            "INSERT INTO sync_conflicts (remote_item, project, field, versions, found_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                copy,
                item.project.0 as i64,
                field_name(question.field()),
                versions,
                at as i64
            ],
        )?;
        Ok(QuestionId(self.conn.last_insert_rowid() as u64))
    }

    fn open_fields(&self, copy: i64) -> Result<Vec<Field>> {
        self.rows(
            "SELECT field FROM sync_conflicts WHERE remote_item = ?1 AND settled_at IS NULL",
            params![copy],
            |row| row.get::<_, String>(0),
        )?
        .into_iter()
        .map(|name| field_named(&name).ok_or_else(|| self.corrupt(format!("copy {copy}: a question about {name:?}"))))
        .collect()
    }

    fn questions(&self, filter: &str, id: i64) -> Result<Vec<OpenQuestion>> {
        self.rows(
            &format!(
                "SELECT c.id, r.item, c.field, c.versions, c.found_at, r.id FROM sync_conflicts c \
                 JOIN remote_items r ON r.id = c.remote_item WHERE {filter} ORDER BY c.id"
            ),
            params![id],
            |row| {
                Ok((
                    QuestionId(row.get::<_, i64>(0)? as u64),
                    ItemId(row.get::<_, i64>(1)? as u64),
                    (row.get::<_, String>(2)?, row.get::<_, String>(3)?),
                    row.get::<_, i64>(4)? as u64,
                    row.get::<_, i64>(5)?,
                ))
            },
        )?
        .into_iter()
        .map(|(id, item, (field, versions), found_at, copy)| {
            let what = "a question";
            let question = match field_named(&field) {
                Some(Field::Title) => Question::Title(self.parsed(copy, what, &versions)?),
                Some(Field::Text) => Question::Text(self.parsed(copy, what, &versions)?),
                Some(Field::Status) => Question::Status(self.parsed(copy, what, &versions)?),
                Some(Field::Priority) => Question::Priority(self.parsed(copy, what, &versions)?),
                None => return Err(self.corrupt(format!("copy {copy}: a question about {field:?}"))),
            };
            Ok(OpenQuestion {
                id,
                item,
                question,
                found_at,
            })
        })
        .collect()
    }

    /// A question that waits for its answer, with its copy's row.
    fn open_question(&self, question: QuestionId) -> Result<(i64, OpenQuestion)> {
        let found = self.questions(
            "c.id = ?1 AND c.settled_at IS NULL AND r.retired IS NULL",
            question.0 as i64,
        )?;
        let found = found.into_iter().next().ok_or(ItemRefusal::UnknownQuestion)?;
        let copy = self.sql(self.conn.query_row(
            "SELECT remote_item FROM sync_conflicts WHERE id = ?1",
            params![question.0 as i64],
            |row| row.get(0),
        ))?;
        Ok((copy, found))
    }
}

#[cfg(test)]
mod tests;
