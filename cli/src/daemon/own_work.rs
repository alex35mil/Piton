//! Which of the user's work an agent reaches: its own project's items, with their comments, documents, and attempts. Items
//! have numbers across the whole host, so this is the one way from a session to them ([`OwnWork`]).
//!
//! - **The project comes from the daemon's records** each time it's asked ([`Daemon::agents_project`]), never from what the
//!   agent says or the folder it's in.
//! - **An agent names work as people do:** `P-12`, the number of an attempt at it, a document's path. Each is looked up in
//!   that project, so another project's can't be named. Nothing under `agent/` takes a number of the whole host: a test
//!   fails for a file there that names one of their types.
//! - **What isn't there is refused the same way,** whether nobody has it or another project does.
//!
//! An item never leaves its project, so an answer holds after the look. Access between projects is #1089's.

use std::sync::Mutex;

use super::Daemon;
use crate::{
    project::identity::ProjectId,
    session::{SessionKey, lock},
    state::State,
    work::{Attempt, AttemptId, BlockedBy, Comment, CommentId, Hold, Item, ItemError, ItemId, ItemNumber, SeenBlocker},
    work_files::{Document, WorkPath},
};

/// The work of the one project an agent works for. Only [`Daemon::own_work`] makes one.
pub struct OwnWork<'a> {
    state: &'a Mutex<State>,
    project: ProjectId,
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
    #[error("{item} has no such comment")]
    UnknownComment { item: ItemNumber },
    #[error("attempt {attempt} at {item} has no document {path}")]
    UnknownDocument {
        item: ItemNumber,
        attempt: u32,
        path: WorkPath,
    },
    #[error("{message}")]
    Failed { message: String },
}

type Result<T> = std::result::Result<T, OwnWorkRefusal>;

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

fn failed(error: impl std::fmt::Display) -> OwnWorkRefusal {
    OwnWorkRefusal::Failed {
        message: error.to_string(),
    }
}

impl OwnWork<'_> {
    /// Every item, in the user's order.
    pub fn items(&self) -> Result<Vec<Item>> {
        lock(self.state).project_items(self.project).map_err(failed)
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

    /// One of the item's comments.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the tools that edit one (#1130) are its callers")
    )]
    pub fn comment(&self, item: ItemNumber, comment: CommentId) -> Result<Comment> {
        let found = self.comments(item)?.into_iter().find(|its| its.id == comment);
        found.ok_or(OwnWorkRefusal::UnknownComment { item })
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

    /// The text the document shows.
    pub fn document_text(&self, item: ItemNumber, attempt: u32, path: &WorkPath) -> Result<String> {
        let unknown = || OwnWorkRefusal::UnknownDocument {
            item,
            attempt,
            path: path.clone(),
        };
        let documents = self.documents(item, attempt)?;
        let document = documents.iter().find(|its| its.path == *path).ok_or_else(unknown)?;
        let text = lock(self.state)
            .document_text(document.id, document.shown)
            .map_err(failed)?;
        text.ok_or_else(unknown)
    }

    /// What blocks the item, finished ones too.
    pub fn blockers(&self, item: ItemNumber) -> Result<Vec<OwnBlocker>> {
        let id = self.item(item)?.id;
        let blockers = lock(self.state).item_blockers(id).map_err(|e: ItemError| failed(e))?;
        blockers
            .into_iter()
            .map(|blocker| {
                let by = match blocker.by.seen_in(self.project) {
                    SeenBlocker::Named(BlockedBy::Item(by)) => match self.number_of(by)? {
                        Some(number) => OwnBlockedBy::Item(number),
                        None => OwnBlockedBy::Elsewhere,
                    },
                    SeenBlocker::Named(BlockedBy::Issue(issue)) => OwnBlockedBy::Issue(issue.to_string()),
                    SeenBlocker::Elsewhere => OwnBlockedBy::Elsewhere,
                };
                Ok(OwnBlocker { by, hold: blocker.hold })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::{
        project::place::CheckoutPlace,
        work::{
            AttemptBranches, BlockerChange, CommentAuthor, ItemChange, ItemKind, ItemRules, ItemState, Mover,
            NewBlocker, NewItem, Writer, plain_rules,
        },
    };

    /// Two projects, each with three items of the same numbers. Every text of the second says `theirs`.
    struct Host {
        _dir: tempfile::TempDir,
        state: Mutex<State>,
        projects: [(ProjectId, ItemRules); 2],
        items: [Vec<Item>; 2],
    }

    const PLAN: &str = "plan.md";

    fn host() -> Host {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        let projects = ["ours", "theirs"].map(|name| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(&path).unwrap();
            let source = CheckoutPlace::at(&path).unwrap().source().to_path_buf();
            (state.project_at(&source).unwrap().unwrap().id, plain_rules(&source))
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
        fn own(&self, of: usize) -> OwnWork<'_> {
            OwnWork {
                state: &self.state,
                project: self.projects[of].0,
            }
        }

        fn block(&self, item: ItemId, by: ItemId) {
            let add = BlockerChange::Add(NewBlocker::Item(by));
            lock(&self.state)
                .change_item_blockers(item, add, Mover::User, 2)
                .unwrap();
        }

        fn change(&self, whose: usize, item: ItemId, change: ItemChange) {
            lock(&self.state)
                .change_item(item, change, &self.projects[whose].1, 3)
                .unwrap();
        }
    }

    const ONE: ItemNumber = ItemNumber(1);

    #[test]
    fn the_same_names_are_each_projects_own() {
        let host = host();
        let path = WorkPath::parse(PLAN).unwrap();
        for (of, whose) in ["ours", "theirs"].into_iter().enumerate() {
            let own = host.own(of);
            let titles: Vec<String> = own.items().unwrap().into_iter().map(|item| item.title).collect();
            assert_eq!(titles, [1, 2, 3].map(|n| format!("{whose} {n}")));
            assert_eq!(own.item(ONE).unwrap().text.text, format!("{whose} text"));
            assert_eq!(own.comments(ONE).unwrap()[0].text, format!("{whose} comment"));
            assert_eq!(own.document_text(ONE, 1, &path).unwrap(), format!("{whose} plan"));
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
        let path = WorkPath::parse(PLAN).unwrap();
        // Theirs, the number their item has on the host, and nobody's.
        for item in [fourth.number, ItemNumber(fourth.id.0 as u32), ItemNumber(999)] {
            let unknown = OwnWorkRefusal::UnknownItem { item };
            assert_eq!(own.item(item).unwrap_err(), unknown);
            assert_eq!(own.parent(item).unwrap_err(), unknown);
            assert_eq!(own.comments(item).unwrap_err(), unknown);
            assert_eq!(own.attempts(item).unwrap_err(), unknown);
            assert_eq!(own.attempt(item, 1).unwrap_err(), unknown);
            assert_eq!(own.documents(item, 1).unwrap_err(), unknown);
            assert_eq!(own.document_text(item, 1, &path).unwrap_err(), unknown);
            assert_eq!(own.blockers(item).unwrap_err(), unknown);
        }
        let comment = host.own(1).comments(ONE).unwrap()[0].id;
        for comment in [comment, CommentId(999)] {
            let unknown = OwnWorkRefusal::UnknownComment { item: ONE };
            assert_eq!(own.comment(ONE, comment).unwrap_err(), unknown);
        }
        let mine = own.comments(ONE).unwrap()[0].clone();
        assert_eq!(own.comment(ONE, mine.id).unwrap(), mine);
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
