//! What the apps show of the user's work (`crate::work::Card`, `crate::work::PagePart`), read from the items' tables, their
//! attempts', and their documents', in the order and with the words the apps draw. And finding items by what's typed. It
//! writes nothing: `items.rs` and its siblings do.

use std::collections::{BTreeMap, HashMap, HashSet};

use rusqlite::params;

use super::{
    attempts::stage_named,
    db::State,
    items::{Items, Result, item_kind, item_state},
};
use crate::{
    project::identity::{ProjectId, ProjectRef},
    session::status_labels::StatusLabels,
    work::{
        Attempt, AttemptId, Became, BlockedBy, Blocker, Blocking, BoardHead, BoardPart, Can, Card, Choices, Delivery,
        DeliveryState, FoundItem, Hold, Item, ItemId, ItemKind, ItemLink, ItemNumber, ItemRules, ItemState, Merge,
        PageAttempt, PageBlocker, PageChange, PageComment, PageDelivery, PageDocument, PageFile, PageItem, PagePart,
        PageProblem, PagePullRequest, Priority, Revision, ShownDelivery, ShownPriority, StageName, Subtasks, item_name,
        moves, shown, shown_labels, waits,
    },
};

/// The tables whose changes can change what's shown here. SQLite doesn't tell of the ones without row IDs: labels, a
/// document's revisions, and the files' copies never change without a row of these.
pub(super) const SHOWN: [&str; 12] = [
    "items",
    "comments",
    "attempts",
    "deliveries",
    "pull_requests",
    "blockers",
    "remote_items",
    "tracker_items",
    "sync_conflicts",
    "documents",
    "document_conflicts",
    "item_files",
];

/// The most items a search answers with.
pub const FOUND: usize = 50;

/// Which items a search looks through. None of a kind: whichever.
#[derive(Debug, Clone, Default)]
pub struct Within {
    pub project: Option<ProjectId>,
    pub states: Option<Vec<ItemState>>,
    pub parent: Option<ItemId>,
}

/// What the daemon adds to what the database has: the project's rules, when its configuration can be read, why nothing can
/// be changed when it can't, and the user's words for stages.
#[derive(Clone, Copy)]
pub struct Showing<'a> {
    pub rules: Option<&'a ItemRules>,
    pub locked: Option<&'a str>,
    pub words: &'a StatusLabels,
}

/// An item as others name it, with its project and its page on the tracker.
struct Link {
    project: ProjectId,
    number: ItemNumber,
    reference: Option<String>,
    url: Option<String>,
    item: ItemLink,
    kind: ItemKind,
}

/// An issue that's known and isn't an item.
struct KnownIssue {
    name: String,
    title: String,
    url: Option<String>,
}

impl State {
    /// The board of `project`: everything on it, its cards in no order. None when there's no such project.
    pub fn board(&self, project: ProjectId, showing: Showing<'_>) -> Result<Option<Vec<BoardPart>>> {
        let Some(known) = self.project(project)? else {
            return Ok(None);
        };
        let head = BoardPart::Board(BoardHead {
            project: known,
            choices: Choices::of(showing.rules, showing.words),
            locked: showing.locked.map(str::to_string),
        });
        let cards = self
            .items()
            .cards(project, showing.rules, &self.project_blockers(project)?)?;
        let cards = cards.into_iter().map(BoardPart::Card);
        Ok(Some(std::iter::once(head).chain(cards).collect()))
    }

    /// The page of `item`. `problems` is what isn't saved of an attempt's work folder. None when there's no such item.
    pub fn item_page(
        &self,
        item: ItemId,
        showing: Showing<'_>,
        problems: impl Fn(AttemptId) -> Vec<PageProblem>,
    ) -> Result<Option<Vec<PagePart>>> {
        let Some(item) = self.item(item)? else {
            return Ok(None);
        };
        let Some(project) = self.project(item.project)? else {
            return Ok(None);
        };
        let items = self.items();
        let attempts = self.item_attempts(item.id)?;
        let blockers = self.item_blockers(item.id)?;
        let comments = self.item_comments(item.id)?;
        let mut parts = vec![PagePart::Subtasks {
            items: items
                .links("i.parent = ?1", BY_PLACE, params![item.id.0 as i64])?
                .into_iter()
                .map(|link| link.item)
                .collect(),
        }];
        parts.push(PagePart::History {
            changes: self.page_history(item.id)?,
        });
        for blocker in &blockers {
            parts.extend(items.page_blocker(item.project, blocker, |project| self.project(project))?);
        }
        for attempt in &attempts {
            parts.extend(self.page_files(attempt.id)?);
            parts.push(PagePart::Attempt(page_attempt(attempt, problems(attempt.id))));
        }
        parts.extend(comments.into_iter().map(|comment| {
            PagePart::Comment(PageComment {
                editable: comment.author.after(Revision::UserEdit).is_ok(),
                id: comment.id,
                author: comment.author,
                text: comment.text,
                created_at: comment.created_at,
                edited_at: comment.edited_at,
            })
        }));
        let page = items.page_item(item, project, &attempts, &blockers, showing)?;
        parts.push(PagePart::Item(Box::new(page)));
        Ok(Some(parts))
    }

    /// The items `query` finds `within` some or all, [`FOUND`] at most: first the ones it names, as `P-12`, `p12`, `#12`, `ENG-12`, or `12`,
    /// then the ones with every word in the title, then in the title and the text. Open ones before finished ones, and the
    /// last changed first.
    pub fn find_items(&self, query: &str, within: &Within) -> Result<Vec<FoundItem>> {
        let project = within.project.map(|project| project.0 as i64);
        let query = query.trim().to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let items = self.items();
        let mut all = items.links(
            "(?1 IS NULL OR i.project = ?1) AND (?2 IS NULL OR i.parent = ?2)",
            "i.closed_at IS NOT NULL, i.updated_at DESC, i.id",
            params![project, within.parent.map(|parent| parent.0 as i64)],
        )?;
        if let Some(states) = &within.states {
            all.retain(|link| states.contains(&link.item.state));
        }
        let named = |link: &Link| names(link, &query);
        let titled = |link: &Link| {
            let title = link.item.title.to_lowercase();
            words.iter().all(|word| title.contains(word))
        };
        let mut found: Vec<&Link> = all.iter().filter(|link| named(link)).collect();
        found.extend(all.iter().filter(|link| !named(link) && titled(link)));
        // Texts are long: only when the titles leave room.
        if found.len() < FOUND {
            let has: HashSet<ItemId> = found.iter().map(|link| link.item.id).collect();
            let texts: HashMap<i64, String> = items
                .rows(
                    "SELECT id, title || char(10) || text FROM items WHERE (?1 IS NULL OR project = ?1) AND text <> ''",
                    params![project],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?
                .into_iter()
                .collect();
            let said = |link: &&Link| {
                let Some(text) = texts.get(&(link.item.id.0 as i64)) else {
                    return false;
                };
                let text = text.to_lowercase();
                words.iter().all(|word| text.contains(word))
            };
            let more = all.iter().filter(|link| !has.contains(&link.item.id)).filter(said);
            found.extend(more.take(FOUND - found.len()));
        }
        found.truncate(FOUND);
        let mut projects: HashMap<ProjectId, Option<ProjectRef>> = HashMap::new();
        let mut shown = Vec::new();
        for link in found {
            let project = match projects.get(&link.project) {
                Some(known) => known.clone(),
                None => {
                    let known = self.project(link.project)?;
                    projects.insert(link.project, known.clone());
                    known
                }
            };
            shown.extend(project.map(|project| FoundItem {
                id: link.item.id,
                project,
                name: link.item.name.clone(),
                title: link.item.title.clone(),
                kind: link.kind,
                state: link.item.state,
            }));
        }
        Ok(shown)
    }

    fn page_history(&self, item: ItemId) -> Result<Vec<PageChange>> {
        let states = self.item_history(item)?.into_iter().map(|change| PageChange {
            became: Became::State { state: change.became },
            by: change.by,
            at: change.at,
        });
        let stages = self.attempt_stages(item)?.into_iter().map(|change| PageChange {
            became: Became::Stage {
                attempt: change.attempt,
                stage: change.became,
            },
            by: change.by,
            at: change.at,
        });
        let mut all: Vec<PageChange> = states.chain(stages).collect();
        all.sort_by_key(|change| change.at);
        Ok(all)
    }

    fn page_files(&self, attempt: AttemptId) -> Result<Vec<PagePart>> {
        let documents = match self.attempt_source(attempt)? {
            Some(source) => self.documents(attempt, source)?,
            None => Vec::new(),
        };
        let documents = documents.into_iter().map(|document| {
            PagePart::Document(PageDocument {
                id: document.id,
                attempt,
                path: document.path.to_string(),
                shown: document.shown,
                conflicts: document.conflicts,
                removed_at: document.removed_at,
            })
        });
        let files = self.item_files(attempt)?.into_iter().map(|file| {
            PagePart::File(PageFile {
                attempt,
                path: file.path.to_string(),
                content: file.content.as_str().to_string(),
                size: file.size,
                at: file.at,
                removed_at: file.removed_at,
            })
        });
        Ok(documents.chain(files).collect())
    }
}

/// Whether `query`, in lower case, is what an item is called.
fn names(link: &Link, query: &str) -> bool {
    let number = query.strip_prefix('#').unwrap_or(query);
    let by_reference = link.reference.as_deref().is_some_and(|reference| {
        let reference = reference.to_lowercase();
        reference == query || reference.strip_prefix('#') == Some(number)
    });
    by_reference || ItemNumber::parse(query) == Some(link.number) || query == link.number.0.to_string()
}

fn page_attempt(attempt: &Attempt, problems: Vec<PageProblem>) -> PageAttempt {
    PageAttempt {
        id: attempt.id,
        number: attempt.number,
        stage: attempt.stage.name(),
        branch: attempt.branches.name().map(str::to_string),
        in_parts: match attempt.shipping {
            crate::work::Shipping::Whole => false,
            crate::work::Shipping::InParts => true,
        },
        deliveries: attempt.deliveries.iter().map(page_delivery).collect(),
        started_at: attempt.started_at,
        ended_at: attempt.stage.ended_at(),
        problems,
    }
}

fn page_delivery(delivery: &Delivery) -> PageDelivery {
    let merged = |merge: &Merge| ShownDelivery::Merged {
        commit: merge.commit.clone(),
        at: merge.at,
    };
    PageDelivery {
        position: delivery.position,
        title: delivery.title.clone(),
        branch: delivery.branch.clone(),
        target: delivery.target.clone(),
        state: match &delivery.state {
            DeliveryState::Open => ShownDelivery::Open,
            DeliveryState::Submitted => ShownDelivery::Submitted,
            DeliveryState::Merged(merge) | DeliveryState::MergedAnyway { merge, .. } => merged(merge),
            DeliveryState::Dropped(_) => ShownDelivery::Dropped,
        },
        pull_requests: delivery
            .pull_requests
            .iter()
            .map(|pull| PagePullRequest {
                number: pull.number,
                url: pull.url.clone(),
                title: pull.title.clone(),
                state: pull.read.map(|read| read.state),
                checks: pull.read.and_then(|read| read.checks),
            })
            .collect(),
    }
}

/// A card's row, without what's read for all cards at once.
struct CardRow {
    id: i64,
    number: u32,
    kind: String,
    work: Option<String>,
    title: String,
    state: String,
    priority: Option<u32>,
    rank: String,
    parent: Option<i64>,
    reference: Option<String>,
    url: Option<String>,
}

/// The user's order.
const BY_PLACE: &str = "i.rank, i.id";

/// An item's issue on the tracker its project is connected to, `i` being the item.
const COPY: &str = "LEFT JOIN remote_items r ON r.item = i.id AND r.retired IS NULL \
                    LEFT JOIN tracker_items t ON t.id = r.remote_id";

impl Items<'_> {
    fn cards(
        &self,
        project: ProjectId,
        rules: Option<&ItemRules>,
        blockers: &BTreeMap<ItemId, Vec<Blocker>>,
    ) -> Result<Vec<Card>> {
        let id = params![project.0 as i64];
        let rows = self.rows(
            &format!(
                "SELECT i.id, i.number, i.kind, i.work, i.title, i.state, i.priority, i.rank, i.parent, t.reference, \
                 t.url FROM items i {COPY} WHERE i.project = ?1"
            ),
            id,
            |row| {
                Ok(CardRow {
                    id: row.get(0)?,
                    number: row.get(1)?,
                    kind: row.get(2)?,
                    work: row.get(3)?,
                    title: row.get(4)?,
                    state: row.get(5)?,
                    priority: row.get(6)?,
                    rank: row.get(7)?,
                    parent: row.get(8)?,
                    reference: row.get(9)?,
                    url: row.get(10)?,
                })
            },
        )?;
        let mut labels = HashMap::<i64, Vec<String>>::new();
        for (item, label) in self.rows(
            "SELECT il.item, l.name FROM labels l JOIN item_labels il ON il.label = l.id WHERE l.project = ?1 \
             ORDER BY l.name",
            id,
            |row| Ok((row.get(0)?, row.get(1)?)),
        )? {
            labels.entry(item).or_default().push(label);
        }
        let mut stages = HashMap::<i64, StageName>::new();
        for (item, stage) in self.rows(
            "SELECT item, stage FROM attempts WHERE project = ?1 AND ended_at IS NULL",
            id,
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )? {
            let stage = stage_named(&stage).ok_or_else(|| self.corrupt(format!("item {item}: a stage {stage:?}")))?;
            let furthest = stages.entry(item).or_insert(stage);
            if stage.far() > furthest.far() {
                *furthest = stage;
            }
        }
        let asking: HashSet<i64> = self
            .rows(
                "SELECT r.item FROM sync_conflicts c JOIN remote_items r ON r.id = c.remote_item \
                 WHERE c.project = ?1 AND c.settled_at IS NULL AND r.retired IS NULL AND r.item IS NOT NULL \
                 UNION SELECT d.item FROM document_conflicts c JOIN documents d ON d.id = c.document \
                 WHERE c.settled_at IS NULL AND c.project = ?1",
                id,
                |row| row.get(0),
            )?
            .into_iter()
            .collect();
        let mut names = HashMap::<BlockedBy, String>::new();
        let mut subtasks = HashMap::<i64, Subtasks>::new();
        let mut read = Vec::with_capacity(rows.len());
        for row in rows {
            let wrong = |what: &str| self.corrupt(format!("item {}: {what}", row.id));
            let state = item_state(&row.state).ok_or_else(|| wrong("its state"))?;
            let kind = item_kind(&row.kind, row.work.as_deref()).ok_or_else(|| wrong("its kind"))?;
            if let Some(parent) = row.parent {
                subtasks.entry(parent).or_default().count(state);
            }
            let name = item_name(ItemNumber(row.number), row.reference.as_deref());
            names.insert(BlockedBy::Item(ItemId(row.id as u64)), name.clone());
            read.push((row, state, kind, name));
        }
        read.into_iter()
            .map(|(row, state, kind, name)| {
                let item = ItemId(row.id as u64);
                let stage = stages.get(&row.id).copied();
                let waiting = blockers.get(&item).into_iter().flatten();
                let waiting = waiting.filter(|blocker| blocker.hold == Hold::Waits);
                Ok(Card {
                    id: item,
                    name,
                    url: row.url,
                    title: row.title,
                    kind,
                    column: state,
                    place: row.rank,
                    stage,
                    priority: row.priority.map(|place| ShownPriority::of(Priority(place), rules)),
                    labels: shown_labels(kind, labels.remove(&row.id).unwrap_or_default(), rules),
                    parent: row.parent.map(|parent| ItemId(parent as u64)),
                    waits_for: waiting
                        .map(|blocker| self.blocker_name(&blocker.by, &mut names))
                        .collect::<Result<_>>()?,
                    subtasks: subtasks.get(&row.id).copied(),
                    asks: asking.contains(&row.id),
                    moves: moves(state, stage.is_some()),
                })
            })
            .collect()
    }

    /// What a blocker is called. `names` has the ones known already, and gets the others.
    fn blocker_name(&self, by: &Blocking, names: &mut HashMap<BlockedBy, String>) -> Result<String> {
        let named = by.named();
        if let Some(name) = names.get(&named) {
            return Ok(name.clone());
        }
        let name = match &named {
            BlockedBy::Item(item) => self.link(*item)?.map(|link| link.item.name),
            BlockedBy::Issue(_) => self.known_issue(&named)?.map(|issue| issue.name),
        };
        let name = name.unwrap_or_default();
        names.insert(named, name.clone());
        Ok(name)
    }

    /// The items `filter` takes, in `order`.
    fn links(&self, filter: &str, order: &str, values: impl rusqlite::Params) -> Result<Vec<Link>> {
        self.rows(
            &format!(
                "SELECT i.id, i.project, i.number, i.title, i.state, t.reference, t.url, i.kind, i.work FROM items i \
                 {COPY} WHERE {filter} ORDER BY {order}"
            ),
            values,
            |row| {
                Ok((
                    (row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, u32>(2)?),
                    (row.get::<_, String>(3)?, row.get::<_, String>(4)?),
                    (row.get::<_, Option<String>>(5)?, row.get::<_, Option<String>>(6)?),
                    (row.get::<_, String>(7)?, row.get::<_, Option<String>>(8)?),
                ))
            },
        )?
        .into_iter()
        .map(
            |((id, project, number), (title, state), (reference, url), (kind, work))| {
                let wrong = |what: &str| self.corrupt(format!("item {id}: {what}"));
                let number = ItemNumber(number);
                Ok(Link {
                    project: ProjectId(project as u64),
                    number,
                    item: ItemLink {
                        id: ItemId(id as u64),
                        name: item_name(number, reference.as_deref()),
                        title,
                        state: item_state(&state).ok_or_else(|| wrong("its state"))?,
                    },
                    reference,
                    url,
                    kind: item_kind(&kind, work.as_deref()).ok_or_else(|| wrong("its kind"))?,
                })
            },
        )
        .collect()
    }

    fn link(&self, item: ItemId) -> Result<Option<Link>> {
        Ok(self.links("i.id = ?1", BY_PLACE, params![item.0 as i64])?.pop())
    }

    /// An issue something waits for, by what's kept of it.
    fn known_issue(&self, by: &BlockedBy) -> Result<Option<KnownIssue>> {
        let issue = match by {
            BlockedBy::Issue(issue) => issue.to_string(),
            BlockedBy::Item(_) => return Ok(None),
        };
        let found = self.rows(
            "SELECT reference, title, url FROM tracker_items WHERE id = ?1",
            params![issue],
            |row| {
                Ok(KnownIssue {
                    name: row.get::<_, Option<String>>(0)?.unwrap_or_else(|| issue.clone()),
                    title: row.get(1)?,
                    url: row.get(2)?,
                })
            },
        )?;
        Ok(found.into_iter().next())
    }

    fn page_blocker(
        &self,
        own: ProjectId,
        blocker: &Blocker,
        project: impl Fn(ProjectId) -> std::result::Result<Option<ProjectRef>, super::StateError>,
    ) -> Result<Option<PagePart>> {
        let by = blocker.by.named();
        let (name, title, url, elsewhere, followed) = match &blocker.by {
            Blocking::Item { item, project: its } => {
                let Some(link) = self.link(*item)? else {
                    return Ok(None);
                };
                let elsewhere = match *its == own {
                    true => None,
                    false => project(*its)?.map(|project| project.name),
                };
                (link.item.name, link.item.title, link.url, elsewhere, None)
            }
            Blocking::Issue { followed, .. } => {
                let Some(issue) = self.known_issue(&by)? else {
                    return Ok(None);
                };
                (issue.name, issue.title, issue.url, None, Some(*followed))
            }
        };
        Ok(Some(PagePart::Blocker(PageBlocker {
            by,
            name,
            title,
            project: elsewhere,
            url,
            hold: blocker.hold,
            followed,
        })))
    }

    fn page_item(
        &self,
        item: Item,
        project: ProjectRef,
        attempts: &[Attempt],
        blockers: &[Blocker],
        showing: Showing<'_>,
    ) -> Result<PageItem> {
        let Showing { rules, locked, words } = showing;
        let own = self.link(item.id)?;
        let (reference, url) = own.map(|link| (link.reference, link.url)).unwrap_or_default();
        let parent = match item.parent {
            Some(parent) => self.link(parent)?,
            None => None,
        };
        let stage = shown(attempts).map(|attempt| attempt.stage.name());
        let take_subtasks = match (item.kind, parent.as_ref().map(|parent| parent.kind)) {
            (ItemKind::Review, _) | (ItemKind::Task { .. }, Some(ItemKind::Task { .. } | ItemKind::Review)) => false,
            (ItemKind::Epic, _) | (ItemKind::Task { .. }, None | Some(ItemKind::Epic)) => {
                self.takes_subtasks(&item).is_ok()
            }
        };
        let missing = rules.map(|rules| rules.missing_labels(item.kind, &item.labels));
        let state = item.state.state();
        Ok(PageItem {
            id: item.id,
            project,
            name: item_name(item.number, reference.as_deref()),
            number: item.number.to_string(),
            url,
            missing_labels: missing.unwrap_or_default().into_iter().map(str::to_string).collect(),
            kind: item.kind,
            state,
            stage,
            priority: item.priority.map(|priority| ShownPriority::of(priority, rules)),
            labels: shown_labels(item.kind, item.labels, rules),
            parent: parent.map(|parent| parent.item),
            created_at: item.created_at,
            updated_at: item.updated_at,
            closed_at: item.state.closed_at(),
            choices: Choices::of(rules, words),
            can: Can {
                moves: moves(state, stage.is_some()),
                take_parent: match item.kind {
                    ItemKind::Task { .. } => true,
                    ItemKind::Epic | ItemKind::Review => false,
                },
                take_subtasks,
                waive: waits(blockers),
            },
            locked: locked.map(str::to_string),
            title: item.title,
            text: item.text.text,
            written_with: item.text.written_with,
        })
    }
}

#[cfg(test)]
impl State {
    /// An issue as a read of the tracker leaves it.
    pub(crate) fn know_issue_for_tests(&self, id: &str, reference: &str, title: &str) {
        let sql = "INSERT INTO tracker_items (id, reference, title, url) VALUES (?1, ?2, ?3, ?4) \
                   ON CONFLICT (id) DO UPDATE SET title = ?3";
        let url = format!(
            "https://github.com/acme/app/issues/{}",
            reference.trim_start_matches('#')
        );
        self.conn().execute(sql, params![id, reference, title, url]).unwrap();
    }
}

#[cfg(test)]
mod tests;
