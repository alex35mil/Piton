//! Items and their copies on a made-up tracker, in a real database: #1091's cases, what its review added, every end of a
//! process between saving, sending, and keeping an answer, and random orders of changes on both sides.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use serde::Deserialize;

use super::{
    Answer, Arrival, Created, Edit, Edited, Field, Found, Item, ItemChange, ItemError, ItemId, ItemRefusal, ItemRules,
    Mover, Period, Question, Reading, Result, Revision, Serialize, Standing, ToCreate, ToWrite, TrackerItemId, Value,
    params,
};
use crate::{
    config::Known,
    project::{
        identity::ProjectId,
        place::{CheckoutPlace, tests::Disk},
        repository::Repository,
        shipped::{Compared, ReadyContent, ShippedContent},
    },
    relations::{Lifecycle, TrackerItem, TrackerItemStatus},
    // As its callers name them, outside this module.
    state::{
        Choice, Decision, Finishing, OpenQuestion, QuestionId, Settling, State, TrustAnswer, TrustKey, TrustRecord,
        TrustRow, Unfinished, UnfinishedKind, export, import,
    },
    sync::{AnsweredText, Change, ChangedBy, Random, Status, StatusRead, TrackerText},
    tracker::connection::{Exchange, Proposal, TrackerPlace, Yes},
    work::{
        AttemptBranches, AttemptChange, AttemptId, Beside, Blocking, DropDelivery, ForgeRepository, FoundPullRequest,
        ItemKind, ItemState, Landed, MergeWay, NewBlocker, NewDelivery, NewItem, NewPullRequest, PullRequestReading,
        RemoteReading, Reopened, TaskKind, Writer, plain_rules,
    },
};

const SECOND: u64 = 1_000;
const MINUTE: u64 = 60 * SECOND;
const TEXT: &str = "one\n\ntwo\n\nthree\n\nfour\n\nfive";

// ───── A made-up tracker, in a file of its own ─────

/// What a tracker is like.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Manners {
    /// It returns `* ` for a list's `- `, as Linear does.
    rewrites: bool,
    /// It says when a Status and a Priority changed, who changed a Status, and what a text was before.
    tells: bool,
    /// An automation makes each issue that Piton cancels Done, a second later.
    automation: bool,
}

const GITHUB: Manners = Manners {
    rewrites: false,
    tells: true,
    automation: false,
};
const LINEAR: Manners = Manners {
    rewrites: true,
    tells: false,
    automation: false,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Issue {
    token: String,
    title: String,
    text: String,
    /// Every text it had before, the oldest first.
    earlier_texts: Vec<String>,
    status: Status,
    status_changed: (u64, String),
    priority: Option<u32>,
    priority_changed: u64,
    created_at: u64,
    changed_at: u64,
}

impl Issue {
    fn rewrite(&mut self, text: String, at: u64) {
        let was = std::mem::replace(&mut self.text, text);
        self.earlier_texts.push(was);
        self.changed_at = at;
    }

    fn move_to(&mut self, status: Status, by: &str, at: u64) {
        self.status = status;
        self.status_changed = (at, by.into());
        self.changed_at = at;
    }

    fn prioritize(&mut self, priority: Option<u32>, at: u64) {
        self.priority = priority;
        self.priority_changed = at;
        self.changed_at = at;
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Tracker {
    file: PathBuf,
    manners: Manners,
    issues: Vec<Issue>,
    writes: u32,
    /// An issue right before Piton's last write to it, and when that was.
    stale: Option<(Issue, u64)>,
}

impl Tracker {
    fn new(dir: &Path, manners: Manners) -> Self {
        let tracker = Tracker {
            file: dir.join("tracker.json"),
            manners,
            issues: Vec::new(),
            writes: 0,
            stale: None,
        };
        tracker.keep();
        tracker
    }

    fn of(dir: &Path) -> Self {
        serde_json::from_slice(&std::fs::read(dir.join("tracker.json")).unwrap()).unwrap()
    }

    fn keep(&self) {
        std::fs::write(&self.file, serde_json::to_vec(self).unwrap()).unwrap();
    }

    fn form(&self, text: &str) -> String {
        match self.manners.rewrites {
            true => {
                let lines = text.split('\n');
                let lines = lines.map(|line| {
                    line.strip_prefix("- ")
                        .map_or_else(|| line.into(), |rest| format!("* {rest}"))
                });
                lines.collect::<Vec<String>>().join("\n")
            }
            false => text.to_string(),
        }
    }

    fn id(at: usize) -> TrackerItemId {
        TrackerItemId::parse(&format!("github:acme/app#{}", at + 1)).unwrap()
    }

    fn issue(&mut self, id: &TrackerItemId) -> &mut Issue {
        let at = (0..self.issues.len()).find(|at| Self::id(*at) == *id).unwrap();
        &mut self.issues[at]
    }

    fn create(&mut self, create: ToCreate, at: u64) -> (TrackerItemId, Created) {
        let ToCreate { token, creation, .. } = create;
        let (title, text) = creation.fields();
        assert!(self.issues.iter().all(|issue| issue.token != token), "created twice");
        let text = self.form(&text);
        self.issues.push(Issue {
            token,
            title,
            text,
            earlier_texts: Vec::new(),
            status: None,
            status_changed: (at, "person".into()),
            priority: None,
            priority_changed: at,
            created_at: at,
            changed_at: at,
        });
        self.writes += 1;
        self.keep();
        (Self::id(self.issues.len() - 1), self.as_created(self.issues.len() - 1))
    }

    fn as_created(&self, at: usize) -> Created {
        let issue = &self.issues[at];
        Created {
            title: issue.title.clone(),
            text: TrackerText::new(&issue.text),
            status: issue.status.clone(),
            priority: issue.priority,
        }
    }

    fn find(&self, token: &str) -> Option<(TrackerItemId, Found)> {
        let at = self.issues.iter().position(|issue| issue.token == token)?;
        let found = Found {
            now: self.as_created(at),
            untouched: self.issues[at].changed_at == self.issues[at].created_at,
            new_status: None,
            new_priority: None,
        };
        Some((Self::id(at), found))
    }

    fn write(&mut self, write: ToWrite, at: u64) -> Answer {
        let (title, text, status, priority) = write.write.fields();
        let text = text.map(|text| self.form(&text));
        let Manners { tells, automation, .. } = self.manners;
        self.stale = Some((self.issue(&write.issue).clone(), at));
        let issue = self.issue(&write.issue);
        let mut answer = Answer::default();
        if let Some(title) = title {
            issue.title = title.clone();
            issue.changed_at = at;
            answer.title = Some(title);
        }
        if let Some(text) = text {
            issue.rewrite(text.clone(), at);
            let before = issue.earlier_texts.last().filter(|_| tells);
            answer.text = Some(AnsweredText {
                text: TrackerText::new(&text),
                overwritten: before.map(|before| TrackerText::new(before)),
            });
        }
        if let Some(status) = status {
            let canceled = status == lifecycle(Lifecycle::Canceled);
            issue.move_to(status, "person", at);
            if canceled && automation {
                issue.move_to(lifecycle(Lifecycle::Done), "automation", at + SECOND);
            }
            answer.status = true;
        }
        if let Some(priority) = priority {
            issue.prioritize(priority, at);
            answer.priority = true;
        }
        self.writes += 1;
        self.keep();
        answer
    }

    fn read(&mut self, id: &TrackerItemId, at: u64) -> Reading {
        let issue = self.issue(id).clone();
        self.reading(&issue, at)
    }

    fn reading(&self, issue: &Issue, at: u64) -> Reading {
        let tells = self.manners.tells;
        let (moved_at, by) = issue.status_changed.clone();
        let by = match by.as_str() {
            _ if !tells => ChangedBy::Unknown,
            "automation" => ChangedBy::Automation,
            _ => ChangedBy::Person,
        };
        Reading {
            at,
            title: Some(issue.title.clone()),
            text: Some(TrackerText::new(&issue.text)),
            status: Some(StatusRead {
                status: issue.status.clone(),
                changed: Change {
                    at: tells.then_some(moved_at),
                    by,
                },
            }),
            priority: Some((issue.priority, tells.then_some(issue.priority_changed))),
        }
    }

    /// What the history of a text says about `sent`, when there's one.
    fn arrival(&mut self, id: &TrackerItemId, sent: Option<&str>) -> Arrival {
        let tells = self.manners.tells;
        let issue = self.issue(id);
        let Some(sent) = sent.filter(|_| tells) else {
            return Arrival::Unknown;
        };
        let texts: Vec<&String> = issue.earlier_texts.iter().chain([&issue.text]).collect();
        match texts.iter().rposition(|text| *text == sent) {
            Some(0) | None => Arrival::DidNot,
            Some(nth) => Arrival::Arrived {
                overwritten: Some(TrackerText::new(texts[nth - 1])),
            },
        }
    }

    /// Someone changes an issue there.
    fn someone(&mut self, id: &TrackerItemId, change: impl FnOnce(&mut Issue)) {
        change(self.issue(id));
        self.keep();
    }
}

fn lifecycle(lifecycle: Lifecycle) -> Status {
    Some(TrackerItemStatus::Lifecycle { lifecycle })
}

// ───── Piton's side, and the syncing #1151 and #1152 will do ─────

/// Where a sync ends, as when the process does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum End {
    BeforeSaving,
    Saved,
    Sent,
}

const ENDS: [End; 3] = [End::BeforeSaving, End::Saved, End::Sent];

#[derive(Debug, PartialEq, Eq)]
struct Ended;

struct Db {
    dir: tempfile::TempDir,
    sync: Sync,
}

struct Sync {
    state: State,
    project: ProjectId,
    rules: ItemRules,
    through: Period,
    tracker: Tracker,
    now: u64,
    /// The sync ends here, by this.
    end: Option<(End, fn())>,
    /// Happens between Piton's read and its write.
    between: Option<Meanwhile>,
}

type Meanwhile = Box<dyn FnOnce(&mut Tracker)>;

fn db(manners: Manners) -> Db {
    let dir = tempfile::tempdir().unwrap();
    Tracker::new(dir.path(), manners);
    let sync = Sync::open(dir.path());
    Db { dir, sync }
}

impl std::ops::Deref for Db {
    type Target = Sync;
    fn deref(&self) -> &Sync {
        &self.sync
    }
}

impl std::ops::DerefMut for Db {
    fn deref_mut(&mut self) -> &mut Sync {
        &mut self.sync
    }
}

impl Db {
    /// The same after a restart of Piton.
    fn reopened(self) -> Db {
        let Db { dir, sync } = self;
        let now = sync.now;
        drop(sync);
        let mut sync = Sync::open(dir.path());
        sync.now = now;
        Db { dir, sync }
    }
}

impl Sync {
    /// The project in `dir`, connected, with the tracker there.
    fn open(dir: &Path) -> Self {
        let state = State::open(&dir.join("piton.db")).unwrap();
        let path = dir.join("app");
        std::fs::create_dir_all(&path).unwrap();
        let source = CheckoutPlace::at(&path).unwrap().source().to_path_buf();
        let project = state.project_at(&source).unwrap().unwrap().id;
        let yes = Yes {
            proposal: Proposal::for_tests(TrackerPlace::github("acme/app")),
            exchange: Exchange::NARROWEST,
        };
        let through = state.connect_tracker(project, &yes, 1).unwrap();
        Sync {
            state,
            project,
            rules: plain_rules(&source),
            through,
            tracker: Tracker::of(dir),
            now: 1_000_000,
            end: None,
            between: None,
        }
    }

    fn wait(&mut self, time: u64) {
        self.now += time;
    }

    fn add(&self, title: &str, text: &str, state: ItemState, priority: Option<u32>) -> ItemId {
        let new = NewItem {
            project: self.project,
            kind: ItemKind::Task { kind: None },
            title: title.into(),
            text: text.into(),
            writer: Writer::User,
            state,
            by: Mover::User,
            priority,
            parent: None,
            labels: Vec::new(),
        };
        self.state.add_item(new, &self.rules, self.now).unwrap().id
    }

    /// An item that's on the tracker, a while ago.
    fn shared(&mut self, state: ItemState) -> ItemId {
        let item = self.add("Fix login", TEXT, state, Some(2));
        self.sync(item);
        self.wait(2 * MINUTE);
        self.quiet(item);
        item
    }

    fn item(&self, item: ItemId) -> Item {
        self.state.item(item).unwrap().unwrap()
    }

    fn change(&self, item: ItemId, change: ItemChange) {
        self.state.change_item(item, change, &self.rules, self.now).unwrap();
    }

    fn retitle(&self, item: ItemId, to: &str) {
        let from = self.item(item).title;
        self.change(item, ItemChange::Title(Edit { from, to: to.into() }));
    }

    fn reword(&self, item: ItemId, to: &str) {
        let from = self.item(item).text.text;
        let edit = Edit { from, to: to.into() };
        let revision = Revision::UserEdit;
        self.change(item, ItemChange::Text { edit, revision });
    }

    fn move_to(&self, item: ItemId, to: ItemState) {
        self.change(item, ItemChange::State { to, by: Mover::User });
    }

    fn start(&self, item: ItemId) -> AttemptId {
        let started = self
            .state
            .start_attempt(item, AttemptBranches::Unnamed, Mover::Agent, self.now);
        started.unwrap().id
    }

    fn attempt(&self, attempt: AttemptId, change: AttemptChange) {
        self.state
            .change_attempt(attempt, change, Mover::Agent, self.now)
            .unwrap();
    }

    fn open_pull_request(&self, attempt: AttemptId, number: u64) {
        let report = AttemptChange::Report(ReadyContent::Unread);
        self.attempt(attempt, report);
        let new = NewDelivery {
            title: None,
            branch: "p-1".into(),
            target: "main".into(),
        };
        self.attempt(attempt, AttemptChange::Deliver(new));
        let delivery = self.state.attempt(attempt).unwrap().unwrap().deliveries[0].id;
        let pull = NewPullRequest {
            repository: ForgeRepository::parse("github:github.com/acme/app").unwrap(),
            number,
            url: "u".into(),
            title: "t".into(),
        };
        self.attempt(attempt, AttemptChange::PullRequest { delivery, pull });
    }

    fn issue_id(&self, item: ItemId) -> TrackerItemId {
        self.state.item_copy(item).unwrap().unwrap()
    }

    fn issue(&mut self, item: ItemId) -> Issue {
        let id = self.issue_id(item);
        self.tracker.issue(&id).clone()
    }

    fn someone(&mut self, item: ItemId, change: impl FnOnce(&mut Issue)) {
        let id = self.issue_id(item);
        self.tracker.someone(&id, change);
    }

    fn someone_moves(&mut self, item: ItemId, to: Lifecycle) {
        let now = self.now;
        self.someone(item, |issue| issue.move_to(lifecycle(to), "person", now));
    }

    fn someone_rewords(&mut self, item: ItemId, from: &str, to: &str) {
        let now = self.now;
        self.someone(item, |issue| issue.rewrite(issue.text.replace(from, to), now));
    }

    fn questions(&self, item: ItemId) -> Vec<OpenQuestion> {
        self.state.open_questions(item).unwrap()
    }

    /// What's asked, as its versions.
    fn asked_text(&self, item: ItemId) -> Option<(String, String)> {
        match self.questions(item).pop()?.question {
            Question::Title(versions) | Question::Text(versions) => Some((versions.ours, versions.theirs)),
            other @ (Question::Status(_) | Question::Priority(_)) => panic!("{other:?}"),
        }
    }

    fn answer(&self, item: ItemId, choice: Choice) -> Result<Item> {
        let asked = self.questions(item).remove(0);
        let seen = self.value(item, asked.question.field());
        self.state
            .answer_question(asked.id, choice, &seen, &self.rules, self.now)
    }

    fn value(&self, item: ItemId, field: Field) -> Value {
        let items = self.state.items();
        items.ours(&self.item(item), Edited::default()).unwrap().value(field)
    }

    fn reach(&mut self, end: End) -> std::result::Result<(), Ended> {
        match self.end {
            Some((at, by)) if at == end => {
                self.end = None;
                by();
                Err(Ended)
            }
            Some(_) | None => Ok(()),
        }
    }

    fn create(&mut self, item: ItemId) -> std::result::Result<(), Ended> {
        self.reach(End::BeforeSaving)?;
        let create = self.state.begin_creation(item, self.through, self.now).unwrap();
        let saved = create.saved;
        self.reach(End::Saved)?;
        let (issue, now) = self.tracker.create(create.open(), self.now);
        self.reach(End::Sent)?;
        self.know(&issue);
        let kept = self
            .state
            .creation_answered(saved, self.through, &issue, now, self.now)
            .unwrap();
        assert!(matches!(kept, Finishing::Kept { unfinished: false, .. }));
        Ok(())
    }

    /// Keeps an issue's title, as a read of one does.
    fn know(&self, issue: &TrackerItemId) {
        let item = TrackerItem {
            id: issue.clone(),
            reference: None,
            title: "Theirs".into(),
            url: None,
        };
        self.state.read_tracker_item(Path::new("/p"), &item, None, 1).unwrap();
    }

    /// Finishes what an earlier sync left.
    fn finish(&mut self, item: ItemId) {
        for left in self.state.unfinished_copies(self.through).unwrap() {
            if left.item != item {
                continue;
            }
            match left.what {
                UnfinishedKind::Creation { token, .. } => match self.tracker.find(&token) {
                    Some((issue, found)) => {
                        self.know(&issue);
                        let (saved, through, now) = (left.saved, self.through, self.now);
                        self.state.creation_found(saved, through, &issue, found, now).unwrap();
                    }
                    None => drop(self.state.creation_not_found(left.saved).unwrap()),
                },
                UnfinishedKind::Write { issue, text } => {
                    let reading = self.tracker.read(&issue, self.now);
                    let arrival = self.tracker.arrival(&issue, text.as_deref());
                    let (saved, through, now) = (left.saved, self.through, self.now);
                    let kept = self
                        .state
                        .write_reread(saved, through, &reading, arrival, &self.rules, now)
                        .unwrap();
                    assert!(matches!(kept, Finishing::Kept { unfinished: false, .. }), "{kept:?}");
                }
            }
        }
    }

    /// Reads the issue, settles, and writes, once. Whether something was written.
    fn round(&mut self, item: ItemId) -> std::result::Result<bool, Ended> {
        self.finish(item);
        if !self.state.items().has_copy(item).unwrap() {
            self.create(item)?;
        }
        let Some(issue) = self.state.item_copy(item).unwrap() else {
            return Ok(false);
        };
        let reading = self.tracker.read(&issue, self.now);
        self.reach(End::BeforeSaving)?;
        let settled = self.settle(&issue, reading);
        let Settling::Settled { send, left, .. } = settled else {
            panic!("{settled:?}")
        };
        assert_eq!(left, []);
        let Some(send) = send else {
            return Ok(false);
        };
        let saved = send.saved;
        self.reach(End::Saved)?;
        if let Some(between) = self.between.take() {
            between(&mut self.tracker);
        }
        let answer = self.tracker.write(send.open(), self.now);
        self.reach(End::Sent)?;
        self.state.write_answered(saved, answer, &self.rules, self.now).unwrap();
        Ok(true)
    }

    fn settle(&self, issue: &TrackerItemId, reading: Reading) -> Settling {
        self.state
            .settle_copy(self.through, issue, reading, &self.rules, self.now)
            .unwrap()
    }

    /// Syncs until nothing is left to write.
    fn sync(&mut self, item: ItemId) {
        for _ in 0..6 {
            if !self.round(item).unwrap() {
                return;
            }
            self.wait(1);
        }
        panic!("it never ends: {:?} {:?}", self.item(item), self.issue(item));
    }

    /// A sync that ends at `end`, and what the tracker had written by then.
    fn sync_ending(&mut self, item: ItemId, end: End) {
        self.end = Some((end, || {}));
        assert_eq!(self.round(item), Err(Ended));
    }

    /// Another sync writes nothing and changes nothing.
    fn quiet(&mut self, item: ItemId) {
        let before = (self.item(item), self.tracker.writes, self.questions(item));
        assert_eq!(self.round(item), Ok(false));
        assert_eq!((self.item(item), self.tracker.writes, self.questions(item)), before);
    }
}

// ───── #1091's cases ─────

#[test]
fn an_item_is_created_and_each_sides_changes_reach_the_other() {
    for manners in [GITHUB, LINEAR] {
        let mut db = db(manners);
        let item = db.add("A", TEXT, ItemState::Todo, Some(2));
        db.sync(item);
        let issue = db.issue(item);
        assert_eq!(
            (issue.title.as_str(), issue.text.as_str(), issue.status, issue.priority),
            ("A", TEXT, lifecycle(Lifecycle::Todo), Some(2))
        );
        assert_eq!(db.tracker.writes, 2, "the issue, and then its fields");
        db.quiet(item);
        db.wait(2 * MINUTE);
        db.quiet(item);

        db.reword(item, &format!("{TEXT}\n\nsix"));
        db.sync(item);
        assert!(db.issue(item).text.ends_with("six"));
        db.someone(item, |issue| issue.title = "  A renamed ".into());
        db.sync(item);
        assert_eq!(db.item(item).title, "A renamed");
        db.quiet(item);

        // Different fields on both sides.
        db.change(item, ItemChange::Priority(Some(1)));
        db.someone(item, |issue| issue.title = "A again".into());
        db.sync(item);
        assert_eq!(
            (db.item(item).title.as_str(), db.issue(item).priority),
            ("A again", Some(1))
        );

        // The same text, in different lines, with a browser's line ends.
        db.reword(item, &TEXT.replace("one", "ONE"));
        db.sync(item);
        db.wait(2 * MINUTE);
        db.reword(item, &TEXT.replace("one", "ONE!"));
        db.someone_rewords(item, "five", "FIVE");
        db.someone(item, |issue| issue.text = issue.text.replace('\n', "\r\n"));
        db.sync(item);
        let both = TEXT.replace("one", "ONE!").replace("five", "FIVE");
        assert_eq!((db.item(item).text.text, db.issue(item).text), (both.clone(), both));
        assert_eq!(db.questions(item), []);
        db.quiet(item);
    }
}

#[test]
fn of_two_changes_of_a_small_field_the_newer_wins_or_the_user_is_asked() {
    for (manners, ours_first) in [(GITHUB, true), (GITHUB, false), (LINEAR, true)] {
        let mut db = db(manners);
        let item = db.shared(ItemState::Todo);
        let ours = |db: &Db| {
            db.move_to(item, ItemState::InProgress);
            db.change(item, ItemChange::Priority(Some(4)));
        };
        let theirs = |db: &mut Db| {
            db.someone_moves(item, Lifecycle::Backlog);
            let now = db.now;
            db.someone(item, |issue| issue.prioritize(Some(1), now));
        };
        if ours_first {
            ours(&db);
        }
        db.wait(SECOND);
        theirs(&mut db);
        db.wait(SECOND);
        if !ours_first {
            ours(&db);
            // A newer change of another field says nothing about these.
            db.wait(SECOND);
            db.someone_rewords(item, "five", "later");
        }
        db.sync(item);
        let now = (db.item(item).state.state(), db.item(item).priority.unwrap().0);
        let there = (db.issue(item).status, db.issue(item).priority);
        match (manners.tells, ours_first) {
            (true, true) => assert_eq!(
                (now, there),
                ((ItemState::Backlog, 1), (lifecycle(Lifecycle::Backlog), Some(1)))
            ),
            (true, false) => assert_eq!(
                (now, there),
                ((ItemState::InProgress, 4), (lifecycle(Lifecycle::InProgress), Some(4)))
            ),
            (false, _) => {
                assert_eq!(
                    (now, there),
                    ((ItemState::InProgress, 4), (lifecycle(Lifecycle::Backlog), Some(1)))
                );
                assert_eq!(db.questions(item).len(), 2);
                db.answer(item, Choice::Theirs).unwrap();
                db.answer(item, Choice::Ours).unwrap();
                db.sync(item);
                let (here, there) = (db.item(item), db.issue(item));
                assert_eq!(there.priority, here.priority.map(|priority| priority.0));
                assert_eq!(db.questions(item), []);
            }
        }
        db.wait(2 * MINUTE);
        db.quiet(item);
    }
}

#[test]
fn an_automation_is_answered_once_and_a_person_is_heard() {
    let mut db = db(Manners {
        automation: true,
        ..GITHUB
    });
    let item = db.shared(ItemState::Todo);
    db.move_to(item, ItemState::Canceled);
    db.sync_ending(item, End::Sent);
    assert_eq!(db.issue(item).status, lifecycle(Lifecycle::Done));
    db.wait(5 * SECOND);
    let writes = db.tracker.writes;
    // Canceled never becomes Done, also when the answer to the write is lost.
    db.sync(item);
    assert_eq!(db.item(item).state.state(), ItemState::Canceled);
    assert_eq!(db.tracker.writes, writes + 1, "written once more");
    db.wait(2 * MINUTE);
    db.quiet(item);
    assert_eq!(db.issue(item).status, lifecycle(Lifecycle::Done), "and then left");
    // Reopened in Piton, it's a new Status to write.
    db.move_to(item, ItemState::Todo);
    db.sync(item);
    assert_eq!(db.issue(item).status, lifecycle(Lifecycle::Todo));
    // A person moves it back at once, to what it was before Piton's write.
    for lost in [false, true] {
        db.wait(2 * MINUTE);
        db.quiet(item);
        db.move_to(item, ItemState::InProgress);
        match lost {
            true => db.sync_ending(item, End::Sent),
            false => db.sync(item),
        }
        db.wait(6 * SECOND);
        db.someone_moves(item, Lifecycle::Todo);
        db.wait(6 * SECOND);
        let writes = db.tracker.writes;
        db.sync(item);
        assert_eq!(
            (db.item(item).state.state(), db.tracker.writes),
            (ItemState::Todo, writes)
        );
    }
}

/// The end of the process before Piton's second try doesn't make the automation's Done count.
#[test]
fn an_automation_doesnt_win_by_a_crash() {
    let mut db = db(Manners {
        automation: true,
        ..GITHUB
    });
    let item = db.shared(ItemState::Todo);
    db.move_to(item, ItemState::Canceled);
    assert_eq!(db.round(item), Ok(true));
    db.wait(5 * SECOND);
    for end in [End::BeforeSaving, End::Saved, End::Saved] {
        db.sync_ending(item, end);
        db = db.reopened();
        db.wait(MINUTE);
    }
    let writes = db.tracker.writes;
    db.sync(item);
    assert_eq!(
        (db.item(item).state.state(), db.tracker.writes),
        (ItemState::Canceled, writes + 1)
    );
}

/// Where the tracker doesn't say who it was, a change right after Piton's write asks, and one that's later doesn't.
#[test]
fn an_unknown_change_right_after_a_status_write_asks() {
    for (after, asks) in [(5 * SECOND, true), (2 * MINUTE, false)] {
        let mut db = db(LINEAR);
        let item = db.shared(ItemState::Todo);
        db.move_to(item, ItemState::InProgress);
        db.sync(item);
        db.wait(after);
        if !asks {
            db.quiet(item);
        }
        db.someone_moves(item, Lifecycle::Done);
        db.sync(item);
        assert_eq!(!db.questions(item).is_empty(), asks);
        let state = match asks {
            true => ItemState::InProgress,
            false => ItemState::Done,
        };
        assert_eq!(db.item(item).state.state(), state);
    }
}

#[test]
fn a_late_answer_isnt_a_change() {
    let mut db = db(LINEAR);
    let item = db.shared(ItemState::Todo);
    let issue = db.issue_id(item);
    let oldest = db.tracker.read(&issue, 0);
    db.retitle(item, "B");
    db.reword(item, &TEXT.replace("one", "ONE"));
    db.sync(item);
    db.wait(5 * SECOND);
    db.retitle(item, "C");
    db.sync(item);
    // Both values from before, also the one from before the earlier write, shown by a read that began only now.
    db.wait(5 * SECOND);
    let late = Reading {
        at: db.now,
        ..oldest.clone()
    };
    let settled = db.settle(&issue, late);
    assert!(matches!(settled, Settling::Settled { send: None, .. }), "{settled:?}");
    assert_eq!(db.item(item).title, "C");
    // A read that began before the write says nothing at all.
    assert_eq!(db.settle(&issue, oldest.clone()), Settling::Outdated);
    // After the minute, someone put it back.
    db.wait(MINUTE);
    db.settle(&issue, Reading { at: db.now, ..oldest });
    assert_eq!(
        (db.item(item).title.as_str(), db.item(item).text.text.as_str()),
        ("Fix login", TEXT)
    );
}

/// A value that may be late isn't written over either: it may be someone's change after all.
#[test]
fn what_may_be_late_waits() {
    let mut db = db(GITHUB);
    let item = db.shared(ItemState::Todo);
    db.retitle(item, "B");
    db.sync(item);
    db.wait(5 * SECOND);
    db.someone(item, |issue| issue.title = "Fix login".into());
    db.retitle(item, "C");
    db.sync(item);
    assert_eq!(
        (db.issue(item).title.as_str(), db.questions(item).len()),
        ("Fix login", 0)
    );
    db.wait(MINUTE);
    db.sync(item);
    assert_eq!(db.asked_text(item), Some(("C".into(), "Fix login".into())));

    // Each value has a minute of its own, whatever Piton wrote since.
    let item = db.shared(ItemState::Todo);
    db.retitle(item, "B");
    db.sync(item);
    db.wait(50 * SECOND);
    db.retitle(item, "C");
    db.sync(item);
    db.wait(30 * SECOND);
    db.someone(item, |issue| issue.title = "Fix login".into());
    db.sync(item);
    assert_eq!(db.item(item).title, "Fix login");
}

#[test]
fn the_same_line_on_both_sides_asks_and_the_answer_settles_it() {
    let (ours, theirs) = (TEXT.replace("two", "two ours"), TEXT.replace("two", "two theirs"));
    let words = TEXT.replace("two", "two of both");
    for (choice, both) in [
        (Choice::Ours, ours.clone()),
        (Choice::Theirs, theirs.clone()),
        (Choice::Words(words.clone()), words),
    ] {
        let mut db = db(GITHUB);
        let item = db.shared(ItemState::Todo);
        db.reword(item, &ours);
        db.retitle(item, "Ours");
        db.someone_rewords(item, "two", "two theirs");
        db.sync(item);
        db = db.reopened();
        db.sync(item);
        assert_eq!(
            (db.item(item).text.text, db.issue(item).text),
            (ours.clone(), theirs.clone())
        );
        assert_eq!(db.issue(item).title, "Ours", "the other fields go on");
        assert_eq!(db.asked_text(item), Some((ours.clone(), theirs.clone())));
        // What they answer about has to be what they saw.
        let asked = db.questions(item).remove(0);
        let stale = Value::Text("older".into());
        let refused = db
            .state
            .answer_question(asked.id, choice.clone(), &stale, &db.rules, db.now);
        assert!(matches!(refused, Err(ItemError::Refused(ItemRefusal::QuestionChanged))));
        db.answer(item, choice).unwrap();
        // What someone added there since goes on top.
        db.someone(item, |issue| issue.text.push_str("\n\nsince"));
        db.sync(item);
        let there = db.issue(item).text;
        assert_eq!(db.item(item).text.text, there);
        assert_eq!(there, format!("{both}\n\nsince"));
        db.wait(2 * MINUTE);
        db.quiet(item);
        let again = db
            .state
            .answer_question(asked.id, Choice::Ours, &stale, &db.rules, db.now);
        assert!(matches!(again, Err(ItemError::Refused(ItemRefusal::UnknownQuestion))));
    }
}

/// Nothing but the values says what to send: no mark is kept.
#[test]
fn edits_without_a_connection_go_out_as_one() {
    let mut db = db(GITHUB);
    let item = db.shared(ItemState::Todo);
    db.reword(item, "first");
    db.reword(item, "second");
    db.sync_ending(item, End::BeforeSaving);
    db = db.reopened();
    assert_eq!(db.state.unfinished_copies(db.through).unwrap(), []);
    let writes = db.tracker.writes;
    db.sync(item);
    assert_eq!(
        (db.issue(item).text.as_str(), db.tracker.writes),
        ("second", writes + 1)
    );
}

#[test]
fn an_edit_between_pitons_read_and_its_write_is_put_back() {
    for lost in [false, true] {
        for (theirs, fits) in [(("five", "five theirs"), true), (("one", "one theirs"), false)] {
            let mut db = db(GITHUB);
            let item = db.shared(ItemState::Todo);
            db.reword(item, &TEXT.replace("one", "one ours"));
            let (issue, now) = (db.issue_id(item), db.now);
            db.between = Some(Box::new(move |tracker| {
                tracker.someone(&issue, |issue| {
                    issue.rewrite(issue.text.replace(theirs.0, theirs.1), now);
                });
            }));
            if lost {
                db.sync_ending(item, End::Sent);
                db = db.reopened();
                db.wait(SECOND);
            }
            db.sync(item);
            let (here, there) = (db.item(item).text.text, db.issue(item).text);
            assert_eq!(here, there);
            assert!(here.contains("one ours"));
            match fits {
                true => assert!(here.contains("five theirs")),
                false => {
                    assert_eq!(db.asked_text(item), Some((here, TEXT.replace("one", "one theirs"))));
                    db.answer(item, Choice::Theirs).unwrap();
                    db.sync(item);
                    assert!(db.issue(item).text.contains("one theirs"));
                }
            }
            db.wait(2 * MINUTE);
            db.quiet(item);
        }
    }
}

#[test]
fn markdown_the_tracker_rewrites_stays_as_it_was_written() {
    let mut db = db(LINEAR);
    let item = db.add("A", "- a\n- b\n\nend", ItemState::Todo, None);
    db.sync(item);
    assert_eq!(db.issue(item).text, "* a\n* b\n\nend");
    db.quiet(item);
    db.wait(2 * MINUTE);
    db.someone_rewords(item, "end", "the end");
    db.reword(item, "- a\n- b\n- c\n\nend");
    db.sync(item);
    assert_eq!(db.item(item).text.text, "- a\n- b\n- c\n\nthe end");
    assert_eq!(db.issue(item).text, "* a\n* b\n* c\n\nthe end");
    db.quiet(item);
}

/// Someone's edit that Piton's write replaced is merged with what was sent, and what the user did since stays.
#[test]
fn an_edit_thats_put_back_doesnt_undo_a_later_one() {
    for lost in [false, true] {
        for (theirs, fits) in [(("five", "five theirs"), true), (("one", "one theirs"), false)] {
            let mut db = db(GITHUB);
            let item = db.shared(ItemState::Todo);
            db.reword(item, &TEXT.replace("one", "one ours"));
            let (issue, now) = (db.issue_id(item), db.now);
            let reading = db.tracker.read(&issue, now);
            let Settling::Settled { send: Some(send), .. } = db.settle(&issue, reading) else {
                panic!()
            };
            db.someone_rewords(item, theirs.0, theirs.1);
            let saved = send.saved;
            let answer = db.tracker.write(send.open(), now);
            // The user takes their line back before the answer is there.
            db.reword(item, TEXT);
            if !lost {
                db.state.write_answered(saved, answer, &db.rules, now).unwrap();
            }
            db = db.reopened();
            db.wait(2 * MINUTE);
            db.sync(item);
            let unseen = TEXT.replace(theirs.0, theirs.1);
            match fits {
                true => {
                    assert_eq!((db.item(item).text.text, db.issue(item).text), (unseen.clone(), unseen));
                }
                false => assert_eq!(db.asked_text(item), Some((TEXT.into(), unseen))),
            }
        }
    }
}

/// Access to an issue can come back. What a write replaced there is still found then.
#[test]
fn a_write_is_finished_once_its_issue_can_be_read_again() {
    let mut db = db(GITHUB);
    let item = db.shared(ItemState::Todo);
    db.reword(item, &TEXT.replace("one", "one ours"));
    let (issue, now) = (db.issue_id(item), db.now);
    let there = issue.clone();
    db.between = Some(Box::new(move |tracker| {
        tracker.someone(&there, |issue| {
            issue.rewrite(issue.text.replace("five", "five theirs"), now)
        });
    }));
    db.sync_ending(item, End::Sent);
    db.wait(SECOND);
    let read = |db: &Db, reading| db.state.read_remote_item(db.through, &issue, reading, db.now).unwrap();
    read(&db, RemoteReading::Gone);
    assert_eq!(db.state.unfinished_copies(db.through).unwrap(), []);
    db.wait(2 * MINUTE);
    read(&db, RemoteReading::Standing(Standing::Open));
    db.sync(item);
    let both = TEXT.replace("one", "one ours").replace("five", "five theirs");
    assert_eq!((db.item(item).text.text, db.issue(item).text), (both.clone(), both));
}

#[test]
fn a_deleted_issue_leaves_the_item() {
    let mut db = db(GITHUB);
    let item = db.shared(ItemState::Todo);
    let issue = db.issue_id(item);
    db.reword(item, "mine");
    db.sync_ending(item, End::Saved);
    db.wait(SECOND);
    db.state
        .read_remote_item(db.through, &issue, RemoteReading::Gone, db.now)
        .unwrap();
    assert_eq!(db.state.unfinished_copies(db.through).unwrap(), []);
    assert_eq!(db.item(item).text.text, "mine");
}

// ───── A lost answer, with changes since ─────

#[test]
fn what_cant_be_known_after_a_lost_answer_is_asked() {
    // Renamed in Piton and sent; then put back here, while someone renamed it there.
    let mut db = db(GITHUB);
    let item = db.shared(ItemState::Todo);
    db.retitle(item, "B");
    db.sync_ending(item, End::Sent);
    db.retitle(item, "Fix login");
    db.someone(item, |issue| issue.title = "C".into());
    db = db.reopened();
    db.sync(item);
    assert_eq!(db.asked_text(item), Some(("Fix login".into(), "C".into())));

    // Someone restored Piton's line and changed another. The history tells, or the user does.
    for manners in [GITHUB, LINEAR] {
        let mut db = self::db(manners);
        let item = db.shared(ItemState::Todo);
        let ours = TEXT.replace("one", "ONE");
        db.reword(item, &ours);
        db.sync_ending(item, End::Sent);
        let theirs = TEXT.replace("five", "FIVE");
        let now = db.now;
        db.someone(item, |issue| issue.rewrite(theirs.clone(), now));
        db.wait(SECOND);
        db = db.reopened();
        db.sync(item);
        match manners.tells {
            true => assert_eq!((db.item(item).text.text, db.questions(item)), (theirs, vec![])),
            false => assert_eq!(db.asked_text(item), Some((ours, theirs))),
        }
    }

    // It never arrived, and someone changed another line: both are kept.
    let mut db = self::db(GITHUB);
    let item = db.shared(ItemState::Todo);
    db.reword(item, &TEXT.replace("one", "ONE"));
    db.sync_ending(item, End::Saved);
    db.someone_rewords(item, "five", "FIVE");
    db.sync(item);
    assert_eq!(db.issue(item).text, TEXT.replace("one", "ONE").replace("five", "FIVE"));
}

/// The reading that finishes a write is the newest there is from then on.
#[test]
fn a_reading_from_before_the_one_that_finished_a_write_is_outdated() {
    let mut db = db(GITHUB);
    let item = db.shared(ItemState::Todo);
    db.retitle(item, "B");
    db.sync_ending(item, End::Saved);
    db.wait(SECOND);
    let (issue, now) = (db.issue_id(item), db.now);
    let earlier = db.tracker.read(&issue, now);
    assert!(matches!(db.settle(&issue, earlier.clone()), Settling::Unfinished(_)));
    db.wait(SECOND);
    db.someone(item, |issue| issue.title = "C".into());
    db.finish(item);
    assert_eq!(db.settle(&issue, earlier), Settling::Outdated);
    db.sync(item);
    assert_eq!(db.asked_text(item), Some(("B".into(), "C".into())));
}

#[test]
fn a_part_of_a_write_can_have_its_answer() {
    let mut db = db(GITHUB);
    let item = db.shared(ItemState::Todo);
    db.retitle(item, "B");
    db.change(item, ItemChange::Priority(Some(1)));
    let issue = db.issue_id(item);
    let now = db.now;
    let reading = db.tracker.read(&issue, now);
    let Settling::Settled { send: Some(send), .. } = db.settle(&issue, reading.clone()) else {
        panic!()
    };
    let title = Answer {
        title: Some("B".into()),
        ..Answer::default()
    };
    let kept = db.state.write_answered(send.saved, title, &db.rules, db.now).unwrap();
    assert!(matches!(kept, Finishing::Kept { unfinished: true, .. }));
    assert_eq!(db.settle(&issue, reading), Settling::Unfinished(send.saved));
    db.wait(SECOND);
    db.sync(item);
    assert_eq!(db.issue(item).priority, Some(1));
    // An answer that comes after all that changes nothing.
    let late = db
        .state
        .write_answered(send.saved, Answer::default(), &db.rules, db.now);
    assert_eq!(late.unwrap(), Finishing::Outdated);
}

// ───── A Status someone set by hand ─────

#[test]
fn a_persons_move_stands_until_pitons_own_status_changes() {
    let mut db = db(GITHUB);
    let item = db.shared(ItemState::Todo);
    let attempt = db.start(item);
    db.sync(item);
    db.wait(2 * MINUTE);
    db.quiet(item);
    db.someone_moves(item, Lifecycle::Todo);
    db.sync(item);
    assert_eq!(db.item(item).state.state(), ItemState::InProgress, "it's worked on");
    db.wait(SECOND);
    db.attempt(attempt, AttemptChange::Implement);
    db.quiet(item);
    db = db.reopened();
    db.quiet(item);
    assert_eq!(db.issue(item).status, lifecycle(Lifecycle::Todo));
    db.open_pull_request(attempt, 1);
    db.sync(item);
    assert_eq!(db.issue(item).status, lifecycle(Lifecycle::InReview));

    // Moved by hand to what Piton then has too.
    let second = db.shared(ItemState::Todo);
    let attempt = db.start(second);
    db.sync(second);
    db.wait(2 * MINUTE);
    db.quiet(second);
    db.someone_moves(second, Lifecycle::InReview);
    db.sync(second);
    let writes = db.tracker.writes;
    db.open_pull_request(attempt, 2);
    db.sync(second);
    assert_eq!(db.tracker.writes, writes);

    // Done and Canceled finish the work, whatever its stage.
    db.wait(2 * MINUTE);
    db.someone_moves(second, Lifecycle::Done);
    db.someone_moves(item, Lifecycle::Canceled);
    db.sync(second);
    db.sync(item);
    assert_eq!(db.item(second).state.state(), ItemState::Done);
    assert_eq!(db.item(item).state.state(), ItemState::Canceled);
    assert!(
        db.state
            .item_attempts(item)
            .unwrap()
            .iter()
            .all(|attempt| !attempt.live())
    );
    // Reopened there, it's open again, and nobody works on it.
    db.wait(SECOND);
    db.someone_moves(item, Lifecycle::Todo);
    db.sync(item);
    assert_eq!(db.item(item).state.state(), ItemState::Todo);
}

#[test]
fn a_move_while_pitons_own_is_unsent_goes_by_the_time_of_the_status() {
    for (theirs_last, there) in [(true, Lifecycle::Todo), (false, Lifecycle::InReview)] {
        let mut db = db(GITHUB);
        let item = db.shared(ItemState::Todo);
        let attempt = db.start(item);
        db.sync(item);
        db.wait(2 * MINUTE);
        db.quiet(item);
        if !theirs_last {
            db.someone_moves(item, Lifecycle::Todo);
            db.wait(SECOND);
        }
        db.open_pull_request(attempt, 1);
        db.wait(SECOND);
        if theirs_last {
            db.someone_moves(item, Lifecycle::Todo);
            db.wait(SECOND);
            // The same Status as before, so not a newer one.
            let shipped = ShippedContent::for_test("p-1", &[]);
            let when = Compared::Launched;
            db.attempt(attempt, AttemptChange::Compared { when, shipped });
        }
        db.sync(item);
        assert_eq!(db.issue(item).status, lifecycle(there));
        db.quiet(item);
    }
}

#[test]
fn a_status_nobody_set_up_changes_nothing() {
    let mut db = db(GITHUB);
    let item = db.shared(ItemState::Todo);
    let qa = Some(TrackerItemStatus::Unmapped { name: "QA".into() });
    let (now, set) = (db.now, qa.clone());
    db.someone(item, |issue| issue.move_to(set, "person", now));
    db.sync(item);
    assert_eq!(
        (db.item(item).state.state(), db.issue(item).status),
        (ItemState::Todo, qa)
    );
    db.quiet(item);
}

/// An issue that has no Status yet gets Piton's. One that someone cleared is their move, and stands.
#[test]
fn a_cleared_status_stands() {
    let mut db = db(GITHUB);
    let item = db.shared(ItemState::Todo);
    assert_eq!(db.issue(item).status, lifecycle(Lifecycle::Todo), "a new one had none");
    let now = db.now;
    db.someone(item, |issue| issue.move_to(None, "person", now));
    db.sync(item);
    assert_eq!(
        (db.item(item).state.state(), db.issue(item).status),
        (ItemState::Todo, None)
    );
    db.move_to(item, ItemState::InProgress);
    db.sync(item);
    assert_eq!(db.issue(item).status, lifecycle(Lifecycle::InProgress));
}

/// A Priority the project doesn't have is left on both sides, and the rest goes on.
#[test]
fn what_the_items_rules_refuse_is_left() {
    let mut db = db(GITHUB);
    let item = db.shared(ItemState::Todo);
    let now = db.now;
    db.someone(item, |issue| {
        issue.prioritize(Some(9), now);
        issue.title = "B".into();
    });
    let issue = db.issue_id(item);
    for left in [vec![Field::Priority], Vec::new()] {
        let now = db.now;
        let reading = db.tracker.read(&issue, now);
        let settled = db.settle(&issue, reading);
        let expected = Settling::Settled {
            send: None,
            asked: Vec::new(),
            left,
        };
        assert_eq!(settled, expected);
    }
    assert_eq!(
        (db.item(item).title.as_str(), db.item(item).priority.unwrap().0),
        ("B", 2)
    );
}

// ───── Creating ─────

#[test]
fn a_creation_without_an_answer_is_found_or_asked_about() {
    // Edits on either side before it's found.
    let mut db = db(GITHUB);
    let item = db.add("A", TEXT, ItemState::Todo, Some(2));
    db.sync_ending(item, End::Sent);
    db = db.reopened();
    assert_eq!(db.state.item_copy(item).unwrap(), None, "not before it's confirmed");
    db.retitle(item, "Ours");
    let now = db.now + SECOND;
    let first = Tracker::id(0);
    db.tracker.someone(&first, |issue| {
        issue.title = "Theirs".into();
        issue.move_to(lifecycle(Lifecycle::InProgress), "person", now);
        issue.prioritize(Some(2), now);
    });
    db.wait(2 * SECOND);
    db.sync(item);
    assert_eq!(db.tracker.issues.len(), 1);
    let fields: Vec<Field> = db.questions(item).iter().map(|asked| asked.question.field()).collect();
    assert_eq!(fields, [Field::Title, Field::Status], "the same Priority is agreed");

    // It can't be found: it's never repeated by itself.
    let item = db.add("B", TEXT, ItemState::Todo, None);
    db.sync_ending(item, End::Saved);
    for _ in 0..3 {
        db = db.reopened();
        assert_eq!(db.round(item), Ok(false));
    }
    assert_eq!(db.tracker.issues.len(), 1);
    let unsure = db.state.unfinished_copies(db.through).unwrap();
    assert!(matches!(unsure[0].what, UnfinishedKind::Creation { unsure: true, .. }));
    let again = db.state.begin_creation(item, db.through, db.now);
    assert!(matches!(again, Err(ItemError::Refused(ItemRefusal::HasCopy))));
    db.state.forget_creation(item).unwrap();
    db.sync(item);
    assert_eq!(db.tracker.issues.len(), 2);
    let sure = db.state.forget_creation(item);
    assert!(matches!(sure, Err(ItemError::Refused(ItemRefusal::NothingUnsure))));
}

/// A check can see the new issue before its creation is answered, and something can wait for it by then.
#[test]
fn an_issue_known_before_its_creation_is_answered_becomes_the_copy() {
    let mut db = db(GITHUB);
    let (item, waiting) = (
        db.add("A", TEXT, ItemState::Todo, None),
        db.add("B", "", ItemState::Todo, None),
    );
    let create = db.state.begin_creation(item, db.through, db.now).unwrap();
    let saved = create.saved;
    let now = db.now;
    let (issue, created) = db.tracker.create(create.open(), now);
    db.know(&issue);
    let blocker = NewBlocker::Issue {
        issue: issue.clone(),
        through: db.through,
        standing: Standing::Open,
        at: now,
    };
    db.state
        .change_item_blockers(waiting, crate::work::BlockerChange::Add(blocker), Mover::User, now)
        .unwrap();
    db.state
        .creation_answered(saved, db.through, &issue, created, now)
        .unwrap();
    assert_eq!(db.state.item_copy(item).unwrap(), Some(issue));
    let blockers = db.state.item_blockers(waiting).unwrap();
    assert!(matches!(blockers[0].by, Blocking::Item { item: by, .. } if by == item));
    db.sync(item);
    db.quiet(item);
}

#[test]
fn a_creation_outlives_its_connection() {
    let mut db = db(GITHUB);
    let item = db.add("A", TEXT, ItemState::Todo, None);
    let create = db.state.begin_creation(item, db.through, db.now).unwrap();
    let saved = create.saved;
    let now = db.now;
    let (issue, created) = db.tracker.create(create.open(), now);
    db.know(&issue);
    db.state.disconnect_tracker(db.project, None, now).unwrap();
    let refused = db.state.creation_answered(saved, db.through, &issue, created, now);
    assert!(matches!(refused, Err(ItemError::Refused(ItemRefusal::NoTracker))));
    // An edit made while it's disconnected has its time too.
    db.move_to(item, ItemState::Backlog);
    db = db.reopened();
    assert_ne!(db.through.nth, 1);
    db.sync(item);
    assert_eq!(db.tracker.issues.len(), 1);
    assert_eq!(db.issue(item).status, lifecycle(Lifecycle::Backlog));
    let edited = db.state.items().copy(saved.copy as i64).unwrap().unwrap().edited;
    assert_eq!(edited.status, Some(now));
}

#[test]
fn what_an_earlier_connection_read_changes_nothing() {
    let mut db = db(GITHUB);
    let item = db.shared(ItemState::Todo);
    let (issue, earlier) = (db.issue_id(item), db.through);
    db.someone(item, |issue| issue.title = "B".into());
    let now = db.now;
    let reading = db.tracker.read(&issue, now);
    db.state.disconnect_tracker(db.project, None, db.now).unwrap();
    assert_eq!(db.settle(&issue, reading.clone()), Settling::Outdated);
    db = db.reopened();
    db.through = earlier;
    assert_eq!(db.settle(&issue, reading), Settling::Outdated);
    assert_eq!(db.item(item).title, "Fix login");
    // An issue that's only known about has nothing to settle.
    let db = db.reopened();
    let other = Tracker::id(40);
    db.know(&other);
    let reading = Reading {
        at: db.now,
        title: Some("Theirs".into()),
        text: None,
        status: None,
        priority: None,
    };
    assert_eq!(db.settle(&other, reading), Settling::Outdated);
}

// ───── What's kept ─────

/// Every kind of change there is: when one of the four fields is another one after it, that's noted, and only then.
#[test]
fn every_change_of_a_kept_field_is_noted() {
    use AttemptChange as Attempted;
    let mut db = db(GITHUB);
    let item = db.shared(ItemState::Todo);
    let parent = db.add("Parent", "", ItemState::Todo, None);
    let beside = db.add("Beside", "", ItemState::Todo, None);
    let values = |db: &Db, item: ItemId| {
        let copy: i64 = db
            .state
            .conn()
            .query_row(
                "SELECT id FROM remote_items WHERE item = ?1",
                params![item.0 as i64],
                |row| row.get(0),
            )
            .unwrap();
        let edited = db.state.items().copy(copy).unwrap().unwrap().edited;
        db.state.items().ours(&db.item(item), edited).unwrap()
    };
    let mut moved = BTreeSet::new();
    let mut check = |db: &mut Db, item: ItemId, what: &str, change: &dyn Fn(&Db)| {
        db.wait(SECOND);
        let was = values(db, item);
        change(db);
        let now = values(db, item);
        for (field, before, after) in [
            (Field::Title, was.edited.title, now.edited.title),
            (Field::Text, was.edited.text, now.edited.text),
            (Field::Status, was.edited.status, now.edited.status),
            (Field::Priority, was.edited.priority, now.edited.priority),
        ] {
            match was.value(field) == now.value(field) {
                true => assert_eq!(before, after, "{what}: {field:?}"),
                false => {
                    assert_eq!(after, Some(db.now), "{what}: {field:?}");
                    moved.insert(field);
                }
            }
        }
    };
    let edit = |from: &str, to: &str| Edit {
        from: from.into(),
        to: to.into(),
    };
    // The next of each kind, so a new kind doesn't compile until it's tried here.
    let mut next = Some(ItemChange::Title(edit("Fix login", "B")));
    while let Some(change) = next {
        next = match &change {
            ItemChange::Title(_) => Some(ItemChange::Text {
                edit: edit(TEXT, "b"),
                revision: Revision::UserEdit,
            }),
            ItemChange::Text { .. } => Some(ItemChange::TaskKind(TaskKind::Chore)),
            ItemChange::TaskKind(_) => Some(ItemChange::State {
                to: ItemState::Backlog,
                by: Mover::User,
            }),
            ItemChange::State { .. } => Some(ItemChange::Priority(Some(1))),
            ItemChange::Priority(_) => Some(ItemChange::Parent(Some(parent))),
            ItemChange::Parent(_) => Some(ItemChange::AddLabel("l".into())),
            ItemChange::AddLabel(_) => Some(ItemChange::RemoveLabel("l".into())),
            ItemChange::RemoveLabel(_) => Some(ItemChange::Move(Beside::Below(beside))),
            ItemChange::Move(_) => None,
        };
        check(&mut db, item, &format!("{change:?}"), &|db| {
            db.change(item, change.clone())
        });
    }

    // Every kind of change of an attempt, at three items, since no single one goes through them all.
    const KINDS: usize = 15;
    let kind = |change: &Attempted| match change {
        Attempted::Plan => 0,
        Attempted::Implement => 1,
        Attempted::Report(_) => 2,
        Attempted::Compared { .. } => 3,
        Attempted::Branches(_) => 4,
        Attempted::InParts => 5,
        Attempted::Finish => 6,
        Attempted::FinishUnseen => 7,
        Attempted::Drop => 8,
        Attempted::Reopen(_) => 9,
        Attempted::Deliver(_) => 10,
        Attempted::Submit(_) => 11,
        Attempted::DropDelivery { .. } => 12,
        Attempted::Land { .. } => 13,
        // The last: a new kind is another number, and `KINDS` with it.
        Attempted::PullRequest { .. } => KINDS - 1,
    };
    let repository = || ForgeRepository::parse("github:github.com/acme/app").unwrap();
    let report = || Attempted::Report(ReadyContent::Unread);
    let deliver = |title: Option<&str>| {
        Attempted::Deliver(NewDelivery {
            title: title.map(str::to_string),
            branch: "p-1".into(),
            target: "main".into(),
        })
    };
    let compared = |bytes: &str, when| Attempted::Compared {
        when,
        shipped: ShippedContent::for_test("p-1", &[("a.rs", bytes)]),
    };
    let last = |db: &Db, attempt| {
        let attempt = db.state.attempt(attempt).unwrap().unwrap();
        attempt.deliveries.last().unwrap().id
    };
    let pull = |db: &Db, attempt| Attempted::PullRequest {
        delivery: last(db, attempt),
        pull: NewPullRequest {
            repository: repository(),
            number: 1,
            url: "u".into(),
            title: "t".into(),
        },
    };
    let land = |db: &Db, attempt| Attempted::Land {
        delivery: last(db, attempt),
        landed: Landed {
            target: "main".into(),
            commit: "c".into(),
            how: MergeWay::Local,
            at: db.now,
        },
    };
    type Next<'a> = &'a dyn Fn(&Db, AttemptId) -> Attempted;
    let reviewed: [Next; 14] = [
        &|_, _| Attempted::Branches(AttemptBranches::Unnamed),
        &|_, _| Attempted::Implement,
        &|_, _| Attempted::Plan,
        &|_, _| report(),
        &|_, _| deliver(None),
        &pull,
        &|_, _| compared("1", Compared::Launched),
        &|_, _| compared("2", Compared::Settled),
        &|_, _| report(),
        &|db, attempt| Attempted::DropDelivery {
            delivery: last(db, attempt),
            why: DropDelivery::Replaced,
        },
        &|_, _| Attempted::Drop,
        &|_, _| Attempted::Reopen(Reopened::Implementing),
        &|_, _| Attempted::FinishUnseen,
        &|_, _| Attempted::Reopen(Reopened::Planning),
    ];
    let in_parts: [Next; 6] = [
        &|_, _| Attempted::InParts,
        &|_, _| deliver(Some("A part")),
        &|_, _| report(),
        &|db, attempt| Attempted::Submit(last(db, attempt)),
        &land,
        &|_, _| Attempted::Finish,
    ];
    let whole: [Next; 3] = [&|_, _| report(), &|_, _| deliver(None), &land];
    let (second, third) = (db.shared(ItemState::Todo), db.shared(ItemState::Todo));
    let mut tried = BTreeSet::new();
    for (item, steps) in [(item, &reviewed[..]), (second, &in_parts[..]), (third, &whole[..])] {
        check(&mut db, item, "an attempt starts", &|db| {
            db.start(item);
        });
        let attempt = db.state.item_attempts(item).unwrap()[0].id;
        for step in steps {
            // What it works on is there already.
            let change = step(&db, attempt);
            tried.insert(kind(&change));
            check(&mut db, item, &format!("{change:?}"), &|db| {
                let changed = db.state.change_attempt(attempt, change.clone(), Mover::User, db.now);
                changed.unwrap();
            });
            if kind(&change) != KINDS - 1 {
                continue;
            }
            for found in [FoundPullRequest::Closed, FoundPullRequest::Open] {
                check(&mut db, item, &format!("{found:?}"), &|db| {
                    let (found, checks, at) = (found.clone(), None, db.now);
                    let reading = PullRequestReading { found, checks, at };
                    let read = db.state.read_pull_request(&repository(), 1, reading, Mover::Piton);
                    read.unwrap();
                });
            }
        }
    }
    assert_eq!(tried, (0..KINDS).collect(), "each kind of change of an attempt");
    assert_eq!(moved.len(), 4, "each field was changed: {moved:?}");
}

#[test]
fn what_isnt_finished_moves_to_another_mac() {
    let mut db = db(GITHUB);
    let asked = db.shared(ItemState::Todo);
    db.retitle(asked, "Ours");
    db.someone(asked, |issue| issue.title = "Theirs".into());
    db.sync(asked);
    let writing = db.shared(ItemState::Todo);
    db.retitle(writing, "B");
    db.sync_ending(writing, End::Saved);
    let creating = db.add("C", "", ItemState::Todo, None);
    db.sync_ending(creating, End::Saved);
    let before = (
        db.state.unfinished_copies(db.through).unwrap(),
        db.questions(asked),
        db.through,
    );
    let (left, asked_then): (&[Unfinished], Vec<QuestionId>) =
        (&before.0, before.1.iter().map(|asked| asked.id).collect());
    assert_eq!((left.len(), asked_then.len()), (2, 1));
    // What's trusted goes along, and whose a local file is.
    let app = Repository::at(db.rules.source()).unwrap();
    let file = app.path().join(".piton/config.local.toml");
    let trusted = TrustRecord {
        decision: Decision::Trusted,
        grants: Default::default(),
        decided_at: 1,
    };
    let row = TrustRow::Source(db.state.source_found(&app).unwrap());
    db.state.set_trust(row, &trusted).unwrap();
    db.state.claim_local_files(&[(file.clone(), true)], &app).unwrap();
    let Db { dir, sync } = db;
    drop(sync);
    let (exported, other) = (dir.path().join("export.db"), dir.path().join("other.db"));
    export(&dir.path().join("piton.db"), &exported).unwrap();
    import(&exported, &other, false).unwrap();
    let state = State::open(&other).unwrap();
    assert_eq!(state.unfinished_copies(before.2).unwrap(), before.0);
    assert_eq!(state.open_questions(asked).unwrap(), before.1);
    let key = TrustKey::Repository {
        source: &app,
        clone: None,
    };
    assert_eq!(state.trust(key).unwrap(), TrustAnswer::Given(trusted));
    assert_eq!(state.local_file(&file, &app).unwrap(), Known::Claimed);
}

/// The rules are found by their path, where another project may be by now: its rules settle nothing here.
#[test]
fn another_project_at_the_path_answers_no_question() {
    let mut db = db(GITHUB);
    let source = db.rules.source().to_path_buf();
    let commit = |message: &str| {
        Disk::git_init(&source);
        let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
        Disk::git(
            &source,
            &[&who[..], &["commit", "-q", "--allow-empty", "-m", message]].concat(),
        );
    };
    let came = |db: &Db| {
        let found = db.state.source_found(&Repository::at(&source).unwrap()).unwrap();
        found.project.unwrap()
    };
    commit("mine");
    assert_eq!(came(&db), db.project);
    let item = db.shared(ItemState::Todo);
    db.retitle(item, "Ours");
    db.someone(item, |issue| issue.title = "Theirs".into());
    db.sync(item);
    let asked = db.questions(item);
    assert_eq!(asked.len(), 1);
    let away = source.with_file_name("away");
    std::fs::rename(&source, &away).unwrap();
    std::fs::create_dir(&source).unwrap();
    commit("theirs");
    assert_ne!(came(&db), db.project);
    let refused = db.answer(item, Choice::Ours);
    assert!(matches!(
        refused,
        Err(ItemError::Refused(ItemRefusal::AnotherProjectsRules { .. }))
    ));
    assert_eq!(db.questions(item), asked);
    std::fs::remove_dir_all(&source).unwrap();
    std::fs::rename(&away, &source).unwrap();
    assert_eq!(came(&db), db.project);
    db.answer(item, Choice::Ours).unwrap();
}

/// Nothing of what's to be sent can be read or printed before it's checked.
#[test]
fn whats_saved_to_be_sent_is_sealed() {
    let db = db(GITHUB);
    let item = db.add("Hidden title", "Hidden text", ItemState::Todo, None);
    let create = db.state.begin_creation(item, db.through, db.now).unwrap();
    assert!(!format!("{create:?}").contains("idden"), "{create:?}");
    let source = include_str!("../../../sync/outgoing.rs");
    let opened: Vec<&str> = source.split("self.content").collect();
    assert_eq!(opened.len(), 2, "one place opens it");
    let function = opened[0].rsplit("\n\n").next().unwrap();
    assert!(
        function.contains("#[cfg(test)]"),
        "and only for tests, until #1148: {function}"
    );
}

// ───── Real ends of a process ─────

const CHILD: &str = "PITON_TEST_SYNC_ENDS";

/// What a process that ends was doing, in the folder it shares with this one.
#[derive(Debug, Serialize, Deserialize)]
struct Doing {
    dir: PathBuf,
    item: u64,
    end: End,
    now: u64,
}

/// The process that ends: started by the test below with what to do, and nothing otherwise.
#[test]
fn a_process_that_ends_while_it_syncs() {
    let Ok(doing) = std::env::var(CHILD) else { return };
    let Doing { dir, item, end, now } = serde_json::from_str(&doing).unwrap();
    let mut sync = Sync::open(&dir);
    sync.now = now;
    // Nothing is closed, dropped, or written any more.
    let killed = || {
        nix::sys::signal::kill(nix::unistd::Pid::this(), nix::sys::signal::Signal::SIGKILL).unwrap();
    };
    sync.end = Some((end, killed));
    let _ = sync.round(ItemId(item));
    unreachable!("it ended before");
}

fn ends_in_another_process(db: Db, item: ItemId, end: End) -> Db {
    use std::os::unix::process::ExitStatusExt;
    let Db { dir, sync } = db;
    let now = sync.now;
    drop(sync);
    let doing = Doing {
        dir: dir.path().to_path_buf(),
        item: item.0,
        end,
        now,
    };
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "state::trackers::copies::tests::a_process_that_ends_while_it_syncs",
            "--nocapture",
        ])
        .env(CHILD, serde_json::to_string(&doing).unwrap())
        .output()
        .unwrap();
    let killed = nix::sys::signal::Signal::SIGKILL as i32;
    assert_eq!(output.status.signal(), Some(killed), "{output:?}");
    let mut sync = Sync::open(dir.path());
    sync.now = now + SECOND;
    Db { dir, sync }
}

#[test]
fn a_write_survives_the_end_of_its_process() {
    for manners in [GITHUB, LINEAR] {
        for end in ENDS {
            for meanwhile in [false, true] {
                let what = format!("{manners:?} {end:?} {meanwhile}");
                let mut db = db(manners);
                let item = db.shared(ItemState::Todo);
                db.reword(item, &TEXT.replace("one", "ONE"));
                db.retitle(item, "B");
                db.move_to(item, ItemState::InProgress);
                let writes = db.tracker.writes;
                db = ends_in_another_process(db, item, end);
                let sent = u32::from(end == End::Sent);
                assert_eq!(db.tracker.writes, writes + sent, "{what}");
                let left = db.state.unfinished_copies(db.through).unwrap().len();
                assert_eq!(left, usize::from(end != End::BeforeSaving), "{what}");
                if meanwhile {
                    db.someone_rewords(item, "five", "FIVE");
                }
                db.sync(item);
                let (here, there) = (db.item(item), db.issue(item));
                assert_eq!((here.title.as_str(), there.title.as_str()), ("B", "B"), "{what}");
                assert_eq!(there.status, lifecycle(Lifecycle::InProgress), "{what}");
                let mut expected = TEXT.replace("one", "ONE");
                match (meanwhile, manners.tells, end) {
                    (false, _, _) => {
                        assert_eq!(db.tracker.writes, writes + 1, "{what}: sent once");
                    }
                    // Without a history, nobody can tell whether Piton's line was there.
                    (true, false, End::Saved) => {
                        let theirs = TEXT.replace("five", "FIVE");
                        assert_eq!(db.asked_text(item), Some((expected, theirs)), "{what}");
                        continue;
                    }
                    (true, _, _) => expected = expected.replace("five", "FIVE"),
                }
                assert_eq!((here.text.text, there.text), (expected.clone(), expected), "{what}");
                assert_eq!(db.questions(item), [], "{what}");
                db.quiet(item);
            }
        }
    }
}

#[test]
fn a_creation_survives_the_end_of_its_process() {
    for manners in [GITHUB, LINEAR] {
        for end in ENDS {
            for meanwhile in [false, true] {
                let what = format!("{manners:?} {end:?} {meanwhile}");
                let mut db = db(manners);
                let item = db.add("A", TEXT, ItemState::Todo, Some(2));
                db = ends_in_another_process(db, item, end);
                let created = db.tracker.issues.len();
                assert_eq!(created, usize::from(end == End::Sent), "{what}");
                if meanwhile {
                    db.reword(item, &TEXT.replace("one", "ONE"));
                    if created == 1 {
                        let now = db.now;
                        db.tracker.someone(&Tracker::id(0), |issue| {
                            issue.rewrite(issue.text.replace("five", "FIVE"), now)
                        });
                    }
                }
                db.sync(item);
                if end == End::Saved {
                    assert_eq!(db.tracker.issues, [], "{what}: never by itself");
                    db.state.forget_creation(item).unwrap();
                    db.sync(item);
                }
                assert_eq!(db.tracker.issues.len(), 1, "{what}");
                let (here, there) = (db.item(item).text.text, db.issue(item).text);
                assert_eq!(here, there, "{what}");
                assert_eq!(here.contains("ONE"), meanwhile, "{what}");
                assert_eq!(here.contains("FIVE"), meanwhile && end == End::Sent, "{what}");
                assert_eq!(db.questions(item), [], "{what}");
                db.quiet(item);
            }
        }
    }
}

// ───── Random orders ─────

/// The lines anyone wrote, and the ones someone who saw them removed.
#[derive(Default)]
struct Lines {
    written: BTreeSet<String>,
    removed: BTreeSet<String>,
}

fn lines(text: &str) -> BTreeSet<String> {
    let lines = text.split('\n').filter(|line| !line.is_empty());
    // A list's mark is the tracker's to choose.
    lines
        .map(|line| line.trim_start_matches(['-', '*', ' ']).to_string())
        .collect()
}

impl Lines {
    /// A text with one line more, less, or another one. Each line there ever is differs from all others.
    fn edit(&mut self, random: &mut Random, text: &str) -> String {
        let mut parts: Vec<String> = text.split("\n\n").map(str::to_string).collect();
        let new = format!("- line {}", self.written.len());
        let at = random.below(parts.len());
        let gone = match random.below(4) {
            0 if parts.len() > 2 => Some(parts.remove(at)),
            1 | 2 => Some(std::mem::replace(&mut parts[at], new.clone())),
            _ => {
                parts.insert(at, new.clone());
                None
            }
        };
        self.removed.extend(gone.iter().flat_map(|gone| lines(gone)));
        let text = parts.join("\n\n");
        self.written.extend(lines(&text));
        text
    }
}

#[test]
fn random_orders_of_changes_end_settled_and_lose_nothing() {
    let (mut asked, mut merged, mut ended, mut lates) = (0, 0, 0, 0);
    for (manners, seed) in [
        (GITHUB, 1),
        (LINEAR, 2),
        (
            Manners {
                rewrites: true,
                ..GITHUB
            },
            3,
        ),
        (Manners { tells: false, ..GITHUB }, 4),
        (
            Manners {
                automation: true,
                ..GITHUB
            },
            5,
        ),
    ] {
        let mut db = db(manners);
        let mut random = Random(seed * 7_919);
        for case in 0..120 {
            let mut all = Lines::default();
            let text = all.edit(&mut random, "a\n\nb\n\nc\n\nd\n\ne\n\nf");
            all.written.extend(lines(&text));
            let item = db.add("T0", &text, ItemState::Todo, None);
            let mut log = vec![format!("{manners:?} {case}: {text:?}")];
            let mut titles = 0;
            for _ in 0..14 {
                let waits = [1, 3 * SECOND, 20 * SECOND, 70 * SECOND];
                db.wait(waits[random.below(4)]);
                let on_tracker = db.state.item_copy(item).unwrap().is_some();
                let what = random.below(15);
                log.push(format!("{} {what}", db.now));
                match what {
                    0 | 1 => {
                        let text = all.edit(&mut random, &db.item(item).text.text);
                        log.push(format!("ours {text:?}"));
                        db.reword(item, &text);
                    }
                    2 | 3 if on_tracker => {
                        let text = all.edit(&mut random, &db.issue(item).text);
                        let text = db.tracker.form(&text);
                        log.push(format!("theirs {text:?}"));
                        let now = db.now;
                        db.someone(item, |issue| issue.rewrite(text, now));
                    }
                    4 => {
                        titles += 1;
                        db.retitle(item, &format!("T{titles}"));
                    }
                    5 if on_tracker => {
                        titles += 1;
                        db.someone(item, |issue| issue.title = format!("T{titles}"));
                    }
                    6 => {
                        let to = [
                            ItemState::Todo,
                            ItemState::InProgress,
                            ItemState::Done,
                            ItemState::Canceled,
                        ];
                        db.move_to(item, to[random.below(4)]);
                    }
                    7 if on_tracker => {
                        let to = [
                            Lifecycle::Backlog,
                            Lifecycle::InReview,
                            Lifecycle::Done,
                            Lifecycle::Canceled,
                        ];
                        db.someone_moves(item, to[random.below(4)]);
                    }
                    8 => db.change(item, ItemChange::Priority(Some(1 + random.below(4) as u32))),
                    9 if on_tracker => {
                        let (now, to) = (db.now, Some(1 + random.below(4) as u32));
                        db.someone(item, |issue| issue.prioritize(to, now));
                    }
                    10 => {
                        let end = ENDS[random.below(3)];
                        log.push(format!("ends at {end:?}"));
                        db.end = Some((end, || {}));
                        ended += u32::from(db.round(item) == Err(Ended));
                        db.end = None;
                    }
                    11 | 12 if on_tracker => {
                        // A read that only now shows what was there before Piton's last write.
                        let token = db.issue(item).token;
                        let stale = db.tracker.stale.clone();
                        let late = stale.filter(|(issue, at)| issue.token == token && db.now < at + MINUTE);
                        if let Some((issue, _)) = late {
                            log.push("late".into());
                            lates += 1;
                            let reading = db.tracker.reading(&issue, db.now);
                            db.settle(&db.issue_id(item), reading);
                        }
                    }
                    _ => {
                        // Someone's edit can land right before Piton's write, where a history shows it.
                        if on_tracker && manners.tells && random.below(3) == 0 {
                            let id = db.issue_id(item);
                            let text = all.edit(&mut random, &db.issue(item).text);
                            let (text, now) = (db.tracker.form(&text), db.now);
                            log.push(format!("theirs, in between {text:?}"));
                            // It happens also when nothing is written.
                            db.between = Some(Box::new(move |tracker| {
                                tracker.someone(&id, |issue| issue.rewrite(text, now));
                            }));
                        }
                        let _ = db.round(item);
                        if let Some(between) = db.between.take() {
                            between(&mut db.tracker);
                        }
                    }
                }
                let creating = db.state.unfinished_copies(db.through).unwrap();
                if creating
                    .iter()
                    .any(|left| matches!(left.what, UnfinishedKind::Creation { unsure: true, .. }))
                {
                    db.state.forget_creation(item).unwrap();
                }
            }
            // Everyone stops, and it settles.
            for _ in 0..3 {
                db.wait(2 * MINUTE);
                let unsure = db.state.unfinished_copies(db.through).unwrap().iter().any(|left| {
                    matches!(&left.what, UnfinishedKind::Creation { token, .. } if db.tracker.find(token).is_none())
                });
                db.sync(item);
                if unsure {
                    db.state.forget_creation(item).unwrap();
                }
            }
            db.quiet(item);
            let log = log.join("\n");
            let (here, there) = (db.item(item), db.issue(item));
            let questions = db.questions(item);
            let open = |field| questions.iter().any(|asked| asked.question.field() == field);
            let mut kept: BTreeSet<String> = &lines(&here.text.text) | &lines(&there.text);
            for asked in &questions {
                if let Question::Text(versions) = &asked.question {
                    kept.extend(lines(&versions.ours));
                    kept.extend(lines(&versions.theirs));
                }
            }
            let lost: Vec<_> = all
                .written
                .iter()
                .filter(|line| !kept.contains(*line) && !all.removed.contains(*line))
                .collect();
            assert!(
                lost.is_empty(),
                "lost {lost:?}\n{here:?}\n{there:?}\n{questions:?}\n{log}"
            );
            if !open(Field::Text) {
                assert_eq!(db.tracker.form(&here.text.text), there.text, "{log}");
                merged += 1;
            }
            if !open(Field::Title) {
                assert_eq!(here.title, there.title, "{log}");
            }
            if !open(Field::Priority) {
                assert_eq!(here.priority.map(|priority| priority.0), there.priority, "{log}");
            }
            if !open(Field::Status) {
                let own = db.value(item, Field::Status);
                let in_review = there.status == lifecycle(Lifecycle::InReview)
                    && own == Value::Status(lifecycle(Lifecycle::InProgress));
                // Written once more, and then left.
                let automatic =
                    there.status_changed.1 == "automation" && own == Value::Status(lifecycle(Lifecycle::Canceled));
                assert!(
                    own == Value::Status(there.status.clone()) || in_review || automatic,
                    "{own:?} {there:?}\n{log}"
                );
            }
            asked += questions.len();
            // Each answer settles its field, or asks once more about what's there since.
            for _ in 0..2 {
                while !db.questions(item).is_empty() {
                    let choice = [Choice::Ours, Choice::Theirs][random.below(2)].clone();
                    db.answer(item, choice).unwrap();
                }
                db.sync(item);
            }
            db.wait(2 * MINUTE);
            db.quiet(item);
            assert_eq!(db.questions(item), [], "{log}");
            let (here, there) = (db.item(item), db.issue(item));
            assert_eq!(
                (here.title, db.tracker.form(&here.text.text)),
                (there.title, there.text),
                "{log}"
            );
        }
        let issues = db.tracker.issues.len();
        assert_eq!(issues, 120, "one for each item");
    }
    assert!(
        asked > 50 && merged > 200 && ended > 50 && lates > 50,
        "{asked} asked, {merged} merged, {ended} ended, {lates} late"
    );
}
