//! What blocks items, in a real database file, reopened where it matters: who waits, who's owed the end of a wait, what the
//! database refuses by itself, and random changes compared with a plain calculation.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use super::*;
use crate::{
    messages::{MessageKind, Recipient, Sender},
    project::{place::CheckoutPlace, shipped::ReadyContent},
    relations::{Lifecycle, TrackerItem, blocker::Standing},
    state::sessions::tests::put_in,
    tracker::connection::{Exchange, Period, Proposal, TrackerPlace, Yes},
    work::{
        AttemptBranches, AttemptChange, ForgeRepository, FoundPullRequest, ItemChange, ItemError, ItemKind, ItemRules,
        ItemState, Landed, MergeWay, NewDelivery, NewItem, NewPullRequest, PullRequestReading, RemoteReading, Reopened,
        Writer, plain_rules,
    },
};

const TODO: Standing = Standing::Status {
    lifecycle: Lifecycle::Todo,
};
const DONE: Standing = Standing::Status {
    lifecycle: Lifecycle::Done,
};

struct Db {
    dir: tempfile::TempDir,
    state: State,
    /// The project most items are in, and another one, both connected to one tracker.
    own: (ProjectId, ItemRules),
    other: (ProjectId, ItemRules),
    /// Their connections.
    through: [Period; 2],
}

fn db() -> Db {
    let dir = tempfile::tempdir().unwrap();
    let state = State::open(&dir.path().join("piton.db")).unwrap();
    let project = |name: &str| {
        let path = dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        let source = CheckoutPlace::at(&path).unwrap().source().to_path_buf();
        (state.project_at(&source).unwrap().unwrap().id, plain_rules(&source))
    };
    let (own, other) = (project("app"), project("other"));
    // The one messages go to.
    put_in(&state, "/p/app", 1);
    let yes = Yes {
        proposal: Proposal::for_tests(TrackerPlace::github("acme/app")),
        exchange: Exchange::NARROWEST,
    };
    let through = [&own, &other].map(|(project, _)| state.connect_tracker(*project, &yes, 1).unwrap());
    Db {
        dir,
        state,
        own,
        other,
        through,
    }
}

fn add(state: &State, (project, rules): &(ProjectId, ItemRules)) -> ItemId {
    let new = NewItem {
        project: *project,
        kind: ItemKind::Task { kind: None },
        title: "Fix login".into(),
        text: String::new(),
        writer: Writer::User,
        state: ItemState::Todo,
        by: Mover::User,
        priority: None,
        parent: None,
        labels: Vec::new(),
    };
    state.add_item(new, rules, 1).unwrap().id
}

fn issue(number: u64) -> TrackerItemId {
    TrackerItemId::parse(&format!("github:acme/app#{number}")).unwrap()
}

/// By the first project's connection.
fn by_issue(db: &Db, number: u64, standing: Standing, at: u64) -> NewBlocker {
    NewBlocker::Issue {
        issue: issue(number),
        through: db.through[0],
        standing,
        at,
    }
}

fn message() -> NewMessage {
    NewMessage {
        recipient: Recipient::Session { session: 1 },
        sender: Sender::Piton,
        from: "Piton".into(),
        kind: MessageKind::Unblocked,
        text: "Nothing blocks it any more".into(),
    }
}

impl Db {
    fn reopened(self) -> Db {
        let Db {
            dir,
            state,
            own,
            other,
            through,
        } = self;
        drop(state);
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        Db {
            dir,
            state,
            own,
            other,
            through,
        }
    }

    fn item(&self) -> ItemId {
        add(&self.state, &self.own)
    }

    fn elsewhere(&self) -> ItemId {
        add(&self.state, &self.other)
    }

    /// The tracker's issue, as the relations keep its title.
    fn known(&self, number: u64) -> TrackerItemId {
        let item = TrackerItem {
            id: issue(number),
            reference: Some(format!("#{number}")),
            title: "Theirs".into(),
            url: None,
        };
        self.state.read_tracker_item(Path::new("/p"), &item, None, 1).unwrap();
        item.id
    }

    /// The first project's tracker is read.
    fn read(&self, issue: &TrackerItemId, standing: Standing, at: u64) -> Result<()> {
        let reading = RemoteReading::Standing(standing);
        self.state.read_remote_item(self.through[0], issue, reading, at)
    }

    fn start(&self, item: ItemId) -> AttemptId {
        let started = self
            .state
            .start_attempt(item, AttemptBranches::Unnamed, Mover::Agent, 2);
        started.unwrap().id
    }

    fn change(&self, item: ItemId, change: BlockerChange, by: Mover) -> Result<Vec<Blocker>> {
        self.state.change_item_blockers(item, change, by, 5)
    }

    fn block(&self, item: ItemId, by: ItemId) {
        self.block_by(item, NewBlocker::Item(by)).unwrap();
    }

    fn block_by(&self, item: ItemId, by: NewBlocker) -> Result<Vec<Blocker>> {
        self.change(item, BlockerChange::Add(by), Mover::Agent)
    }

    fn unblock(&self, item: ItemId, by: BlockedBy, by_attempt: Option<AttemptId>) {
        let remove = BlockerChange::Remove {
            blocker: by,
            by_attempt,
        };
        self.change(item, remove, Mover::Agent).unwrap();
    }

    fn waive(&self, item: ItemId) {
        self.change(item, BlockerChange::Waive, Mover::User).unwrap();
    }

    fn move_to(&self, item: ItemId, to: ItemState) {
        let project = self.state.item(item).unwrap().unwrap().project;
        let (_, rules) = [&self.own, &self.other]
            .into_iter()
            .find(|(own, _)| *own == project)
            .unwrap();
        let change = ItemChange::State { to, by: Mover::User };
        self.state.change_item(item, change, rules, 6).unwrap();
    }

    fn attempt(&self, attempt: AttemptId, change: AttemptChange) {
        self.state.change_attempt(attempt, change, Mover::User, 7).unwrap();
    }

    fn holds(&self, item: ItemId) -> Vec<Hold> {
        let blockers = self.state.item_blockers(item).unwrap();
        blockers.iter().map(|blocker| blocker.hold).collect()
    }

    fn owed(&self) -> Vec<(AttemptId, WaitEnd)> {
        let over = self.state.waits_over().unwrap();
        over.into_iter().map(|over| (over.attempt, over.end)).collect()
    }
}

fn refused<T: std::fmt::Debug>(result: Result<T>) -> ItemRefusal {
    match result {
        Err(ItemError::Refused(refusal)) => refusal,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn finished(item: ItemId) -> WaitEnd {
    WaitEnd::Finished(SeenBlocker::Named(BlockedBy::Item(item)))
}

/// No tracker, and nothing started: what can start is what nothing holds up.
#[test]
fn a_project_says_which_queued_work_can_start() {
    let db = db();
    let [first, second, third, free] = std::array::from_fn(|_| db.item());
    let there = db.elsewhere();
    db.block(second, first);
    db.block(third, second);
    db.block(third, there);
    db.block(there, first);
    let db = db.reopened();
    let waiting = || -> Vec<ItemId> {
        let blockers = db.state.project_blockers(db.own.0).unwrap();
        blockers
            .into_iter()
            .filter(|(_, by)| waits(by))
            .map(|(item, _)| item)
            .collect()
    };
    assert_eq!(
        waiting(),
        [second, third],
        "not {first:?} or {free:?}, nor the other project's"
    );
    let [by_second, by_there] = db.state.item_blockers(third).unwrap().try_into().unwrap();
    assert_eq!(
        by_second.by,
        Blocking::Item {
            item: second,
            project: db.own.0
        }
    );
    assert_eq!(
        by_there.by,
        Blocking::Item {
            item: there,
            project: db.other.0
        }
    );
    db.move_to(first, ItemState::Done);
    assert_eq!(waiting(), [third]);
    db.move_to(second, ItemState::Canceled);
    db.move_to(there, ItemState::Done);
    assert_eq!(waiting(), []);
    assert_eq!(db.owed(), [], "nobody works on them");
}

#[test]
fn a_wait_over_is_owed_until_its_agent_was_told_once() {
    let db = db();
    let [item, first, second] = std::array::from_fn(|_| db.item());
    let attempt = db.start(item);
    db.block(item, first);
    db.block(item, second);
    db.move_to(first, ItemState::Done);
    assert_eq!(db.owed(), [], "one is left");
    db.move_to(second, ItemState::Canceled);
    // The daemon ends before anyone was told.
    let db = db.reopened();
    assert_eq!(db.owed(), [(attempt, finished(second))]);
    let over = db.state.waits_over().unwrap().remove(0);
    assert_eq!(over.item, item);
    let told = db.state.tell_wait_over(&over, Some(&message()), 9).unwrap();
    assert!(told.is_some());
    let db = db.reopened();
    assert_eq!(db.owed(), []);
    assert_eq!(
        db.state.tell_wait_over(&over, Some(&message()), 9).unwrap(),
        None,
        "again"
    );
    let sent = db
        .state
        .undelivered_messages(Recipient::Session { session: 1 })
        .unwrap();
    assert_eq!(sent.len(), 1);
}

#[test]
fn with_nobody_to_tell_nothing_piles_up() {
    let db = db();
    let [item, blocker] = std::array::from_fn(|_| db.item());
    db.start(item);
    db.block(item, blocker);
    db.move_to(blocker, ItemState::Done);
    let over = db.state.waits_over().unwrap().remove(0);
    assert_eq!(db.state.tell_wait_over(&over, None, 9).unwrap(), None);
    assert_eq!(db.owed(), []);
    assert_eq!(db.state.recipients_waiting().unwrap(), []);
}

/// Each way the news gets old before anyone was told.
#[test]
fn old_news_is_never_told() {
    type Then = fn(&Db, ItemId, ItemId, AttemptId);
    let ways: [(&str, Then); 6] = [
        ("a new blocker", |db, item, _, _| db.block(item, db.item())),
        ("the blocker reopened", |db, _, blocker, _| {
            db.move_to(blocker, ItemState::Todo)
        }),
        ("ready", |db, _, _, attempt| {
            db.attempt(attempt, AttemptChange::Report(ReadyContent::Unread))
        }),
        ("dropped", |db, _, _, attempt| db.attempt(attempt, AttemptChange::Drop)),
        ("finished", |db, item, _, _| db.move_to(item, ItemState::Done)),
        ("canceled", |db, item, _, _| db.move_to(item, ItemState::Canceled)),
    ];
    for (way, then) in ways {
        let db = db();
        let [item, blocker] = std::array::from_fn(|_| db.item());
        let attempt = db.start(item);
        db.block(item, blocker);
        db.move_to(blocker, ItemState::Done);
        let over = db.state.waits_over().unwrap().remove(0);
        then(&db, item, blocker, attempt);
        assert_eq!(db.owed(), [], "{way}");
        // Someone who had read it just before.
        assert_eq!(
            db.state.tell_wait_over(&over, Some(&message()), 9).unwrap(),
            None,
            "{way}"
        );
        assert_eq!(db.state.recipients_waiting().unwrap(), [], "{way}");
    }
    // Going on to build doesn't make it old, and neither does a blocker that's finished already.
    let db = db();
    let [item, blocker] = std::array::from_fn(|_| db.item());
    let attempt = db.start(item);
    db.block(item, blocker);
    db.move_to(blocker, ItemState::Done);
    db.attempt(attempt, AttemptChange::Implement);
    let done = db.item();
    db.move_to(done, ItemState::Done);
    db.block(item, done);
    assert_eq!(db.owed(), [(attempt, finished(blocker))]);
}

#[test]
fn only_work_under_way_is_owed_the_end() {
    let db = db();
    let [item, blocker] = std::array::from_fn(|_| db.item());
    let [planning, implementing, ready, dropped] = std::array::from_fn(|_| db.start(item));
    db.attempt(implementing, AttemptChange::Implement);
    db.attempt(ready, AttemptChange::Report(ReadyContent::Unread));
    db.attempt(dropped, AttemptChange::Drop);
    db.block(item, blocker);
    db.move_to(blocker, ItemState::Done);
    let end = finished(blocker);
    assert_eq!(db.owed(), [(planning, end.clone()), (implementing, end)]);
}

/// The blocker's work lands, whoever merged it: by the daemon's own merge, and by a read that finds its pull request merged.
#[test]
fn a_merge_of_the_blocker_ends_the_wait() {
    for read in [false, true] {
        let db = db();
        let [item, blocker] = std::array::from_fn(|_| db.item());
        let (attempt, theirs) = (db.start(item), db.start(blocker));
        db.block(item, blocker);
        let deliver = AttemptChange::Deliver(NewDelivery {
            branch: "p-2".into(),
            target: "main".into(),
            title: None,
        });
        db.attempt(theirs, deliver);
        let delivery = db.state.attempt(theirs).unwrap().unwrap().deliveries[0].id;
        if read {
            let repository = ForgeRepository::github("github.com", "o/r").unwrap();
            let pull = NewPullRequest {
                repository: repository.clone(),
                number: 1,
                url: "https://github.com/o/r/pull/1".into(),
                title: "Fix login".into(),
            };
            db.attempt(theirs, AttemptChange::PullRequest { delivery, pull });
            assert_eq!(db.owed(), [], "submitted isn't done");
            let reading = PullRequestReading {
                found: FoundPullRequest::Merged {
                    target: "main".into(),
                    commit: "c1".into(),
                    at: 8,
                },
                checks: None,
                at: 9,
            };
            db.state
                .read_pull_request(&repository, 1, reading, Mover::Piton)
                .unwrap();
        } else {
            let landed = Landed {
                target: "main".into(),
                commit: "c1".into(),
                how: MergeWay::Local,
                at: 8,
            };
            db.attempt(theirs, AttemptChange::Land { delivery, landed });
        }
        assert_eq!(db.owed(), [(attempt, finished(blocker))], "read: {read}");
    }
}

/// A blocker that's finished with its attempt counts as any other.
#[test]
fn finishing_the_blockers_attempt_ends_the_wait() {
    let db = db();
    let [item, blocker] = std::array::from_fn(|_| db.item());
    let (attempt, theirs) = (db.start(item), db.start(blocker));
    db.block(item, blocker);
    db.attempt(theirs, AttemptChange::Drop);
    assert_eq!(db.holds(item), [Hold::Waits], "dropping an attempt finishes nothing");
    db.attempt(theirs, AttemptChange::Reopen(Reopened::Planning));
    db.attempt(theirs, AttemptChange::FinishUnseen);
    assert_eq!(db.owed(), [(attempt, finished(blocker))]);
    db.attempt(theirs, AttemptChange::Reopen(Reopened::Planning));
    assert_eq!((db.owed(), db.holds(item)), (vec![], vec![Hold::Waits]));
}

#[test]
fn who_removes_the_last_blocker_isnt_told() {
    for (remover, told) in [(None, [true, true]), (Some(0), [false, true]), (Some(1), [true, false])] {
        let db = db();
        let [item, blocker] = std::array::from_fn(|_| db.item());
        let attempts = [db.start(item), db.start(item)];
        db.block(item, blocker);
        let by = BlockedBy::Item(blocker);
        db.unblock(item, by.clone(), remover.map(|own: usize| attempts[own]));
        let db = db.reopened();
        let owed: Vec<AttemptId> = db.owed().into_iter().map(|(attempt, _)| attempt).collect();
        assert_eq!(attempts.map(|attempt| owed.contains(&attempt)), told, "{remover:?}");
        let end = WaitEnd::Removed(SeenBlocker::Named(by));
        assert!(db.owed().iter().all(|(_, owed)| *owed == end));
        assert_eq!(db.holds(item), []);
    }
}

#[test]
fn only_the_user_waives_and_a_new_blocker_blocks_again() {
    let db = db();
    let [item, first, done, new] = std::array::from_fn(|_| db.item());
    db.start(item);
    db.move_to(done, ItemState::Done);
    db.block(item, first);
    db.block(item, done);
    for by in [Mover::Agent, Mover::Tracker, Mover::Piton] {
        let waived = db.change(item, BlockerChange::Waive, by);
        assert_eq!(refused(waived), ItemRefusal::OnlyUserWaives);
    }
    assert_eq!(db.holds(item), [Hold::Waits, Hold::Finished]);
    db.waive(item);
    assert_eq!(db.holds(item), [Hold::Waived, Hold::Finished]);
    assert_eq!(db.owed(), [], "the user said so");
    db.block(item, first);
    assert_eq!(db.holds(item), [Hold::Waived, Hold::Finished], "added again");
    db.block(item, new);
    db.move_to(first, ItemState::Done);
    assert_eq!(db.owed(), [], "the new one is left");
    db.move_to(done, ItemState::Todo);
    assert_eq!(
        db.holds(item),
        [Hold::Finished, Hold::Waits, Hold::Waits],
        "one that was finished when the user said it isn't waived"
    );
}

/// For work without a tracker, and for an issue Piton only knows about.
#[test]
fn a_reopened_blocker_blocks_again_also_a_waived_one() {
    for waived in [false, true] {
        let db = db();
        let [item, blocker] = std::array::from_fn(|_| db.item());
        let theirs = db.known(7);
        db.block(item, blocker);
        db.block_by(item, by_issue(&db, 7, TODO, 1)).unwrap();
        if waived {
            db.waive(item);
        }
        db.move_to(blocker, ItemState::Done);
        db.read(&theirs, Standing::Closed, 2).unwrap();
        assert_eq!(db.holds(item), [Hold::Finished; 2]);
        db.move_to(blocker, ItemState::Todo);
        db.read(&theirs, Standing::Open, 3).unwrap();
        assert_eq!(db.holds(item), [Hold::Waits; 2], "waived: {waived}");
    }
}

#[test]
fn a_known_issue_is_as_far_as_its_last_read() {
    let db = db();
    let (one, two) = (db.item(), db.item());
    let attempt = db.start(one);
    assert_eq!(
        refused(db.block_by(one, by_issue(&db, 7, TODO, 3))),
        ItemRefusal::UnknownIssue
    );
    let theirs = db.known(7);
    db.read(&theirs, DONE, 1).unwrap();
    db.block_by(one, by_issue(&db, 7, TODO, 3)).unwrap();
    assert_eq!(db.holds(one), [Hold::Waits], "what nothing waited for wasn't kept");
    db.read(&theirs, DONE, 2).unwrap();
    assert_eq!(db.holds(one), [Hold::Waits], "an older read");
    // Another item's agent reads it as it adds it.
    db.block_by(two, by_issue(&db, 7, DONE, 4)).unwrap();
    assert_eq!(
        (db.holds(one), db.holds(two)),
        (vec![Hold::Finished], vec![Hold::Finished])
    );
    let end = WaitEnd::Finished(SeenBlocker::Named(BlockedBy::Issue(theirs.clone())));
    let db = db.reopened();
    assert_eq!(db.owed(), [(attempt, end)]);
    db.unblock(two, BlockedBy::Issue(theirs), None);
    db.unblock(two, BlockedBy::Issue(issue(8)), None);
    assert_eq!((db.holds(one).len(), db.holds(two).len()), (1, 0));
}

/// Another project's blocker holds work up as any other, and its end is owed like any other, without a word of which it was.
#[test]
fn another_projects_blocker_ends_a_wait_without_its_name() {
    let db = db();
    let [item, own] = std::array::from_fn(|_| db.item());
    let there = db.elsewhere();
    let attempt = db.start(item);
    let elsewhere = WaitEnd::Finished(SeenBlocker::Elsewhere);
    db.block(item, there);
    assert_eq!(db.holds(item), [Hold::Waits]);
    for closed in [ItemState::Done, ItemState::Canceled] {
        db.move_to(there, closed);
        assert_eq!(
            (db.holds(item), db.owed()),
            (vec![Hold::Finished], vec![(attempt, elsewhere.clone())]),
            "the only one, {closed:?}"
        );
        let kept = "SELECT wait_over FROM attempts WHERE wait_over IS NOT NULL";
        let kept = db.state.items().rows(kept, [], |row| row.get::<_, String>(0)).unwrap();
        assert_eq!(kept, [r#"{"finished":"elsewhere"}"#]);
        db.move_to(there, ItemState::Todo);
        assert_eq!(db.owed(), [], "reopened");
    }
    db.block(item, own);
    db.move_to(own, ItemState::Done);
    assert_eq!(db.owed(), [], "one is left");
    db.move_to(there, ItemState::Done);
    assert_eq!(db.owed(), [(attempt, elsewhere)], "the last one");
    db.move_to(own, ItemState::Todo);
    db.move_to(own, ItemState::Done);
    assert_eq!(
        db.owed(),
        [(attempt, finished(own))],
        "the last one is its own project's"
    );
    db.move_to(there, ItemState::Todo);
    db.unblock(item, BlockedBy::Item(there), None);
    assert_eq!(
        db.owed(),
        [(attempt, WaitEnd::Removed(SeenBlocker::Elsewhere))],
        "removed"
    );
}

#[test]
fn what_cant_block() {
    let db = db();
    let item = db.item();
    assert_eq!(
        refused(db.block_by(item, NewBlocker::Item(item))),
        ItemRefusal::BlocksItself
    );
    assert_eq!(
        refused(db.block_by(item, NewBlocker::Item(ItemId(99)))),
        ItemRefusal::UnknownItem
    );
    assert_eq!(
        refused(db.block_by(ItemId(99), NewBlocker::Item(item))),
        ItemRefusal::UnknownItem
    );
}

#[test]
fn a_change_of_its_blockers_is_a_change_of_the_item() {
    let db = db();
    let [item, blocker] = std::array::from_fn(|_| db.item());
    let updated = || db.state.item(item).unwrap().unwrap().updated_at;
    let add = || BlockerChange::Add(NewBlocker::Item(blocker));
    db.state.change_item_blockers(item, add(), Mover::User, 50).unwrap();
    assert_eq!(updated(), 50);
    db.state.change_item_blockers(item, add(), Mover::User, 60).unwrap();
    db.move_to(blocker, ItemState::Done);
    assert_eq!(updated(), 50, "nothing about it changed");

    // An issue added again with a newer reading: what reads it says how far it is, not this.
    let item = db.item();
    db.known(7);
    let updated = || db.state.item(item).unwrap().unwrap().updated_at;
    let add = |standing, at| {
        let change = BlockerChange::Add(by_issue(&db, 7, standing, at));
        db.state.change_item_blockers(item, change, Mover::User, at).unwrap();
    };
    add(TODO, 50);
    db.state
        .change_item_blockers(item, BlockerChange::Waive, Mover::User, 51)
        .unwrap();
    add(DONE, 60);
    assert_eq!((db.holds(item), updated()), (vec![Hold::Waived], 51));
    db.read(&issue(7), DONE, 61).unwrap();
    assert_eq!((db.holds(item), updated()), (vec![Hold::Finished], 51));
}

/// What the database refuses by itself, whatever the code above it does.
#[test]
fn the_database_keeps_its_own_rules() {
    let db = db();
    let [item, blocker] = std::array::from_fn(|_| db.item());
    db.block(item, blocker);
    let ready = db.start(item);
    db.attempt(ready, AttemptChange::Report(ReadyContent::Unread));
    let [kept, dropped] = std::array::from_fn(|_| db.start(db.item()));
    db.attempt(kept, AttemptChange::FinishUnseen);
    db.attempt(dropped, AttemptChange::Drop);
    let (item, blocker, ready) = (item.0, blocker.0, ready.0);
    for (what, sql) in [
        (
            "itself",
            format!("INSERT INTO blockers (item, by_item) VALUES ({item}, {item})"),
        ),
        (
            "one twice",
            format!("INSERT INTO blockers (item, by_item) VALUES ({item}, {blocker})"),
        ),
        ("nothing", format!("INSERT INTO blockers (item) VALUES ({blocker})")),
        (
            "no such issue",
            format!("INSERT INTO blockers (item, by_remote) VALUES ({item}, 99)"),
        ),
        (
            "owed when ready",
            format!("UPDATE attempts SET wait_over = '{{}}' WHERE id = {ready}"),
        ),
        (
            "owed when kept",
            format!("UPDATE attempts SET wait_over = '{{}}' WHERE id = {}", kept.0),
        ),
        (
            "owed when dropped",
            format!("UPDATE attempts SET wait_over = '{{}}' WHERE id = {}", dropped.0),
        ),
    ] {
        assert!(db.state.conn().execute(&sql, []).is_err(), "{what}");
    }
}

/// A board's read goes from its own items to their blockers by the indexes, whatever other projects have.
#[test]
fn a_projects_blockers_are_found_by_the_indexes() {
    let db = db();
    let query = format!("EXPLAIN QUERY PLAN {}", blockers_query(OF_PROJECT));
    let plan = db
        .state
        .items()
        .rows(&query, params![1], |row| row.get::<_, String>(3))
        .unwrap();
    assert!(plan.iter().any(|step| step.starts_with("SEARCH")), "{plan:?}");
    assert!(plan.iter().all(|step| !step.starts_with("SCAN")), "{plan:?}");
}

/// What a plain calculation keeps beside the database, from the changes: of the database it reads
/// only which attempts there are and their stages, which have tests of their own.
#[derive(Default)]
struct Model {
    /// Each item's blockers, in order, with whether the user waived them.
    blockers: BTreeMap<ItemId, Vec<(BlockedBy, bool)>>,
    /// The issues something waited for, by the project whose tracker they're read on, and whether each is finished.
    issues: BTreeMap<(ProjectId, TrackerItemId), bool>,
    /// The items of the other project, and both projects.
    elsewhere: Vec<ItemId>,
    projects: Vec<ProjectId>,
    closed: BTreeSet<ItemId>,
    owed: BTreeMap<AttemptId, WaitEnd>,
}

impl Model {
    fn project(&self, item: ItemId) -> ProjectId {
        self.projects[usize::from(self.elsewhere.contains(&item))]
    }

    /// Whether what blocks `item` is finished.
    fn finished(&self, item: ItemId, by: &BlockedBy) -> bool {
        match by {
            BlockedBy::Item(item) => self.closed.contains(item),
            BlockedBy::Issue(issue) => self.issues[&(self.project(item), issue.clone())],
        }
    }

    fn holds(&self, item: ItemId) -> Vec<(BlockedBy, Hold)> {
        let of = self.blockers.get(&item).into_iter().flatten();
        of.map(|(by, waived)| {
            let hold = match (self.finished(item, by), waived) {
                (true, _) => Hold::Finished,
                (false, true) => Hold::Waived,
                (false, false) => Hold::Waits,
            };
            (by.clone(), hold)
        })
        .collect()
    }

    fn waits(&self, item: ItemId) -> bool {
        self.holds(item).iter().any(|(_, hold)| *hold == Hold::Waits)
    }

    /// A waiver ends with its blocker.
    fn end_waivers(&mut self) {
        let of = |(item, by): (&ItemId, &Vec<(BlockedBy, bool)>)| -> Vec<(ItemId, BlockedBy)> {
            by.iter().map(|(by, _)| (*item, by.clone())).collect()
        };
        let all: Vec<(ItemId, BlockedBy)> = self.blockers.iter().flat_map(of).collect();
        let done: Vec<(ItemId, BlockedBy)> = all.into_iter().filter(|(item, by)| self.finished(*item, by)).collect();
        for (item, by) in &mut self.blockers {
            for (by, waived) in by {
                *waived &= !done.contains(&(*item, by.clone()));
            }
        }
    }
}

/// Random changes over two projects: after each, what holds each item up, and who's owed the end of a wait, is what the
/// plain calculation says.
#[test]
fn whatever_happens_who_waits_and_whos_owed_is_true() {
    let db = db();
    let items: Vec<ItemId> = (0..5)
        .map(|_| db.item())
        .chain([db.elsewhere(), db.elsewhere()])
        .collect();
    let elsewhere = &items[5..];
    let issues = [db.known(1), db.known(2)];
    let mut random = fastrand::Rng::with_seed(1122);
    let mut model = Model {
        elsewhere: elsewhere.to_vec(),
        projects: vec![db.own.0, db.other.0],
        ..Model::default()
    };
    let (mut done, mut refusals, mut ends, mut waived) = (0, 0, 0, 0);
    for at in 10..4010 {
        let before: Vec<bool> = items.iter().map(|item| model.waits(*item)).collect();
        let item = items[random.usize(..items.len())];
        let by = items[random.usize(..items.len())];
        let theirs = issues[random.usize(..2)].clone();
        let blocker = match random.bool() {
            true => BlockedBy::Item(by),
            false => BlockedBy::Issue(theirs.clone()),
        };
        let (standing, closed) = [
            (TODO, false),
            (DONE, true),
            (Standing::Open, false),
            (Standing::Closed, true),
        ][random.usize(..4)];
        let attempts = db.state.item_attempts(item).unwrap();
        let attempt = (!attempts.is_empty()).then(|| attempts[random.usize(..attempts.len())].id);
        // What ends the waits this change ends, and the attempt whose agent made it.
        let mut end = Some(finished(item));
        let mut knows = None;
        // Whether this change, unless it's refused, closes or opens the item.
        let mut closes = None;
        let result = match (random.usize(..10), attempt) {
            (0 | 1, _) => {
                let new = match &blocker {
                    BlockedBy::Item(by) => NewBlocker::Item(*by),
                    BlockedBy::Issue(issue) => NewBlocker::Issue {
                        issue: issue.clone(),
                        through: db.through[usize::from(elsewhere.contains(&item))],
                        standing,
                        at,
                    },
                };
                end = Some(WaitEnd::Finished(SeenBlocker::Named(blocker.clone())));
                let added = db
                    .state
                    .change_item_blockers(item, BlockerChange::Add(new), Mover::Agent, at);
                let project = model.project(item);
                let own = model.blockers.entry(item).or_default();
                if added.is_ok() && !own.iter().any(|(by, _)| *by == blocker) {
                    own.push((blocker.clone(), false));
                    match &blocker {
                        BlockedBy::Item(_) => {}
                        BlockedBy::Issue(issue) => drop(model.issues.insert((project, issue.clone()), closed)),
                    }
                }
                added.map(drop)
            }
            (2 | 7, _) => {
                // One it has, when it has any.
                let own = model.blockers.entry(item).or_default();
                let blocker = match own.len() {
                    0 => blocker,
                    some => own[random.usize(..some)].0.clone(),
                };
                own.retain(|(by, _)| *by != blocker);
                end = Some(WaitEnd::Removed(SeenBlocker::Named(blocker.clone())));
                knows = attempt.filter(|_| random.bool());
                let change = BlockerChange::Remove {
                    blocker,
                    by_attempt: knows,
                };
                db.state.change_item_blockers(item, change, Mover::Agent, at).map(drop)
            }
            (3, _) if random.usize(..3) == 0 => {
                let open: Vec<bool> = model.holds(item).iter().map(|(_, h)| *h != Hold::Finished).collect();
                for ((_, waived), open) in model.blockers.entry(item).or_default().iter_mut().zip(open) {
                    *waived |= open;
                }
                waived += usize::from(before[items.iter().position(|own| *own == item).unwrap()]);
                // The user ended the wait: nobody is told.
                end = None;
                db.state
                    .change_item_blockers(item, BlockerChange::Waive, Mover::User, at)
                    .map(drop)
            }
            (4, _) => {
                end = Some(WaitEnd::Finished(SeenBlocker::Named(BlockedBy::Issue(theirs.clone()))));
                let project = model.project(item);
                let through = db.through[usize::from(project == db.other.0)];
                let known = model.issues.entry((project, theirs.clone()));
                known.and_modify(|is| *is = closed);
                db.state
                    .read_remote_item(through, &theirs, RemoteReading::Standing(standing), at)
            }
            (3 | 5 | 6, _) => {
                use ItemState::*;
                // Mostly open, so there's work to be held up.
                let to = [
                    Backlog, Todo, InProgress, InProgress, InProgress, InProgress, Done, Canceled,
                ];
                let to = to[random.usize(..to.len())];
                closes = Some(matches!(to, Done | Canceled));
                let change = ItemChange::State { to, by: Mover::User };
                let rules = match elsewhere.contains(&item) {
                    true => &db.other.1,
                    false => &db.own.1,
                };
                db.state.change_item(item, change, rules, at).map(drop)
            }
            (_, Some(attempt)) if random.usize(..4) > 0 => {
                let change;
                (change, closes) = match random.usize(..12) {
                    0 => (AttemptChange::Plan, None),
                    1 => (AttemptChange::Implement, None),
                    2 => (AttemptChange::Report(ReadyContent::Unread), None),
                    3 => (AttemptChange::FinishUnseen, Some(true)),
                    4 => (AttemptChange::Drop, None),
                    _ => (AttemptChange::Reopen(Reopened::Implementing), Some(false)),
                };
                db.state.change_attempt(attempt, change, Mover::User, at).map(drop)
            }
            _ => {
                closes = Some(false);
                db.state
                    .start_attempt(item, AttemptBranches::Unnamed, Mover::Agent, at)
                    .map(drop)
            }
        };
        match result {
            Ok(()) => {
                done += 1;
                match closes {
                    Some(true) => drop(model.closed.insert(item)),
                    Some(false) => drop(model.closed.remove(&item)),
                    None => {}
                }
            }
            Err(ItemError::Refused(_)) => refusals += 1,
            Err(e @ ItemError::State(_)) => panic!("{at}: the database refused what the rules let through: {e}"),
        }
        model.end_waivers();
        for (index, item) in items.iter().enumerate() {
            let kept = db.state.item_blockers(*item).unwrap();
            let kept: Vec<_> = kept.iter().map(|b| (b.by.named(), b.hold)).collect();
            assert_eq!(kept, model.holds(*item), "{at}: {item:?}");
            let seen = |by: &SeenBlocker| match by {
                SeenBlocker::Named(BlockedBy::Item(by)) if model.project(*by) != model.project(*item) => {
                    SeenBlocker::Elsewhere
                }
                SeenBlocker::Named(_) | SeenBlocker::Elsewhere => by.clone(),
            };
            let told = end.as_ref().map(|end| match end {
                WaitEnd::Finished(by) => WaitEnd::Finished(seen(by)),
                WaitEnd::Removed(by) => WaitEnd::Removed(seen(by)),
            });
            for attempt in db.state.item_attempts(*item).unwrap() {
                let under_way = matches!(attempt.stage.name(), StageName::Planning | StageName::Implementing);
                if model.waits(*item) || !under_way {
                    model.owed.remove(&attempt.id);
                } else if before[index]
                    && knows != Some(attempt.id)
                    && let Some(end) = &told
                {
                    ends += 1;
                    model.owed.insert(attempt.id, end.clone());
                }
            }
        }
        assert_eq!(db.owed().into_iter().collect::<BTreeMap<_, _>>(), model.owed, "{at}");
    }
    assert!(
        done > 2000 && refusals > 200 && ends > 50 && waived > 20,
        "{done} done, {refusals} refused, {ends} ends, {waived} waived"
    );
    assert_eq!(db.reopened().owed().into_iter().collect::<BTreeMap<_, _>>(), model.owed);
}
