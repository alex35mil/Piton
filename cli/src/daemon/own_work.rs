//! Which of the user's work an agent reaches: its own project's items, with their comments, documents, and attempts. Items
//! have numbers across the whole host, so this is the one way from a session to them ([`OwnWork`]).
//!
//! - **The project comes from the daemon's records** each time it's asked ([`Daemon::agents_project`]), never from what the
//!   agent says or the folder it's in.
//! - **An agent names work as people do:** `P-12`, the number of an attempt at it, a comment's place on it. Each is looked up in
//!   that project, so another project's can't be named. Nothing under `agent/` takes a number of the whole host: a test
//!   fails for a file there that names one of their types.
//! - **What isn't there is refused the same way,** whether nobody has it or another project does.
//!
//! An item never leaves its project, so an answer holds after the look. What an agent changes is `own_work_changes.rs`'s, which
//! looks up every name here first. Access between projects is #1089's.

use std::{collections::HashMap, sync::Mutex};

use super::Daemon;
use crate::{
    project::{SHARED_PATH, identity::ProjectId},
    session::{SessionKey, lock},
    state::{FOUND, State, StateError, Within},
    work::{
        Attempt, AttemptId, BlockedBy, Comment, Hold, Item, ItemError, ItemId, ItemNumber, ItemRefusal, ItemRules,
        ItemState, SeenBlocker, waits,
    },
    work_files::{AttemptFolder, Document},
};

/// The most items a list answers with.
const LISTED: usize = 200;

/// The work of the one project an agent works for. Only [`Daemon::own_work`] makes one.
pub struct OwnWork<'a> {
    pub(super) state: &'a Mutex<State>,
    pub(super) project: ProjectId,
}

/// Why an agent doesn't get what it asked for. The message is for the agent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OwnWorkRefusal {
    #[error("this session is gone")]
    SessionGone,
    /// The Assistant's agent.
    #[error("this agent works for no project, so it has no items")]
    NoProject,
    #[error("this project has no item {item}")]
    UnknownItem { item: ItemNumber },
    #[error("{item} has no attempt {attempt}")]
    UnknownAttempt { item: ItemNumber, attempt: u32 },
    #[error("{item} has no comment {comment}")]
    UnknownComment { item: ItemNumber, comment: u32 },
    /// Also one it has in another project, which has no name here.
    #[error("{item} has no blocker {blocker:?}: read_item says what blocks it")]
    UnknownBlocker { item: ItemNumber, blocker: String },
    /// The words in `now` aren't the ones the agent read.
    #[error(
        "{what} changed since you read it. Put yours together with what's there now, and send that with version {version}. It's now:\n{now}"
    )]
    Outdated { what: String, now: String, version: String },
    #[error("a new title or text needs the version you read: read_item gives it")]
    NoVersion,
    #[error("nothing to change: say what becomes different")]
    NothingToChange,
    #[error("there's no Priority {name:?}: this project has {}", names.join(", "))]
    UnknownPriority { name: String, names: Vec<String> },
    #[error("only the user changes the label {name:?}: ask them, and then pass on_users_word")]
    UsersLabel { name: String },
    #[error("no work on {item} is under way, so it has no stage")]
    NotStarted { item: ItemNumber },
    #[error("several attempts at {item} are under way: say which, one of {}", attempts.iter().map(u32::to_string).collect::<Vec<_>>().join(", "))]
    WhichAttempt { item: ItemNumber, attempts: Vec<u32> },
    /// The items' own rules.
    #[error("{refusal}{}", super::own_work_changes::next_step(refusal))]
    Rule { refusal: ItemRefusal },
    #[error("{message}")]
    Failed { message: String },
}

pub(super) type Result<T> = std::result::Result<T, OwnWorkRefusal>;

impl From<StateError> for OwnWorkRefusal {
    fn from(error: StateError) -> Self {
        failed(error)
    }
}

impl From<ItemError> for OwnWorkRefusal {
    fn from(error: ItemError) -> Self {
        match error {
            ItemError::Refused(refusal) => OwnWorkRefusal::Rule { refusal },
            ItemError::State(error) => failed(error),
        }
    }
}

/// An item as its project's agents see it among the others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnItem {
    pub item: Item,
    pub parent: Option<ItemNumber>,
    /// It's open, and so is something that blocks it.
    pub waits: bool,
}

/// The items an agent looked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnFound {
    pub items: Vec<OwnItem>,
    pub more: More,
}

/// How many more items there are than an answer has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum More {
    Counted(usize),
    /// A search stops at its limit, so there may be.
    Perhaps,
}

/// What blocks an item, as its agent sees it, and how that stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnBlocker {
    pub by: OwnBlockedBy,
    pub hold: Hold,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnBlockedBy {
    Item(ItemNumber),
    /// An issue on a tracker, by its stable ID.
    Issue(String),
    /// Something in another project: nothing more is said of it.
    Elsewhere,
}

impl Daemon {
    /// The work session `key`'s agent reaches.
    pub fn own_work(&self, key: SessionKey) -> Result<OwnWork<'_>> {
        let record = self.records.get(key).ok_or(OwnWorkRefusal::SessionGone)?;
        let project = self.agents_project(&record).map_err(failed)?;
        Ok(OwnWork {
            state: &self.state,
            project: project.ok_or(OwnWorkRefusal::NoProject)?.id,
        })
    }
}

pub(super) fn failed(error: impl std::fmt::Display) -> OwnWorkRefusal {
    OwnWorkRefusal::Failed {
        message: error.to_string(),
    }
}

impl OwnWork<'_> {
    /// What the project's configuration says about its items, or why it can't be read.
    pub fn rules(&self, daemon: &Daemon) -> std::result::Result<ItemRules, String> {
        daemon.item_rules(self.project)
    }

    /// Every item, in the user's order.
    pub fn items(&self) -> Result<Vec<OwnItem>> {
        let (items, blockers) = {
            let state = lock(self.state);
            (
                state.project_items(self.project)?,
                state.project_blockers(self.project)?,
            )
        };
        let numbers: HashMap<ItemId, ItemNumber> = items.iter().map(|item| (item.id, item.number)).collect();
        Ok(items
            .into_iter()
            .map(|item| OwnItem {
                parent: item.parent.and_then(|parent| numbers.get(&parent).copied()),
                waits: item.state.closed_at().is_none()
                    && blockers.get(&item.id).is_some_and(|blockers| waits(blockers)),
                item,
            })
            .collect())
    }

    /// The items in one of `states` and under `parent`, in the user's order; with a `query`, the ones the apps' search finds,
    /// the best first. Without `states`, a list has the open ones and a search all.
    pub fn find(&self, query: &str, states: &[ItemState], parent: Option<ItemNumber>) -> Result<OwnFound> {
        let under = parent.map(|parent| self.item(parent)).transpose()?.map(|item| item.id);
        let mut items = self.items()?;
        if query.trim().is_empty() {
            let open = [ItemState::Backlog, ItemState::Todo, ItemState::InProgress];
            let states = if states.is_empty() { &open } else { states };
            items.retain(|own| {
                states.contains(&own.item.state.state()) && (under.is_none() || own.item.parent == under)
            });
            let more = More::Counted(items.len().saturating_sub(LISTED));
            items.truncate(LISTED);
            return Ok(OwnFound { items, more });
        }
        let within = Within {
            project: Some(self.project),
            states: (!states.is_empty()).then(|| states.to_vec()),
            parent: under,
        };
        let found = lock(self.state).find_items(query, &within)?;
        let more = match found.len() < FOUND {
            true => More::Counted(0),
            false => More::Perhaps,
        };
        let mut by_id: HashMap<ItemId, OwnItem> = items.into_iter().map(|own| (own.item.id, own)).collect();
        let items = found.iter().filter_map(|found| by_id.remove(&found.id)).collect();
        Ok(OwnFound { items, more })
    }

    /// What's right under `item`, in the user's order.
    pub fn subtasks(&self, item: ItemNumber) -> Result<Vec<Item>> {
        let parent = Some(self.item(item)?.id);
        let items = lock(self.state).project_items(self.project)?;
        Ok(items.into_iter().filter(|item| item.parent == parent).collect())
    }

    pub fn item(&self, item: ItemNumber) -> Result<Item> {
        let found = lock(self.state).item_numbered(self.project, item).map_err(failed)?;
        found.ok_or(OwnWorkRefusal::UnknownItem { item })
    }

    /// The number of `id`, which one of the project's items refers to. None for another project's.
    fn number_of(&self, id: ItemId) -> Result<Option<ItemNumber>> {
        let found = lock(self.state).item(id).map_err(failed)?;
        Ok(found
            .filter(|found| found.project == self.project)
            .map(|found| found.number))
    }

    pub fn parent(&self, item: ItemNumber) -> Result<Option<ItemNumber>> {
        match self.item(item)?.parent {
            Some(parent) => self.number_of(parent),
            None => Ok(None),
        }
    }

    /// The item's comments, the oldest first.
    pub fn comments(&self, item: ItemNumber) -> Result<Vec<Comment>> {
        let id = self.item(item)?.id;
        lock(self.state).item_comments(id).map_err(failed)
    }

    /// The item's comment at this place, 1 the oldest. A tracker's comment that comes in later can move the ones after it.
    pub fn comment(&self, item: ItemNumber, comment: u32) -> Result<Comment> {
        let place = (comment as usize).checked_sub(1);
        let found = self.comments(item)?;
        let found = place.and_then(|place| found.into_iter().nth(place));
        found.ok_or(OwnWorkRefusal::UnknownComment { item, comment })
    }

    /// The attempts at the item, the oldest first.
    pub fn attempts(&self, item: ItemNumber) -> Result<Vec<Attempt>> {
        let id = self.item(item)?.id;
        lock(self.state).item_attempts(id).map_err(failed)
    }

    /// The attempt with this number at the item.
    pub fn attempt(&self, item: ItemNumber, attempt: u32) -> Result<AttemptId> {
        let found = self.attempts(item)?.into_iter().find(|its| its.number == attempt);
        found
            .map(|its| its.id)
            .ok_or(OwnWorkRefusal::UnknownAttempt { item, attempt })
    }

    /// The attempt's documents by their paths, as last saved, without the ones whose file was deleted.
    pub fn documents(&self, item: ItemNumber, attempt: u32) -> Result<Vec<Document>> {
        let id = self.attempt(item, attempt)?;
        let state = lock(self.state);
        // A project without a source has no work folders either.
        let Some(source) = state.attempt_source(id).map_err(failed)? else {
            return Ok(Vec::new());
        };
        let documents = state.documents(id, source).map_err(failed)?;
        Ok(documents
            .into_iter()
            .filter(|document| document.removed_at.is_none())
            .collect())
    }

    /// The attempt's work folder, from a checkout's top folder.
    pub fn folder(&self, item: ItemNumber, attempt: u32) -> String {
        format!("{SHARED_PATH}/{}", AttemptFolder { item, attempt }.path())
    }

    /// What blocks the item, finished ones too.
    pub fn blockers(&self, item: ItemNumber) -> Result<Vec<OwnBlocker>> {
        Ok(self.named_blockers(item)?.into_iter().map(|(_, seen)| seen).collect())
    }

    /// What blocks the item, each with its name on the host, which one in another project doesn't get.
    fn named_blockers(&self, item: ItemNumber) -> Result<Vec<(Option<BlockedBy>, OwnBlocker)>> {
        let id = self.item(item)?.id;
        let blockers = lock(self.state).item_blockers(id)?;
        blockers
            .into_iter()
            .map(|blocker| {
                let (named, by) = match blocker.by.seen_in(self.project) {
                    SeenBlocker::Named(BlockedBy::Item(by)) => match self.number_of(by)? {
                        Some(number) => (Some(BlockedBy::Item(by)), OwnBlockedBy::Item(number)),
                        None => (None, OwnBlockedBy::Elsewhere),
                    },
                    SeenBlocker::Named(BlockedBy::Issue(issue)) => {
                        let seen = OwnBlockedBy::Issue(issue.to_string());
                        (Some(BlockedBy::Issue(issue)), seen)
                    }
                    SeenBlocker::Elsewhere => (None, OwnBlockedBy::Elsewhere),
                };
                Ok((named, OwnBlocker { by, hold: blocker.hold }))
            })
            .collect()
    }

    /// The blocker of `item` that [`OwnWork::blockers`] gives this name. Nothing else is taken, so no answer tells of another
    /// name that what's in another project has.
    pub(super) fn blocker(&self, item: ItemNumber, name: &str) -> Result<BlockedBy> {
        let number = ItemNumber::parse(name);
        let found = self.named_blockers(item)?.into_iter().find_map(|(named, seen)| {
            let same = match &seen.by {
                OwnBlockedBy::Item(its) => Some(*its) == number,
                OwnBlockedBy::Issue(its) => its == name.trim(),
                OwnBlockedBy::Elsewhere => false,
            };
            named.filter(|_| same)
        });
        found.ok_or_else(|| OwnWorkRefusal::UnknownBlocker {
            item,
            blocker: name.to_string(),
        })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::path::Path;

    use super::*;
    use crate::{
        project::place::CheckoutPlace,
        work::{
            AttemptBranches, BlockerChange, CommentAuthor, ItemChange, ItemKind, Mover, NewBlocker, NewItem, Writer,
            plain_rules,
        },
        work_files::WorkPath,
    };

    /// Two projects, each with three items of the same numbers. Every text of the second says `theirs`.
    pub struct Host {
        _dir: tempfile::TempDir,
        pub state: Mutex<State>,
        pub projects: [(ProjectId, ItemRules); 2],
        pub items: [Vec<Item>; 2],
    }

    const PLAN: &str = "plan.md";

    fn host() -> Host {
        host_with(plain_rules)
    }

    /// The same, whose projects have the configuration `rules` writes.
    pub fn host_with(rules: fn(&Path) -> ItemRules) -> Host {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        let projects = ["ours", "theirs"].map(|name| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(&path).unwrap();
            let source = CheckoutPlace::at(&path).unwrap().source().to_path_buf();
            (state.project_at(&source).unwrap().unwrap().id, rules(&source))
        });
        let mut items = [Vec::new(), Vec::new()];
        for (whose, ((project, rules), items)) in ["ours", "theirs"].into_iter().zip(projects.iter().zip(&mut items)) {
            for number in 1..=3 {
                let new = NewItem {
                    project: *project,
                    kind: ItemKind::Task { kind: None },
                    title: format!("{whose} {number}"),
                    text: format!("{whose} text"),
                    writer: Writer::User,
                    state: ItemState::Todo,
                    by: Mover::User,
                    priority: None,
                    parent: None,
                    labels: Vec::new(),
                };
                items.push(state.add_item(new, rules, 1).unwrap());
            }
            let first = items[0].id;
            let comment = format!("{whose} comment");
            state
                .add_item_comment(first, CommentAuthor::User, &comment, rules, 1)
                .unwrap();
            let attempt = state
                .start_attempt(first, AttemptBranches::Unnamed, Mover::Agent, 1)
                .unwrap();
            let source = state.attempt_source(attempt.id).unwrap().unwrap();
            let path = WorkPath::parse(PLAN).unwrap();
            state
                .take_in_document(attempt.id, source, &path, &format!("{whose} plan"), 1)
                .unwrap();
        }
        Host {
            _dir: dir,
            state: Mutex::new(state),
            projects,
            items,
        }
    }

    impl Host {
        /// The work of the agents of project `of`.
        pub fn own(&self, of: usize) -> OwnWork<'_> {
            OwnWork {
                state: &self.state,
                project: self.projects[of].0,
            }
        }

        pub fn block(&self, item: ItemId, by: ItemId) {
            let add = BlockerChange::Add(NewBlocker::Item(by));
            lock(&self.state)
                .change_item_blockers(item, add, Mover::User, 2)
                .unwrap();
        }

        pub fn change(&self, whose: usize, item: ItemId, change: ItemChange) {
            lock(&self.state)
                .change_item(item, change, &self.projects[whose].1, 3)
                .unwrap();
        }
    }

    const ONE: ItemNumber = ItemNumber(1);

    #[test]
    fn the_same_names_are_each_projects_own() {
        let host = host();
        for (of, whose) in ["ours", "theirs"].into_iter().enumerate() {
            let own = host.own(of);
            let titles: Vec<String> = own.items().unwrap().into_iter().map(|own| own.item.title).collect();
            assert_eq!(titles, [1, 2, 3].map(|n| format!("{whose} {n}")));
            assert_eq!(own.item(ONE).unwrap().text.text, format!("{whose} text"));
            assert_eq!(own.comments(ONE).unwrap()[0].text, format!("{whose} comment"));
            let documents = own.documents(ONE, 1).unwrap();
            assert_eq!(
                documents.iter().map(|its| its.path.as_str()).collect::<Vec<_>>(),
                [PLAN]
            );
        }
    }

    #[test]
    fn what_another_project_has_is_refused_as_what_nobody_has() {
        let host = host();
        // A fourth item, with an attempt, only in the other project.
        let (theirs, rules) = &host.projects[1];
        let fourth = {
            let state = lock(&host.state);
            let new = NewItem {
                project: *theirs,
                kind: ItemKind::Epic,
                title: "theirs 4".into(),
                text: String::new(),
                writer: Writer::User,
                state: ItemState::Todo,
                by: Mover::User,
                priority: None,
                parent: None,
                labels: Vec::new(),
            };
            let item = state.add_item(new, rules, 2).unwrap();
            state
                .start_attempt(item.id, AttemptBranches::Unnamed, Mover::Agent, 2)
                .unwrap();
            item
        };
        let own = host.own(0);
        // Theirs, the number their item has on the host, and nobody's.
        for item in [fourth.number, ItemNumber(fourth.id.0 as u32), ItemNumber(999)] {
            let unknown = OwnWorkRefusal::UnknownItem { item };
            assert_eq!(own.item(item).unwrap_err(), unknown);
            assert_eq!(own.parent(item).unwrap_err(), unknown);
            assert_eq!(own.comments(item).unwrap_err(), unknown);
            assert_eq!(own.attempts(item).unwrap_err(), unknown);
            assert_eq!(own.attempt(item, 1).unwrap_err(), unknown);
            assert_eq!(own.documents(item, 1).unwrap_err(), unknown);
            assert_eq!(own.blockers(item).unwrap_err(), unknown);
            assert_eq!(own.subtasks(item).unwrap_err(), unknown);
            assert_eq!(own.find("", &[], Some(item)).unwrap_err(), unknown);
            assert_eq!(own.find("ours", &[], Some(item)).unwrap_err(), unknown);
        }
        assert_eq!(own.find("theirs", &[], None).unwrap().items, []);
        for comment in [0, 2, 999] {
            let unknown = OwnWorkRefusal::UnknownComment { item: ONE, comment };
            assert_eq!(own.comment(ONE, comment).unwrap_err(), unknown);
        }
        assert_eq!(own.comment(ONE, 1).unwrap(), own.comments(ONE).unwrap()[0]);
        assert!(matches!(
            own.attempt(ONE, 2),
            Err(OwnWorkRefusal::UnknownAttempt { attempt: 2, .. })
        ));
    }

    #[test]
    fn a_blocker_elsewhere_shows_only_how_it_stands() {
        let host = host();
        let [ours, theirs] = &host.items;
        host.block(ours[0].id, theirs[1].id);
        host.block(ours[0].id, ours[1].id);
        let own = host.own(0);
        let seen = |hold| {
            [
                OwnBlocker {
                    by: OwnBlockedBy::Elsewhere,
                    hold,
                },
                OwnBlocker {
                    by: OwnBlockedBy::Item(ItemNumber(2)),
                    hold: Hold::Waits,
                },
            ]
        };
        assert_eq!(own.blockers(ONE).unwrap(), seen(Hold::Waits));
        for to in [ItemState::Done, ItemState::Canceled] {
            let by = Mover::User;
            host.change(1, theirs[1].id, ItemChange::State { to, by });
            assert_eq!(own.blockers(ONE).unwrap(), seen(Hold::Finished), "{to:?}");
        }
        // The other way round, their agents see as little.
        host.block(theirs[2].id, ours[2].id);
        let blockers = host.own(1).blockers(ItemNumber(3)).unwrap();
        assert_eq!(blockers[0].by, OwnBlockedBy::Elsewhere);
    }

    #[test]
    fn a_parent_is_named_by_its_number() {
        let host = host();
        let ours = &host.items[0];
        host.change(0, ours[2].id, ItemChange::Parent(Some(ours[1].id)));
        let own = host.own(0);
        assert_eq!(own.parent(ItemNumber(3)).unwrap(), Some(ItemNumber(2)));
        assert_eq!(own.parent(ONE).unwrap(), None);
    }

    #[test]
    fn a_list_has_the_open_ones_and_a_search_all() {
        let host = host();
        let ours = &host.items[0];
        host.change(0, ours[2].id, ItemChange::Parent(Some(ours[1].id)));
        host.block(ours[2].id, ours[1].id);
        host.change(
            0,
            ours[0].id,
            ItemChange::State {
                to: ItemState::Canceled,
                by: Mover::User,
            },
        );
        let own = host.own(0);
        let found = |query: &str, states: &[ItemState], parent| -> Vec<u32> {
            let found = own.find(query, states, parent).unwrap();
            assert_eq!(found.more, More::Counted(0));
            found.items.iter().map(|own| own.item.number.0).collect()
        };
        assert_eq!(found("", &[], None), [2, 3]);
        assert_eq!(found(" ", &[ItemState::Canceled], None), [1]);
        assert_eq!(found("", &[], Some(ItemNumber(2))), [3]);
        assert_eq!(found("p-1", &[], None), [1]);
        assert_eq!(found("ours", &[], None).len(), 3);
        assert_eq!(found("ours", &[ItemState::Canceled], None), [1]);
        assert_eq!(found("ours", &[], Some(ItemNumber(2))), [3]);
        let third = own.items().unwrap().pop().unwrap();
        assert_eq!((third.parent, third.waits), (Some(ItemNumber(2)), true));
        host.change(
            0,
            ours[2].id,
            ItemChange::State {
                to: ItemState::Canceled,
                by: Mover::User,
            },
        );
        assert!(!host.own(0).items().unwrap().pop().unwrap().waits, "it's over");
    }

    #[test]
    fn a_long_list_says_how_many_more_there_are() {
        let host = host();
        let (project, rules) = &host.projects[0];
        for _ in 0..LISTED {
            let new = NewItem {
                project: *project,
                kind: ItemKind::Epic,
                title: "more".into(),
                text: String::new(),
                writer: Writer::User,
                state: ItemState::Todo,
                by: Mover::User,
                priority: None,
                parent: None,
                labels: Vec::new(),
            };
            lock(&host.state).add_item(new, rules, 2).unwrap();
        }
        let found = host.own(0).find("", &[], None).unwrap();
        assert_eq!((found.items.len(), found.more), (LISTED, More::Counted(3)));
        let found = host.own(0).find("more", &[], None).unwrap();
        assert_eq!((found.items.len(), found.more), (FOUND, More::Perhaps));
    }

    /// A request with a number of the whole host could name another project's work.
    #[test]
    fn no_request_of_an_agent_takes_a_number_of_the_whole_host() {
        let numbers = [
            "ItemId",
            "AttemptId",
            "CommentId",
            "DeliveryId",
            "DocumentId",
            "ContentId",
        ];
        let mut folders = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src/agent")];
        let mut read = 0;
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                read += 1;
                let text = std::fs::read_to_string(&path).unwrap();
                let named = text
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .find(|word| numbers.contains(word));
                assert_eq!(named, None, "{}: ask `OwnWork` by `P-12` instead", path.display());
            }
        }
        assert!(read > 30, "{read} files");
    }
}
