//! What an agent changes of its project's work ([`OwnChange`]), one tool call at a time. Every name in it is looked up through
//! [`OwnWork`] first: the item, its parent, its neighbor in the order, a blocker, a comment. Then the operations the user's
//! changes from an app go through (`work_changes.rs`) apply it, with the project's rules, all of it or nothing.
//!
//! - **Words replace only what the agent read:** it gives the version ([`version_of`]) it saw, and another one is refused. So an
//!   answer has a version only beside the words it's of, or for the agent's own.
//! - **The user's decision is said,** never guessed: what only they decide is refused without it.
//! - **Files first:** before an attempt's stage moves or its item is closed, what's in its folder is saved.

use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{
    Daemon,
    own_work::{OwnWork, OwnWorkRefusal, Result, failed},
    stages::would_ship,
    work_changes::Side,
};
use crate::{
    project::shipped::ReadyContent,
    session::{Record, SessionKey, lock, now_ms},
    state::State,
    work::{
        Attempt, AttemptBranches, AttemptChange, Beside, BlockedBy, BlockerChange, Comment, CommentAuthor, CommentId,
        Edit, Item, ItemChange, ItemId, ItemKind, ItemNumber, ItemRefusal, ItemRules, ItemState, Mover, NewBlocker,
        NewItem, Revision, TaskKind, Writer, WrittenWith, same_label,
    },
};

/// The harness an agent's words are marked with.
const HARNESS: &str = "Pi";

/// One change an agent asks for, its names as it wrote them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnChange {
    Create(NewOwnItem),
    Edit(OwnEdit),
    Comment {
        item: ItemNumber,
        words: Words,
    },
    EditComment {
        item: ItemNumber,
        /// Its place on the item, 1 the oldest.
        comment: u32,
        version: String,
        words: Words,
    },
    Stage {
        item: ItemNumber,
        /// Needed only when several are under way.
        attempt: Option<u32>,
        to: OwnStage,
    },
    Waive {
        item: ItemNumber,
        on_users_word: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOwnItem {
    pub title: String,
    pub kind: ItemKind,
    pub words: Words,
    pub state: ItemState,
    /// By its name.
    pub priority: Option<String>,
    pub parent: Option<ItemNumber>,
    pub labels: Vec<String>,
    pub blocked_by: Vec<ItemNumber>,
    pub on_users_word: bool,
}

/// What becomes different of an item. None: it stays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnEdit {
    pub item: ItemNumber,
    /// Of the title and text the agent read.
    pub version: Option<String>,
    pub title: Option<String>,
    pub words: Option<Words>,
    pub kind: Option<TaskKind>,
    pub state: Option<ItemState>,
    pub priority: Option<Setting<String>>,
    pub parent: Option<Setting<ItemNumber>>,
    pub add_labels: Vec<String>,
    pub remove_labels: Vec<String>,
    pub add_blocked_by: Vec<ItemNumber>,
    /// As reading the item named them.
    pub remove_blocked_by: Vec<String>,
    pub place: Option<(Side, ItemNumber)>,
    pub on_users_word: bool,
}

/// A value, or that there's none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setting<T> {
    Clear,
    To(T),
}

/// A text, and whether it's the user's own, unchanged and in full.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Words {
    pub text: String,
    pub users_own: bool,
}

/// Where an agent can move live work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnStage {
    Planning,
    Implementing,
    Ready,
}

/// What was changed, for the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnChanged {
    Item {
        item: ItemNumber,
        /// Of its title and text, when the agent wrote one of them now: it read the other. Otherwise someone may have changed
        /// them since it read them, and a new version would let it write over that.
        version: Option<String>,
    },
    Comment {
        item: ItemNumber,
        comment: u32,
        version: String,
    },
}

/// A short hash of `words`: an edit names the one it was written from.
pub fn version_of(words: &[&str]) -> String {
    let mut hash = Sha256::new();
    for words in words {
        hash.update((words.len() as u64).to_le_bytes());
        hash.update(words);
    }
    hash.finalize()
        .iter()
        .take(5)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Of an item's title and text.
pub fn item_version(item: &Item) -> String {
    version_of(&[&item.title, &item.text.text])
}

pub fn comment_version(comment: &Comment) -> String {
    version_of(&[&comment.text])
}

impl Words {
    fn writer(&self, with: &WrittenWith) -> Writer {
        match self.users_own {
            true => Writer::User,
            false => Writer::Agent(with.clone()),
        }
    }

    fn author(&self, with: &WrittenWith) -> CommentAuthor {
        match self.users_own {
            true => CommentAuthor::User,
            false => CommentAuthor::Agent(with.clone()),
        }
    }

    fn revision(&self, with: &WrittenWith) -> Revision {
        match self.users_own {
            true => Revision::Relayed,
            false => Revision::Agent(with.clone()),
        }
    }
}

/// Whose decision a change is.
fn decided(on_users_word: bool) -> Mover {
    match on_users_word {
        true => Mover::User,
        false => Mover::Agent,
    }
}

/// What the agent does about `refusal`, after its words; empty when those say enough.
pub(super) fn next_step(refusal: &ItemRefusal) -> &'static str {
    match refusal {
        ItemRefusal::OnlyUserFinishes | ItemRefusal::OnlyUserWaives => ": ask them, and then pass on_users_word",
        ItemRefusal::NotMerged | ItemRefusal::NothingMerged => {
            ": a merge finishes it, or the user says that it's done, and you pass on_users_word"
        }
        ItemRefusal::UsersComment | ItemRefusal::PersonsComment { .. } => ": add a comment of your own",
        ItemRefusal::WorkedOn => ". Canceling the item drops that work, so ask the user first",
        ItemRefusal::UnknownProject { .. }
        | ItemRefusal::UnknownItem
        | ItemRefusal::UnknownComment
        | ItemRefusal::EmptyTitle
        | ItemRefusal::TitleNotOneLine
        | ItemRefusal::EmptyComment
        | ItemRefusal::AnotherProjectsRules { .. }
        | ItemRefusal::Changed { .. }
        | ItemRefusal::NotATask
        | ItemRefusal::UnknownPriority { .. }
        | ItemRefusal::AnotherProject
        | ItemRefusal::TakesNoParent { .. }
        | ItemRefusal::ReviewAsParent
        | ItemRefusal::OwnParent
        | ItemRefusal::TooDeep
        | ItemRefusal::NotALabel
        | ItemRefusal::LabelNotForItem { .. }
        | ItemRefusal::KindLabel { .. }
        | ItemRefusal::OnlyOneLabel { .. }
        | ItemRefusal::BesideItself
        | ItemRefusal::UnknownAttempt
        | ItemRefusal::UnknownDelivery
        | ItemRefusal::ItemClosed
        | ItemRefusal::HasKept
        | ItemRefusal::NotLastAttempt
        | ItemRefusal::OneAttemptWithSubtasks
        | ItemRefusal::SeveralAttempts
        | ItemRefusal::PartsAndSubtasks
        | ItemRefusal::AttemptEnded
        | ItemRefusal::AttemptLive
        | ItemRefusal::EmptyBranch
        | ItemRefusal::BranchTaken { .. }
        | ItemRefusal::BranchesFixed
        | ItemRefusal::OnlyTasksHaveParts
        | ItemRefusal::AlreadySubmitted
        | ItemRefusal::DeliveryUnderWay
        | ItemRefusal::PartWithoutTitle
        | ItemRefusal::WholeWithTitle
        | ItemRefusal::DeliveryMerged
        | ItemRefusal::DeliveryDropped
        | ItemRefusal::PullRequestTaken { .. }
        | ItemRefusal::UnknownRound
        | ItemRefusal::UnknownReviewer { .. }
        | ItemRefusal::ReviewerEnded
        | ItemRefusal::NoReport
        | ItemRefusal::NewReviewWithoutReason
        | ItemRefusal::FixesNotVerified { .. }
        | ItemRefusal::ReviewFinished { .. }
        | ItemRefusal::BetweenParts
        | ItemRefusal::UnknownFinding { .. }
        | ItemRefusal::AnsweredTwice { .. }
        | ItemRefusal::ResponseWithoutWhy { .. }
        | ItemRefusal::BlocksItself
        | ItemRefusal::UnknownIssue
        | ItemRefusal::NoTracker
        | ItemRefusal::ConnectionChanged
        | ItemRefusal::NotOnTracker
        | ItemRefusal::IssueTaken
        | ItemRefusal::LinkSetAside
        | ItemRefusal::HasCopy
        | ItemRefusal::NothingUnsure
        | ItemRefusal::UnknownQuestion
        | ItemRefusal::QuestionChanged
        | ItemRefusal::NotWords => "",
    }
}

impl Daemon {
    /// Applies what session `key`'s agent asks for. Reads the project's settings and saves work folders: call it from a
    /// blocking task.
    pub fn change_own_work(&self, key: SessionKey, change: OwnChange) -> Result<OwnChanged> {
        let own = self.own_work(key)?;
        let record = self.records.get(key).ok_or(OwnWorkRefusal::SessionGone)?;
        let model = record.model.as_ref();
        let model = model.ok_or_else(|| failed("Piton doesn't know yet which model this session runs: try again"))?;
        let with = WrittenWith {
            harness: HARNESS.into(),
            model: model.model.pattern(),
        };
        let rules = own.rules(self).map_err(failed)?;
        match &change {
            OwnChange::Stage { item, attempt, to } => {
                let attempt = own.live_attempt(*item, *attempt)?;
                self.save_work_files(attempt.id).map_err(failed)?;
                let change = match to {
                    OwnStage::Planning => AttemptChange::Plan,
                    OwnStage::Implementing => AttemptChange::Implement,
                    OwnStage::Ready => AttemptChange::Report(self.ready_content(&record, &attempt.branches)),
                };
                lock(own.state).change_attempt(attempt.id, change, Mover::Agent, now_ms())?;
                return Ok(OwnChanged::Item {
                    item: *item,
                    version: None,
                });
            }
            OwnChange::Edit(OwnEdit {
                item, state: Some(to), ..
            }) => self.save_before_move(own.item(*item)?.id, *to).map_err(failed)?,
            OwnChange::Edit(OwnEdit { state: None, .. })
            | OwnChange::Create(_)
            | OwnChange::Comment { .. }
            | OwnChange::EditComment { .. }
            | OwnChange::Waive { .. } => {}
        }
        own.apply(change, &rules, &with, now_ms())
    }

    /// What `record`'s checkout would ship when it's on the attempt's own branch. Otherwise it's read later.
    fn ready_content(&self, record: &Record, branches: &AttemptBranches) -> ReadyContent {
        let (name, target) = match branches {
            AttemptBranches::Own { name, target, .. }
            | AttemptBranches::SubtasksIntoUmbrella {
                name: Some(name),
                target,
            } => (name, target),
            AttemptBranches::Unnamed
            | AttemptBranches::SubtasksIntoTarget { .. }
            | AttemptBranches::SubtasksIntoUmbrella { name: None, .. } => return ReadyContent::Unread,
        };
        let shipped = self
            .record_place(record)
            .ok()
            .and_then(|place| would_ship(place.checkout(), target))
            .filter(|shipped| shipped.branch() == Some(name.as_str()));
        match shipped {
            Some(shipped) => ReadyContent::Recorded { shipped },
            None => ReadyContent::Unread,
        }
    }
}

impl OwnWork<'_> {
    /// The attempt at `item` that's under way: the one with this number, or the only one.
    fn live_attempt(&self, item: ItemNumber, attempt: Option<u32>) -> Result<Attempt> {
        let all = self.attempts(item)?;
        if let Some(number) = attempt {
            let found = all.into_iter().find(|its| its.number == number);
            return found.ok_or(OwnWorkRefusal::UnknownAttempt { item, attempt: number });
        }
        let mut live: Vec<Attempt> = all.into_iter().filter(Attempt::live).collect();
        match (live.pop(), live.is_empty()) {
            (None, _) => Err(OwnWorkRefusal::NotStarted { item }),
            (Some(only), true) => Ok(only),
            (Some(last), false) => Err(OwnWorkRefusal::WhichAttempt {
                item,
                attempts: live.iter().chain([&last]).map(|its| its.number).collect(),
            }),
        }
    }

    fn ids(&self, items: &[ItemNumber]) -> Result<Vec<ItemId>> {
        items.iter().map(|item| Ok(self.item(*item)?.id)).collect()
    }

    /// Everything but a stage, which needs the session's checkout.
    fn apply(&self, change: OwnChange, rules: &ItemRules, with: &WrittenWith, at: u64) -> Result<OwnChanged> {
        match change {
            OwnChange::Create(new) => self.create(new, rules, with, at),
            OwnChange::Edit(edit) => self.edit(edit, rules, with, at),
            OwnChange::Comment { item, words } => {
                let id = self.item(item)?.id;
                let author = words.author(with);
                let comment = lock(self.state).add_item_comment(id, author, &words.text, rules, at)?;
                self.commented(item, &comment)
            }
            OwnChange::EditComment {
                item,
                comment,
                version,
                words,
            } => {
                let id = self.comment(item, comment)?.id;
                let what = format!("comment {comment} on {item}");
                let changed = self.edit_comment(id, what, &version, &words, rules, with, at)?;
                self.commented(item, &changed)
            }
            OwnChange::Waive { item, on_users_word } => {
                let id = self.item(item)?.id;
                lock(self.state).change_item_blockers(id, BlockerChange::Waive, decided(on_users_word), at)?;
                Ok(OwnChanged::Item { item, version: None })
            }
            OwnChange::Stage { item, .. } => Err(OwnWorkRefusal::NotStarted { item }),
        }
    }

    fn commented(&self, item: ItemNumber, comment: &Comment) -> Result<OwnChanged> {
        let place = self.comments(item)?.iter().position(|its| its.id == comment.id);
        Ok(OwnChanged::Comment {
            item,
            comment: place.map_or(0, |place| place as u32 + 1),
            version: comment_version(comment),
        })
    }

    #[expect(clippy::too_many_arguments, reason = "one call, split only to read well")]
    fn edit_comment(
        &self,
        id: CommentId,
        what: String,
        version: &str,
        words: &Words,
        rules: &ItemRules,
        with: &WrittenWith,
        at: u64,
    ) -> Result<Comment> {
        let state = lock(self.state);
        let now = state.item_comment(id)?;
        let is = comment_version(&now);
        // Whether the agent may edit it at all comes before whether it's the newest.
        now.author.after(words.revision(with)).map_err(rule)?;
        if is != version.trim() {
            return Err(OwnWorkRefusal::Outdated {
                what,
                now: now.text,
                version: is,
            });
        }
        let edit = Edit {
            from: now.text,
            to: words.text.clone(),
        };
        Ok(state.edit_item_comment(id, edit, words.revision(with), rules, at)?)
    }

    fn create(&self, new: NewOwnItem, rules: &ItemRules, with: &WrittenWith, at: u64) -> Result<OwnChanged> {
        let parent = new.parent.map(|parent| self.item(parent)).transpose()?;
        let blockers = self.ids(&new.blocked_by)?;
        may_label(rules, new.kind, &new.labels, new.on_users_word)?;
        let by = decided(new.on_users_word);
        let item = NewItem {
            project: self.project,
            kind: new.kind,
            title: new.title,
            writer: new.words.writer(with),
            text: new.words.text,
            state: new.state,
            by,
            priority: new.priority.map(|name| priority(rules, &name)).transpose()?,
            parent: parent.map(|parent| parent.id),
            labels: new.labels,
        };
        let state = lock(self.state);
        state.all_or_nothing(|| {
            let item = state.add_item(item, rules, at)?;
            add_blockers(&state, item.id, blockers, by, at)?;
            Ok(OwnChanged::Item {
                item: item.number,
                version: Some(item_version(&item)),
            })
        })
    }

    fn edit(&self, edit: OwnEdit, rules: &ItemRules, with: &WrittenWith, at: u64) -> Result<OwnChanged> {
        let OwnEdit {
            item: number,
            version,
            title,
            words,
            kind,
            state: to,
            priority: new_priority,
            parent,
            add_labels,
            remove_labels,
            add_blocked_by,
            remove_blocked_by,
            place,
            on_users_word,
        } = edit;
        let Item {
            id: item, kind: is_a, ..
        } = self.item(number)?;
        let by = decided(on_users_word);
        let rewrites = title.is_some() || words.is_some();

        // Every name first: one that isn't there refuses the whole call.
        let parent = match parent {
            Some(Setting::To(parent)) => Some(Some(self.item(parent)?.id)),
            Some(Setting::Clear) => Some(None),
            None => None,
        };
        let add_blockers_of = self.ids(&add_blocked_by)?;
        let remove_blockers: Vec<BlockedBy> = remove_blocked_by
            .iter()
            .map(|name| self.blocker(number, name))
            .collect::<Result<_>>()?;
        let beside = match place {
            Some((Side::Above, other)) => Some(Beside::Above(self.item(other)?.id)),
            Some((Side::Below, other)) => Some(Beside::Below(self.item(other)?.id)),
            None => None,
        };
        let new_priority = match new_priority {
            Some(Setting::To(name)) => Some(Some(priority(rules, &name)?)),
            Some(Setting::Clear) => Some(None),
            None => None,
        };
        may_label(rules, is_a, &add_labels, on_users_word)?;
        may_label(rules, is_a, &remove_labels, on_users_word)?;
        // Together: two of a group that allows one would otherwise replace each other.
        let add_labels = rules.labels(is_a, &add_labels).map_err(rule)?;

        // The kind before the labels, which depend on it, and the state last, which may end the work.
        let mut changes: Vec<ItemChange> = Vec::new();
        changes.extend(kind.map(ItemChange::TaskKind));
        changes.extend(new_priority.map(ItemChange::Priority));
        changes.extend(parent.map(ItemChange::Parent));
        changes.extend(remove_labels.into_iter().map(ItemChange::RemoveLabel));
        changes.extend(add_labels.into_iter().map(ItemChange::AddLabel));
        changes.extend(beside.map(ItemChange::Move));
        changes.extend(to.map(|to| ItemChange::State { to, by }));
        if changes.is_empty() && !rewrites && add_blockers_of.is_empty() && remove_blockers.is_empty() {
            return Err(OwnWorkRefusal::NothingToChange);
        }

        let state = lock(self.state);
        state.all_or_nothing(|| {
            if rewrites {
                let now = state.item(item)?.ok_or(OwnWorkRefusal::UnknownItem { item: number })?;
                let is = item_version(&now);
                if version.ok_or(OwnWorkRefusal::NoVersion)?.trim() != is {
                    return Err(OwnWorkRefusal::Outdated {
                        what: number.to_string(),
                        now: format!("{}\n\n{}", now.title, now.text.text),
                        version: is,
                    });
                }
                if let Some(title) = title {
                    let edit = Edit {
                        from: now.title,
                        to: title,
                    };
                    state.change_item(item, ItemChange::Title(edit), rules, at)?;
                }
                if let Some(words) = words {
                    let revision = words.revision(with);
                    let edit = Edit {
                        from: now.text.text,
                        to: words.text,
                    };
                    state.change_item(item, ItemChange::Text { edit, revision }, rules, at)?;
                }
            }
            for blocker in remove_blockers {
                // No session knows its attempt before #1133, which then names it here.
                let remove = BlockerChange::Remove {
                    blocker,
                    by_attempt: None,
                };
                state.change_item_blockers(item, remove, by, at)?;
            }
            add_blockers(&state, item, add_blockers_of, by, at)?;
            for change in changes {
                state.change_item(item, change, rules, at)?;
            }
            let version = match rewrites {
                true => state.item(item)?.as_ref().map(item_version),
                false => None,
            };
            Ok(OwnChanged::Item { item: number, version })
        })
    }
}

fn rule(refusal: ItemRefusal) -> OwnWorkRefusal {
    OwnWorkRefusal::Rule { refusal }
}

fn add_blockers(state: &State, item: ItemId, blockers: Vec<ItemId>, by: Mover, at: u64) -> Result<()> {
    for blocker in blockers {
        state.change_item_blockers(item, BlockerChange::Add(NewBlocker::Item(blocker)), by, at)?;
    }
    Ok(())
}

/// Refuses a gate's label among `names`, for an item of `kind`, without the user's word.
fn may_label(rules: &ItemRules, kind: ItemKind, names: &[String], on_users_word: bool) -> Result<()> {
    match names.iter().find(|name| rules.is_gate(kind, name)) {
        Some(name) if !on_users_word => Err(OwnWorkRefusal::UsersLabel { name: name.clone() }),
        Some(_) | None => Ok(()),
    }
}

/// The place of the Priority called `name`: as it's configured, else in whatever case and with whatever spaces around it.
fn priority(rules: &ItemRules, name: &str) -> Result<u32> {
    let names = rules.priorities();
    let found = names
        .iter()
        .position(|its| its == name)
        .or_else(|| names.iter().position(|its| same_label(its, name)));
    match found {
        Some(index) => Ok(index as u32 + 1),
        None => Err(OwnWorkRefusal::UnknownPriority {
            name: name.to_string(),
            names: names.to_vec(),
        }),
    }
}

#[cfg(test)]
mod tests;
