//! The boards and items' pages that apps have open. Each is a feed (`feed.rs`), worked out once for all of them and again after
//! a commit that changed something of the work (`State::follow_work`): many changes at once make one pass, and with nothing
//! open there's none.
//!
//! **Lock order:** the open feeds', then the state's. Nobody who holds the state's calls anything here.

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

use tokio::sync::{mpsc::UnboundedSender, watch};

use super::{
    Daemon,
    feed::{Feed, Part},
};
use crate::{
    project::identity::ProjectId,
    session::lock,
    state::{Showing, StateError},
    work::{BlockedBy, BoardPart, ItemError, ItemId, ItemRules, PagePart, PageProblem},
};

/// What an app has open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum WatchedWork {
    Board(ProjectId),
    Page(ItemId),
}

enum WorkFeed {
    Board(Feed<BoardPart>),
    Page { feed: Feed<PagePart>, project: ProjectId },
}

impl WorkFeed {
    fn followed(&self) -> bool {
        match self {
            WorkFeed::Board(feed) => feed.followed(),
            WorkFeed::Page { feed, .. } => feed.followed(),
        }
    }

    /// The project it's in, as what it's open as says.
    fn project(&self, what: WatchedWork) -> Option<ProjectId> {
        match (self, what) {
            (WorkFeed::Page { project, .. }, WatchedWork::Page(_)) => Some(*project),
            (WorkFeed::Board(_), WatchedWork::Board(project)) => Some(project),
            (WorkFeed::Board(_), WatchedWork::Page(_)) | (WorkFeed::Page { .. }, WatchedWork::Board(_)) => None,
        }
    }
}

/// A project's rules as they're shown, or why they can't be read, which is why nothing can be changed either.
type ShownRules = Result<Arc<ItemRules>, String>;

#[derive(Default)]
struct Open {
    feeds: BTreeMap<WatchedWork, WorkFeed>,
    /// As read when something of the project was last opened or changed in an app: reading them asks Git.
    rules: BTreeMap<ProjectId, ShownRules>,
}

pub(super) struct WorkFeeds {
    open: Mutex<Open>,
    /// The rules are read again before the next pass: where they came from may be another place, or have another answer.
    reread: AtomicBool,
    /// Up to which count of changes everything was sent.
    sent: watch::Sender<u64>,
}

impl Default for WorkFeeds {
    fn default() -> Self {
        Self {
            open: Mutex::default(),
            reread: AtomicBool::new(false),
            sent: watch::channel(0).0,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum WatchError {
    #[error("there's no such project")]
    NoProject,
    #[error("there's no such item")]
    NoItem,
    #[error(transparent)]
    Work(#[from] ItemError),
}

impl From<StateError> for WatchError {
    fn from(error: StateError) -> Self {
        WatchError::Work(error.into())
    }
}

impl Part for BoardPart {
    fn key(&self) -> String {
        match self {
            BoardPart::Board(_) => "board".into(),
            BoardPart::Card(card) => format!("card/{}", card.id.0),
        }
    }
}

impl Part for PagePart {
    fn key(&self) -> String {
        match self {
            PagePart::Item(_) => "item".into(),
            PagePart::Comment(comment) => format!("comment/{}", comment.id.0),
            PagePart::Attempt(attempt) => format!("attempt/{}", attempt.id.0),
            PagePart::Document(document) => format!("document/{}", document.id.0),
            PagePart::File(file) => format!("file/{}/{}", file.attempt.0, file.path),
            PagePart::Blocker(blocker) => match &blocker.by {
                BlockedBy::Item(item) => format!("blocker/{}", item.0),
                BlockedBy::Issue(issue) => format!("blocker/{issue}"),
            },
            PagePart::Subtasks { .. } => "subtasks".into(),
            PagePart::History { .. } => "history".into(),
        }
    }
}

impl Daemon {
    /// Sends the changes of what's open, from now on.
    pub(super) fn follow_work(self: &Arc<Self>) {
        let daemon = self.clone();
        let mut changes = lock(&self.state).follow_work();
        tokio::spawn(async move {
            while changes.changed().await.is_ok() {
                let count = *changes.borrow_and_update();
                let sending = daemon.clone();
                if let Err(e) = tokio::task::spawn_blocking(move || sending.send_work_changes()).await {
                    crate::log!("work: what changed wasn't sent: {e}");
                }
                daemon.work_feeds.sent.send_replace(count);
            }
        });
    }

    /// Opens a board or a page for the connection of `out`: everything of it, then each change, for as long as `following` is
    /// kept. Reads the project's settings: call it from a blocking task.
    pub fn open_work(
        &self,
        what: WatchedWork,
        following: &Weak<()>,
        out: &UnboundedSender<Arc<str>>,
    ) -> Result<(), WatchError> {
        let project = match what {
            WatchedWork::Board(project) => project,
            WatchedWork::Page(item) => lock(&self.state).item(item)?.ok_or(WatchError::NoItem)?.project,
        };
        let rules = self.item_rules(project).map(Arc::new);
        let mut open = lock(&self.work_feeds.open);
        open.feeds.retain(|_, feed| feed.followed());
        open.rules.insert(project, rules);
        let Open { feeds, rules } = &mut *open;
        match what {
            WatchedWork::Board(_) => {
                let parts = self.board_parts(project, rules)?.ok_or(WatchError::NoProject)?;
                let feed = feeds
                    .entry(what)
                    .or_insert_with(|| WorkFeed::Board(Feed::new("board", ("project", project.0), Vec::new())));
                if let WorkFeed::Board(feed) = feed {
                    feed.replace(parts);
                    feed.follow(following, out);
                }
            }
            WatchedWork::Page(item) => {
                let parts = self.page_parts(item, project, rules)?.ok_or(WatchError::NoItem)?;
                let feed = feeds.entry(what).or_insert_with(|| WorkFeed::Page {
                    feed: Feed::new("item", ("item", item.0), Vec::new()),
                    project,
                });
                if let WorkFeed::Page { feed, .. } = feed {
                    feed.replace(parts);
                    feed.follow(following, out);
                }
            }
        }
        Ok(())
    }

    /// `project`'s rules as they were just read: what's open shows them with its next change.
    pub(super) fn show_rules(&self, project: ProjectId, rules: &Arc<ItemRules>) {
        if let Some(shown) = lock(&self.work_feeds.open).rules.get_mut(&project) {
            *shown = Ok(rules.clone());
        }
    }

    /// A project moved, or the user answered about trust: what's open shows its folder and its settings as they are now. Not with
    /// the state's lock.
    pub(super) fn reread_rules(&self) {
        self.work_feeds.reread.store(true, Ordering::Release);
        lock(&self.state).work_changed();
    }

    fn send_work_changes(&self) {
        if self.work_feeds.reread.swap(false, Ordering::AcqRel) {
            let projects: Vec<ProjectId> = lock(&self.work_feeds.open).rules.keys().copied().collect();
            // They ask Git: nobody waits for the open ones meanwhile.
            for project in projects {
                let rules = self.item_rules(project).map(Arc::new);
                lock(&self.work_feeds.open).rules.insert(project, rules);
            }
        }
        let mut open = lock(&self.work_feeds.open);
        open.feeds.retain(|_, feed| feed.followed());
        let shown: Vec<ProjectId> = open
            .feeds
            .iter()
            .filter_map(|(what, feed)| feed.project(*what))
            .collect();
        open.rules.retain(|project, _| shown.contains(project));
        let Open { feeds, rules } = &mut *open;
        for (what, feed) in feeds.iter_mut() {
            let sent = match (what, feed) {
                (WatchedWork::Board(project), WorkFeed::Board(feed)) => self
                    .board_parts(*project, rules)
                    .map(|parts| parts.map(|parts| feed.replace(parts))),
                (WatchedWork::Page(item), WorkFeed::Page { feed, project }) => self
                    .page_parts(*item, *project, rules)
                    .map(|parts| parts.map(|parts| feed.replace(parts))),
                (WatchedWork::Board(_), WorkFeed::Page { .. }) | (WatchedWork::Page(_), WorkFeed::Board(_)) => Ok(None),
            };
            if let Err(e) = sent {
                crate::log!("work: {what:?} wasn't sent: {e}");
            }
        }
    }

    /// Waits until the apps were sent everything up to the change `count`.
    pub async fn work_sent(&self, count: u64) {
        let mut sent = self.work_feeds.sent.subscribe();
        let _ = sent.wait_for(|sent| *sent >= count).await;
    }

    fn board_parts(
        &self,
        project: ProjectId,
        rules: &BTreeMap<ProjectId, ShownRules>,
    ) -> Result<Option<Vec<BoardPart>>, ItemError> {
        let words = self.config().status_labels.clone();
        lock(&self.state).board(project, showing(project, rules, &words))
    }

    fn page_parts(
        &self,
        item: ItemId,
        project: ProjectId,
        rules: &BTreeMap<ProjectId, ShownRules>,
    ) -> Result<Option<Vec<PagePart>>, ItemError> {
        let words = self.config().status_labels.clone();
        lock(&self.state).item_page(item, showing(project, rules, &words), |attempt| {
            let problems = self.work_files.problems(attempt).into_iter();
            problems
                .map(|problem| PageProblem {
                    path: problem.path,
                    message: problem.message,
                })
                .collect()
        })
    }
}

fn showing<'a>(
    project: ProjectId,
    rules: &'a BTreeMap<ProjectId, ShownRules>,
    words: &'a crate::session::status_labels::StatusLabels,
) -> Showing<'a> {
    let (rules, locked) = match rules.get(&project) {
        Some(Ok(rules)) => (Some(&**rules), None),
        Some(Err(why)) => (None, Some(why.as_str())),
        None => (None, None),
    };
    Showing { rules, locked, words }
}

#[cfg(test)]
mod tests;
