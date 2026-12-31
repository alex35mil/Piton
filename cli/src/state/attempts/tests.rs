//! The attempts in a real database file, reopened where it matters: each rule of their life, their item's with it, both
//! histories, what the database refuses by itself, and random changes after which everything still fits together.

use super::*;
use crate::{
    project::{
        place::CheckoutPlace,
        shipped::{Compared, ShippedContent},
    },
    work::{
        DeliveryOutcome, FoundPullRequest, ItemChange, ItemError, ItemKind, ItemRules, KeptState, NewItem, Writer,
        plain_rules,
    },
};

const TASK: ItemKind = ItemKind::Task { kind: None };

struct Db {
    dir: tempfile::TempDir,
    state: State,
    project: ProjectId,
    rules: ItemRules,
}

fn project(dir: &tempfile::TempDir, state: &State, name: &str) -> (ProjectId, ItemRules) {
    let path = dir.path().join(name);
    std::fs::create_dir_all(&path).unwrap();
    let source = CheckoutPlace::at(&path).unwrap().source().to_path_buf();
    (state.project_at(&source).unwrap().unwrap().id, plain_rules(&source))
}

fn db() -> Db {
    let dir = tempfile::tempdir().unwrap();
    let state = State::open(&dir.path().join("piton.db")).unwrap();
    let (project, rules) = project(&dir, &state, "app");
    Db {
        dir,
        state,
        project,
        rules,
    }
}

impl Db {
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

    fn try_add(&self, kind: ItemKind, title: &str, parent: Option<ItemId>) -> Result<Item> {
        let new = NewItem {
            project: self.project,
            kind,
            title: title.into(),
            text: String::new(),
            writer: Writer::User,
            state: ItemState::Todo,
            by: Mover::User,
            priority: None,
            parent,
            labels: Vec::new(),
        };
        self.state.add_item(new, &self.rules, 1)
    }

    fn add(&self, kind: ItemKind, parent: Option<ItemId>) -> ItemId {
        self.try_add(kind, "Fix login", parent).unwrap().id
    }

    fn task(&self) -> ItemId {
        self.add(TASK, None)
    }

    fn start(&self, item: ItemId) -> AttemptId {
        self.try_start(item, AttemptBranches::Unnamed).unwrap().id
    }

    fn try_start(&self, item: ItemId, branches: AttemptBranches) -> Result<Attempt> {
        self.state.start_attempt(item, branches, Mover::Agent, 10)
    }

    fn change(&self, attempt: AttemptId, change: AttemptChange, by: Mover) -> Result<Attempt> {
        self.state.change_attempt(attempt, change, by, 20)
    }

    fn agent(&self, attempt: AttemptId, change: AttemptChange) -> Result<Attempt> {
        self.change(attempt, change, Mover::Agent)
    }

    fn user(&self, attempt: AttemptId, change: AttemptChange) -> Result<Attempt> {
        self.change(attempt, change, Mover::User)
    }

    fn move_item(&self, item: ItemId, to: ItemState, by: Mover) -> Result<Item> {
        self.state
            .change_item(item, ItemChange::State { to, by }, &self.rules, 30)
    }

    /// Adds a delivery to `attempt`; its number there is its branch's.
    fn deliver(&self, attempt: AttemptId, title: Option<&str>) -> DeliveryId {
        let changed = self.agent(attempt, delivery(title)).unwrap();
        changed.deliveries.last().unwrap().id
    }

    fn land(&self, attempt: AttemptId, delivery: DeliveryId) -> Result<Attempt> {
        self.change(
            attempt,
            AttemptChange::Land {
                delivery,
                landed: landed("c1"),
            },
            Mover::Piton,
        )
    }

    fn attempt(&self, attempt: AttemptId) -> Attempt {
        self.state.attempt(attempt).unwrap().unwrap()
    }

    fn stage(&self, attempt: AttemptId) -> StageName {
        self.attempt(attempt).stage.name()
    }

    fn item_state(&self, item: ItemId) -> ItemState {
        self.state.item(item).unwrap().unwrap().state.state()
    }

    fn read(&self, number: u64, found: FoundPullRequest, at: u64) -> Option<Attempt> {
        let reading = PullRequestReading {
            found,
            checks: Some(Checks::Passing),
            at,
        };
        self.state
            .read_pull_request(&repository(), number, reading, Mover::Piton)
            .unwrap()
    }
}

fn refused<T: std::fmt::Debug>(result: Result<T>) -> ItemRefusal {
    match result {
        Err(ItemError::Refused(refusal)) => refusal,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn own(name: &str) -> AttemptBranches {
    AttemptBranches::Own {
        name: name.into(),
        start: "main".into(),
        target: "main".into(),
    }
}

fn delivery(title: Option<&str>) -> AttemptChange {
    AttemptChange::Deliver(NewDelivery {
        branch: "p-1".into(),
        target: "main".into(),
        title: title.map(str::to_string),
    })
}

fn drop_delivery(delivery: DeliveryId) -> AttemptChange {
    AttemptChange::DropDelivery {
        delivery,
        why: DropDelivery::GivenUp,
    }
}

fn landed(commit: &str) -> Landed {
    Landed {
        target: "main".into(),
        commit: commit.into(),
        how: MergeWay::Local,
        at: 15,
    }
}

fn repository() -> ForgeRepository {
    ForgeRepository::github("github.com", "o/r").unwrap()
}

fn pull(delivery: DeliveryId, number: u64) -> AttemptChange {
    AttemptChange::PullRequest {
        delivery,
        pull: NewPullRequest {
            repository: repository(),
            number,
            url: format!("https://github.com/o/r/pull/{number}"),
            title: format!("PR {number}"),
        },
    }
}

fn merged(commit: &str, at: u64) -> FoundPullRequest {
    FoundPullRequest::Merged {
        target: "main".into(),
        commit: commit.into(),
        at,
    }
}

fn shipped(bytes: &str) -> ShippedContent {
    ShippedContent::for_test("p-1", &[("a.rs", bytes)])
}

fn settled(bytes: &str) -> AttemptChange {
    AttemptChange::Compared {
        when: Compared::Settled,
        shipped: shipped(bytes),
    }
}

/// From the start to the merge, with both histories, and everything as it was after a restart.
#[test]
fn a_whole_task_is_done_by_its_merge() {
    let db = db();
    let item = db.task();
    let attempt = db.state.start_attempt(item, own("p-1"), Mover::User, 10).unwrap();
    assert_eq!((attempt.number, &attempt.stage), (1, &AttemptStage::Planning));
    assert_eq!(db.item_state(item), ItemState::InProgress);
    let id = attempt.id;
    db.agent(id, AttemptChange::Implement).unwrap();
    // The same again: nothing to record.
    db.agent(id, AttemptChange::Implement).unwrap();
    let whole = db.deliver(id, None);
    let content = ReadyContent::Recorded { shipped: shipped("1") };
    db.agent(id, AttemptChange::Report(content.clone())).unwrap();
    // A question leaves it ready, an edit doesn't.
    db.change(id, settled("1"), Mover::Piton).unwrap();
    assert_eq!(
        db.attempt(id).stage,
        AttemptStage::Ready {
            content: content.clone()
        }
    );
    db.change(id, settled("2"), Mover::Piton).unwrap();
    assert_eq!(db.stage(id), StageName::Implementing);
    db.agent(id, AttemptChange::Report(content)).unwrap();
    db.agent(id, pull(whole, 7)).unwrap();
    assert_eq!(db.attempt(id).deliveries[0].state, DeliveryState::Submitted);
    db.read(7, FoundPullRequest::Open, 40).unwrap();
    assert_eq!(db.stage(id), StageName::Ready);
    let kept = db.read(7, merged("abc", 45), 50).unwrap();

    let db = db.reopened();
    assert_eq!(db.attempt(id), kept);
    assert_eq!(kept.stage, AttemptStage::Kept { at: 50 });
    assert_eq!(
        kept.deliveries[0].state,
        DeliveryState::Merged(Merge {
            target: "main".into(),
            commit: Some("abc".into()),
            how: MergeWay::PullRequest,
            at: 45,
        })
    );
    let read = kept.deliveries[0].pull_requests[0].read.unwrap();
    assert_eq!((read.state, read.checks), (PullState::Merged, Some(Checks::Passing)));
    assert_eq!(db.state.item(item).unwrap().unwrap().state, KeptState::Done { at: 50 });
    use StageName::*;
    let stages: Vec<_> = db.state.attempt_stages(item).unwrap();
    assert!(stages.iter().all(|change| change.attempt == id));
    let stages: Vec<_> = stages.iter().map(|c| (c.was, c.became, c.by, c.at)).collect();
    assert_eq!(
        stages,
        [
            (None, Planning, Mover::User, 10),
            (Some(Planning), Implementing, Mover::Agent, 20),
            (Some(Implementing), Ready, Mover::Agent, 20),
            (Some(Ready), Implementing, Mover::Piton, 20),
            (Some(Implementing), Ready, Mover::Agent, 20),
            (Some(Ready), Kept, Mover::Piton, 50),
        ]
    );
    // The item's own history has only its states.
    let states: Vec<_> = db.state.item_history(item).unwrap();
    let states: Vec<_> = states.iter().map(|c| (c.became, c.by, c.at)).collect();
    assert_eq!(
        states,
        [
            (ItemState::Todo, Mover::User, 1),
            (ItemState::InProgress, Mover::User, 10),
            (ItemState::Done, Mover::Piton, 50),
        ]
    );
}

/// Each way something lands, kept with its commit, target, and time.
#[test]
fn every_way_leaves_a_merge_record() {
    let db = db();
    let ways = [
        MergeWay::PullRequest,
        MergeWay::Local,
        MergeWay::Direct,
        MergeWay::Outside,
    ];
    let attempts = ways.map(|how| {
        let attempt = db.start(db.task());
        let delivery = db.deliver(attempt, None);
        let landed = Landed {
            // Landed elsewhere than it was meant for.
            target: "next".into(),
            how,
            ..landed("c9")
        };
        db.agent(attempt, AttemptChange::Land { delivery, landed }).unwrap();
        attempt
    });
    let db = db.reopened();
    for (attempt, how) in attempts.into_iter().zip(ways) {
        let merge = Merge {
            target: "next".into(),
            commit: Some("c9".into()),
            how,
            at: 15,
        };
        let attempt = db.attempt(attempt);
        assert_eq!(attempt.deliveries[0].state, DeliveryState::Merged(merge));
        assert_eq!(attempt.stage.name(), StageName::Kept);
    }
}

/// A merged part leaves the stage and the item as they were; only the user, or the tracker, says that the Task is done.
#[test]
fn a_task_in_parts_waits_for_the_user() {
    let db = db();
    let item = db.task();
    let attempt = db.start(item);
    db.agent(attempt, AttemptChange::InParts).unwrap();
    assert_eq!(
        refused(db.agent(attempt, delivery(None))),
        ItemRefusal::PartWithoutTitle
    );
    let first = db.deliver(attempt, Some("First"));
    assert_eq!(
        refused(db.agent(attempt, delivery(Some("Second")))),
        ItemRefusal::DeliveryUnderWay
    );
    assert_eq!(refused(db.user(attempt, AttemptChange::Finish)), ItemRefusal::NotMerged);
    db.agent(attempt, AttemptChange::Report(ReadyContent::Unread)).unwrap();
    db.land(attempt, first).unwrap();
    assert_eq!(
        (db.stage(attempt), db.item_state(item)),
        (StageName::Ready, ItemState::InProgress)
    );
    // Between parts: the agent can't finish it, not by the item either.
    for by in [Mover::Agent, Mover::Piton] {
        for change in [AttemptChange::Finish, AttemptChange::FinishUnseen] {
            assert_eq!(refused(db.change(attempt, change, by)), ItemRefusal::OnlyUserFinishes);
        }
        assert_eq!(
            refused(db.move_item(item, ItemState::Done, by)),
            ItemRefusal::OnlyUserFinishes
        );
    }
    let second = db.deliver(attempt, Some("Second"));
    db.land(attempt, second).unwrap();
    let kept = db.user(attempt, AttemptChange::Finish).unwrap();
    assert_eq!(kept.stage.name(), StageName::Kept);
    assert_eq!(db.item_state(item), ItemState::Done);
    let titles: Vec<_> = kept.deliveries.iter().map(|d| d.title.as_deref()).collect();
    assert_eq!(titles, [Some("First"), Some("Second")]);
}

#[test]
fn a_task_is_set_to_ship_in_parts_before_anything_of_it_is_submitted() {
    let db = db();
    let parts = |attempt| db.agent(attempt, AttemptChange::InParts);
    // What it's already working on is its first part.
    let attempt = db.start(db.task());
    db.deliver(attempt, None);
    let changed = parts(attempt).unwrap();
    assert_eq!(changed.deliveries[0].title.as_deref(), Some("Fix login"));
    parts(attempt).unwrap();

    let attempt = db.start(db.task());
    let whole = db.deliver(attempt, None);
    db.agent(attempt, AttemptChange::Submit(whole)).unwrap();
    assert_eq!(refused(parts(attempt)), ItemRefusal::AlreadySubmitted);
    // What was given up before a submission is no part.
    let attempt = db.start(db.task());
    let given_up = db.deliver(attempt, None);
    db.agent(attempt, drop_delivery(given_up)).unwrap();
    parts(attempt).unwrap();
    let first = db.deliver(attempt, Some("First"));
    let parts_of: Vec<_> = db.attempt(attempt).parts().map(|part| part.id).collect();
    assert_eq!(parts_of, [first]);

    for kind in [ItemKind::Epic, ItemKind::Review] {
        let attempt = db.start(db.add(kind, None));
        assert_eq!(refused(parts(attempt)), ItemRefusal::OnlyTasksHaveParts);
    }
    let parent = db.task();
    let attempt = db.start(parent);
    db.add(TASK, Some(parent));
    assert_eq!(refused(parts(attempt)), ItemRefusal::OnlyTasksHaveParts);
}

/// That it was submitted stays known, whatever became of it, with and without a pull request, and over a restart.
#[test]
fn what_was_submitted_whole_never_ships_in_parts() {
    for with_pull in [true, false] {
        let db = db();
        let attempt = db.start(db.task());
        let whole = db.deliver(attempt, None);
        let submit = match with_pull {
            true => pull(whole, 1),
            false => AttemptChange::Submit(whole),
        };
        db.agent(attempt, submit).unwrap();
        db.agent(attempt, drop_delivery(whole)).unwrap();
        let db = db.reopened();
        assert_eq!(db.attempt(attempt).deliveries[0].submitted_at, Some(20));
        let parts = || refused(db.agent(attempt, AttemptChange::InParts));
        assert_eq!(parts(), ItemRefusal::AlreadySubmitted);
    }
    // Nor once reopening made it open again.
    let db = db();
    let attempt = db.start(db.task());
    let whole = db.deliver(attempt, None);
    db.agent(attempt, AttemptChange::Submit(whole)).unwrap();
    db.user(attempt, AttemptChange::Drop).unwrap();
    let reopened = db.user(attempt, AttemptChange::Reopen(Reopened::Planning)).unwrap();
    assert_eq!(reopened.deliveries[0].state, DeliveryState::Open);
    assert_eq!(
        refused(db.agent(attempt, AttemptChange::InParts)),
        ItemRefusal::AlreadySubmitted
    );
}

/// Parts and subtasks never come together, in whatever order.
#[test]
fn work_in_parts_gets_no_subtasks() {
    let db = db();
    let item = db.task();
    let attempt = db.start(item);
    db.agent(attempt, AttemptChange::InParts).unwrap();
    let first = db.deliver(attempt, Some("First"));
    db.land(attempt, first).unwrap();
    db.deliver(attempt, Some("Second"));
    let subtask = || db.try_add(TASK, "Subtask", Some(item)).map(drop);
    assert_eq!(refused(subtask()), ItemRefusal::PartsAndSubtasks);
    // Kept, the item would go on in it.
    db.user(attempt, AttemptChange::FinishUnseen).unwrap();
    assert_eq!(refused(subtask()), ItemRefusal::PartsAndSubtasks);
    db.user(attempt, AttemptChange::Reopen(Reopened::Planning)).unwrap();
    // Dropped, it can have them, and that attempt can't come back.
    db.user(attempt, AttemptChange::Drop).unwrap();
    subtask().unwrap();
    let all = || {
        (
            db.state.item(item).unwrap(),
            db.attempt(attempt),
            db.state.item_history(item).unwrap(),
            db.state.attempt_stages(item).unwrap(),
        )
    };
    let before = all();
    let reopened = db.user(attempt, AttemptChange::Reopen(Reopened::Planning));
    assert_eq!(refused(reopened), ItemRefusal::PartsAndSubtasks);
    assert_eq!(all(), before);
    // The work goes on in a new one.
    assert_eq!(db.attempt(db.start(item)).shipping, Shipping::Whole);
}

/// Who can finish which work without a merge doing it, by finishing the attempt and by moving the item to Done.
#[test]
fn who_finishes_what() {
    use ItemRefusal::{NotMerged, NothingMerged, OnlyUserFinishes};
    #[derive(Debug, Clone, Copy)]
    enum Work {
        Nothing,
        UnderWay,
        /// A Task's part, or the whole work of anything else, which was reopened since.
        Merged,
        Dropped,
    }
    #[derive(Debug, Clone, Copy)]
    enum Kind {
        Task,
        WithSubtask,
        Epic,
        Review,
    }
    let expected = |kind, work, unseen: bool, by| {
        let users = matches!(by, Mover::User | Mover::Tracker);
        match (unseen, work, kind) {
            (true, _, _) if users => Ok(()),
            (true, _, _) => Err(OnlyUserFinishes),
            (false, Work::UnderWay, _) => Err(NotMerged),
            (false, _, Kind::Epic | Kind::Review | Kind::WithSubtask) => Ok(()),
            (false, Work::Nothing | Work::Dropped, Kind::Task) => Err(NothingMerged),
            (false, Work::Merged, Kind::Task) if users => Ok(()),
            (false, Work::Merged, Kind::Task) => Err(OnlyUserFinishes),
        }
    };
    let db = db();
    let set_up = |kind, work| {
        let item = match kind {
            Kind::Task | Kind::WithSubtask => db.task(),
            Kind::Epic => db.add(ItemKind::Epic, None),
            Kind::Review => db.add(ItemKind::Review, None),
        };
        match kind {
            Kind::WithSubtask => drop(db.add(TASK, Some(item))),
            Kind::Task | Kind::Epic | Kind::Review => {}
        }
        let attempt = db.start(item);
        let in_parts = matches!((kind, work), (Kind::Task, Work::Merged | Work::Dropped));
        if in_parts {
            db.agent(attempt, AttemptChange::InParts).unwrap();
        }
        let title = in_parts.then_some("First");
        match work {
            Work::Nothing => {}
            Work::UnderWay => drop(db.deliver(attempt, title)),
            Work::Merged => {
                db.land(attempt, db.deliver(attempt, title)).unwrap();
                if !in_parts {
                    db.user(attempt, AttemptChange::Reopen(Reopened::Implementing)).unwrap();
                }
            }
            Work::Dropped => drop(db.agent(attempt, drop_delivery(db.deliver(attempt, title))).unwrap()),
        }
        let now = db.attempt(attempt);
        let has = (now.live(), now.progress(), now.deliveries.len());
        let wanted = match work {
            Work::Nothing => (true, Progress::NothingShipped, 0),
            Work::UnderWay => (true, Progress::UnderWay, 1),
            Work::Merged => (true, Progress::Shipped, 1),
            Work::Dropped => (true, Progress::NothingShipped, 1),
        };
        assert_eq!(has, wanted, "{kind:?} {work:?}");
        (item, attempt)
    };
    let mut checked = 0;
    for kind in [Kind::Task, Kind::WithSubtask, Kind::Epic, Kind::Review] {
        for work in [Work::Nothing, Work::UnderWay, Work::Merged, Work::Dropped] {
            for by in [Mover::User, Mover::Agent, Mover::Tracker, Mover::Piton] {
                let what = format!("{kind:?} {work:?} {by:?}");
                let users = matches!(by, Mover::User | Mover::Tracker);
                for (way, unseen) in [
                    (Some(AttemptChange::Finish), false),
                    (Some(AttemptChange::FinishUnseen), true),
                    // Moved to Done: the user's and the tracker's word counts, whatever Piton saw.
                    (None, users),
                ] {
                    let (item, attempt) = set_up(kind, work);
                    let (before, history) = (db.attempt(attempt), db.state.attempt_stages(item).unwrap());
                    let done = match way {
                        Some(change) => db.change(attempt, change, by).map(drop),
                        None => db.move_item(item, ItemState::Done, by).map(drop),
                    };
                    match expected(kind, work, unseen, by) {
                        Ok(()) => {
                            done.unwrap_or_else(|e| panic!("{what}: {e}"));
                            assert_eq!(db.stage(attempt), StageName::Kept, "{what}");
                            assert_eq!(db.item_state(item), ItemState::Done, "{what}");
                            assert_ne!(db.attempt(attempt).progress(), Progress::UnderWay, "{what}");
                        }
                        Err(refusal) => {
                            assert_eq!(refused(done), refusal, "{what}");
                            assert_eq!(db.attempt(attempt), before, "{what}");
                            assert_eq!(db.state.attempt_stages(item).unwrap(), history, "{what}");
                            assert_eq!(db.item_state(item), ItemState::InProgress, "{what}");
                        }
                    }
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(checked, 4 * 4 * 4 * 3);
}

/// Work that was given up doesn't become done when its pull request is merged after all.
#[test]
fn a_merge_after_dropping_is_only_recorded() {
    for cancel in [true, false] {
        let db = db();
        let item = db.task();
        let attempt = db.start(item);
        let delivery = db.deliver(attempt, None);
        db.agent(attempt, pull(delivery, 7)).unwrap();
        let state = match cancel {
            true => {
                db.move_item(item, ItemState::Canceled, Mover::User).unwrap();
                ItemState::Canceled
            }
            false => {
                db.user(attempt, AttemptChange::Drop).unwrap();
                ItemState::InProgress
            }
        };
        assert_eq!(
            db.attempt(attempt).deliveries[0].state,
            DeliveryState::Dropped(DropReason::AttemptDropped)
        );
        let history = db.state.item_history(item).unwrap();
        let after = db.read(7, merged("abc", 45), 50).unwrap();
        assert!(matches!(after.deliveries[0].state, DeliveryState::Merged(_)));
        assert_eq!(after.stage.name(), StageName::Dropped);
        assert_eq!(db.item_state(item), state);
        assert_eq!(db.state.item_history(item).unwrap(), history);
    }
    // Nor does one that another delivery replaced finish the attempt.
    let db = db();
    let attempt = db.start(db.task());
    let old = db.deliver(attempt, None);
    db.agent(attempt, pull(old, 7)).unwrap();
    let why = DropDelivery::Replaced;
    db.agent(attempt, AttemptChange::DropDelivery { delivery: old, why })
        .unwrap();
    let new = db.deliver(attempt, None);
    db.read(7, merged("abc", 45), 50).unwrap();
    assert_eq!(db.stage(attempt), StageName::Planning);
    db.land(attempt, new).unwrap();
    assert_eq!(db.stage(attempt), StageName::Kept);
}

#[test]
fn a_pull_request_is_kept_as_last_read() {
    let db = db();
    let attempt = db.start(db.task());
    let delivery = db.deliver(attempt, None);
    assert_eq!(db.read(7, FoundPullRequest::Open, 30), None, "nobody's");
    db.agent(attempt, pull(delivery, 7)).unwrap();
    // Again: nothing changes.
    let recorded = db.agent(attempt, pull(delivery, 7)).unwrap();
    assert_eq!(recorded.deliveries[0].pull_requests.len(), 1);
    assert_eq!(recorded.deliveries[0].pull_requests[0].read, None);
    let state = |attempt: Option<Attempt>| attempt.unwrap().deliveries[0].pull_requests[0].read.unwrap().state;
    assert_eq!(state(db.read(7, FoundPullRequest::Draft, 25)), PullState::Draft);
    assert_eq!(state(db.read(7, FoundPullRequest::Open, 30)), PullState::Open);
    assert_eq!(
        state(db.read(7, FoundPullRequest::Closed, 20)),
        PullState::Open,
        "older"
    );
    assert_eq!(state(db.read(7, FoundPullRequest::Closed, 40)), PullState::Closed);
    assert_eq!(db.stage(attempt), StageName::Planning, "closing it ends nothing");

    let other = db.start(db.task());
    let taken = db.deliver(other, None);
    assert_eq!(
        refused(db.agent(other, pull(taken, 7))),
        ItemRefusal::PullRequestTaken {
            repository: "github:github.com/o/r".into(),
            number: 7
        }
    );
    // Whoever merged it recorded that already: the read adds no second merge.
    db.land(attempt, delivery).unwrap();
    let after = db.read(7, merged("abc", 45), 50).unwrap();
    let DeliveryState::Merged(merge) = &after.deliveries[0].state else {
        panic!("{after:?}")
    };
    assert_eq!(merge.commit.as_deref(), Some("c1"));
    assert_eq!(state(db.read(7, FoundPullRequest::Open, 60)), PullState::Merged);
    let count = "SELECT count(*) FROM merges";
    let merges: i64 = db.state.conn().query_row(count, [], |row| row.get(0)).unwrap();
    assert_eq!(merges, 1);
    for change in [
        pull(delivery, 8),
        AttemptChange::Submit(delivery),
        AttemptChange::DropDelivery {
            delivery,
            why: DropDelivery::GivenUp,
        },
    ] {
        assert_eq!(refused(db.agent(attempt, change)), ItemRefusal::DeliveryMerged);
    }
    assert_eq!(refused(db.land(attempt, delivery)), ItemRefusal::DeliveryMerged);
    assert_eq!(
        refused(db.agent(attempt, AttemptChange::Submit(taken))),
        ItemRefusal::UnknownDelivery
    );
}

/// A Task that shipped whole goes on in parts, and stays open however often its merged pull request is read.
#[test]
fn a_reopened_task_goes_on_in_parts() {
    let db = db();
    let item = db.task();
    let attempt = db.start(item);
    let whole = db.deliver(attempt, None);
    db.agent(attempt, pull(whole, 7)).unwrap();
    db.read(7, merged("abc", 45), 50).unwrap();
    // Late changes of finished work don't bring it back.
    for change in [
        AttemptChange::Plan,
        AttemptChange::Implement,
        AttemptChange::Report(ReadyContent::Unread),
        AttemptChange::Drop,
        AttemptChange::Finish,
        AttemptChange::Branches(own("x")),
        AttemptChange::InParts,
        delivery(None),
    ] {
        assert_eq!(refused(db.user(attempt, change)), ItemRefusal::AttemptEnded);
    }
    db.user(attempt, settled("2")).unwrap();
    assert_eq!(db.stage(attempt), StageName::Kept);
    assert_eq!(
        refused(db.try_start(item, AttemptBranches::Unnamed)),
        ItemRefusal::ItemClosed
    );
    db.move_item(item, ItemState::Todo, Mover::User).unwrap();
    assert_eq!(
        refused(db.try_start(item, AttemptBranches::Unnamed)),
        ItemRefusal::HasKept
    );

    let reopened = db.user(attempt, AttemptChange::Reopen(Reopened::Implementing)).unwrap();
    assert_eq!(
        (reopened.stage, reopened.shipping),
        (AttemptStage::Implementing, Shipping::InParts)
    );
    assert_eq!(reopened.deliveries[0].title.as_deref(), Some("PR 7"));
    assert_eq!(db.item_state(item), ItemState::InProgress);
    db.read(7, merged("abc", 45), 60).unwrap();
    assert_eq!(db.stage(attempt), StageName::Implementing);
    let live = db.user(attempt, AttemptChange::Reopen(Reopened::Planning));
    assert_eq!(refused(live), ItemRefusal::AttemptLive);
    let second = db.deliver(attempt, Some("Second"));
    db.land(attempt, second).unwrap();
    assert_eq!(db.item_state(item), ItemState::InProgress);
    db.user(attempt, AttemptChange::Finish).unwrap();
    // Parts stay as they are the next time.
    let again = db.user(attempt, AttemptChange::Reopen(Reopened::Planning)).unwrap();
    let titles: Vec<_> = again.deliveries.iter().map(|d| d.title.as_deref()).collect();
    assert_eq!(titles, [Some("PR 7"), Some("Second")]);
}

/// What shipped is the first part, not what was given up before it, whenever that merges anyway.
#[test]
fn a_reopened_tasks_first_part_is_what_shipped() {
    #[derive(Debug, PartialEq)]
    enum MergedAnyway {
        Before,
        Between,
        After,
    }
    for late in [MergedAnyway::Before, MergedAnyway::Between, MergedAnyway::After] {
        let db = db();
        let item = db.task();
        let attempt = db.start(item);
        let given_up = db.deliver(attempt, None);
        db.agent(attempt, pull(given_up, 6)).unwrap();
        db.agent(attempt, drop_delivery(given_up)).unwrap();
        let whole = db.deliver(attempt, None);
        db.agent(attempt, pull(whole, 7)).unwrap();
        let merge_late = |at| drop(db.read(6, merged("def", at), at).unwrap());
        if late == MergedAnyway::Before {
            merge_late(40);
            assert_eq!(db.stage(attempt), StageName::Planning, "it finishes nothing");
        }
        db.read(7, merged("abc", 45), 50).unwrap();
        if late == MergedAnyway::Between {
            merge_late(52);
        }
        db.user(attempt, AttemptChange::Reopen(Reopened::Implementing)).unwrap();
        let next = db.deliver(attempt, Some("Second"));
        if late == MergedAnyway::After {
            merge_late(60);
        }
        // Again, and over a restart.
        db.user(attempt, AttemptChange::Drop).unwrap();
        db.user(attempt, AttemptChange::Reopen(Reopened::Implementing)).unwrap();
        let db = db.reopened();
        let now = db.attempt(attempt);
        let parts: Vec<_> = now.parts().map(|d| (d.id, d.title.as_deref())).collect();
        assert_eq!(parts, [(whole, Some("PR 7")), (next, Some("Second"))], "{late:?}");
        let DeliveryState::MergedAnyway { merge, dropped } = &now.deliveries[0].state else {
            panic!("{late:?}: {now:?}")
        };
        assert_eq!(
            (merge.commit.as_deref(), dropped),
            (Some("def"), &DropDelivery::GivenUp)
        );
        assert_eq!(db.item_state(item), ItemState::InProgress);
    }
}

/// Among several pull requests of what shipped, the first part is called by the one that merged.
#[test]
fn the_first_part_is_called_by_the_pull_request_that_merged() {
    let db = db();
    let attempt = db.start(db.task());
    let whole = db.deliver(attempt, None);
    for number in [6, 7] {
        db.agent(attempt, pull(whole, number)).unwrap();
    }
    db.read(7, FoundPullRequest::Closed, 30).unwrap();
    db.read(6, merged("abc", 45), 50).unwrap();
    db.user(attempt, AttemptChange::Reopen(Reopened::Implementing)).unwrap();
    let db = db.reopened();
    assert_eq!(db.attempt(attempt).deliveries[0].title.as_deref(), Some("PR 6"));

    // Merged without the forge knowing: the newest one says best what it did.
    let attempt = db.start(db.task());
    let whole = db.deliver(attempt, None);
    for number in [8, 9] {
        db.agent(attempt, pull(whole, number)).unwrap();
    }
    db.land(attempt, whole).unwrap();
    db.user(attempt, AttemptChange::Reopen(Reopened::Implementing)).unwrap();
    assert_eq!(db.attempt(attempt).deliveries[0].title.as_deref(), Some("PR 9"));
}

/// What was given up and merged anyway is no merged part: only the user's word finishes such a Task.
#[test]
fn what_merged_anyway_is_no_merged_part() {
    let db = db();
    let item = db.task();
    let attempt = db.start(item);
    let given_up = db.deliver(attempt, None);
    db.agent(attempt, drop_delivery(given_up)).unwrap();
    db.agent(attempt, AttemptChange::InParts).unwrap();
    db.land(attempt, given_up).unwrap();
    let db = db.reopened();
    let now = db.attempt(attempt);
    assert_eq!((now.parts().count(), now.progress()), (0, Progress::NothingShipped));
    for by in [Mover::User, Mover::Agent, Mover::Tracker, Mover::Piton] {
        let finished = db.change(attempt, AttemptChange::Finish, by);
        assert_eq!(refused(finished), ItemRefusal::NothingMerged);
    }
    assert_eq!(db.item_state(item), ItemState::InProgress);
    db.user(attempt, AttemptChange::FinishUnseen).unwrap();
    assert_eq!(db.item_state(item), ItemState::Done);
}

/// A merge that wasn't what the work meant to ship doesn't make a canceled Task one in parts.
#[test]
fn what_merged_anyway_ships_nothing() {
    let db = db();
    let attempt = db.start(db.task());
    let given_up = db.deliver(attempt, None);
    db.agent(attempt, drop_delivery(given_up)).unwrap();
    db.land(attempt, given_up).unwrap();
    let last = db.deliver(attempt, None);
    db.user(attempt, AttemptChange::Drop).unwrap();
    let reopened = db.user(attempt, AttemptChange::Reopen(Reopened::Planning)).unwrap();
    assert_eq!(reopened.shipping, Shipping::Whole);
    db.land(attempt, last).unwrap();
    assert_eq!(db.stage(attempt), StageName::Kept);
}

/// An Epic's umbrella branch ships whole each time.
#[test]
fn a_reopened_epic_ships_whole_again() {
    let db = db();
    let epic = db.add(ItemKind::Epic, None);
    let umbrella = |name: Option<&str>| AttemptBranches::SubtasksIntoUmbrella {
        name: name.map(str::to_string),
        target: "main".into(),
    };
    let attempt = db.try_start(epic, umbrella(None)).unwrap().id;
    // The branch comes once it's made.
    let named = db
        .agent(attempt, AttemptChange::Branches(umbrella(Some("p-1"))))
        .unwrap();
    assert_eq!(named.branches, umbrella(Some("p-1")));
    db.add(TASK, Some(epic));
    for _ in 0..2 {
        let whole = db.deliver(attempt, None);
        assert_eq!(
            refused(db.agent(attempt, AttemptChange::Finish)),
            ItemRefusal::NotMerged,
            "its umbrella branch is on its way"
        );
        db.land(attempt, whole).unwrap();
        assert_eq!(db.item_state(epic), ItemState::Done);
        let reopened = db.user(attempt, AttemptChange::Reopen(Reopened::Planning)).unwrap();
        assert_eq!(reopened.shipping, Shipping::Whole);
        assert!(reopened.deliveries.iter().all(|delivery| delivery.title.is_none()));
    }
    // Nothing more of its own: complete with its Tasks.
    db.agent(attempt, AttemptChange::Finish).unwrap();
}

/// What ending an attempt dropped is back once it's reopened; what was dropped before isn't.
#[test]
fn reopening_brings_the_delivery_back() {
    type End = fn(&Db, ItemId, AttemptId);
    let ends: [(&str, End, DropReason); 3] = [
        (
            "dropped",
            |db, _, attempt| drop(db.user(attempt, AttemptChange::Drop).unwrap()),
            DropReason::AttemptDropped,
        ),
        (
            "canceled",
            |db, item, _| drop(db.move_item(item, ItemState::Canceled, Mover::Tracker).unwrap()),
            DropReason::AttemptDropped,
        ),
        (
            "done on the tracker",
            |db, item, _| drop(db.move_item(item, ItemState::Done, Mover::Tracker).unwrap()),
            DropReason::LandedUnseen,
        ),
    ];
    for (what, end, why) in ends {
        for with_pull in [true, false] {
            let db = db();
            let item = db.task();
            let attempt = db.start(item);
            let given_up = db.deliver(attempt, None);
            let drop_it = AttemptChange::DropDelivery {
                delivery: given_up,
                why: DropDelivery::GivenUp,
            };
            db.agent(attempt, drop_it).unwrap();
            let last = db.deliver(attempt, None);
            let back = match with_pull {
                true => {
                    db.agent(attempt, pull(last, 7)).unwrap();
                    DeliveryState::Submitted
                }
                false => DeliveryState::Open,
            };
            end(&db, item, attempt);
            let states = |attempt: Attempt| attempt.deliveries.into_iter().map(|d| d.state).collect::<Vec<_>>();
            let given_up = DeliveryState::Dropped(DropReason::GivenUp);
            assert_eq!(
                states(db.attempt(attempt)),
                [given_up.clone(), DeliveryState::Dropped(why)],
                "{what}"
            );
            let reopened = db.user(attempt, AttemptChange::Reopen(Reopened::Planning)).unwrap();
            assert_eq!(reopened.shipping, Shipping::Whole);
            assert_eq!(states(reopened), [given_up, back], "{what}");
            // And its merge finishes it as before.
            db.land(attempt, last).unwrap();
            assert_eq!(db.item_state(item), ItemState::Done, "{what}");
        }
    }
}

/// Several attempts at one Task: the furthest one shows, and keeping one ends the others.
#[test]
fn one_of_several_attempts_is_kept() {
    let db = db();
    let item = db.task();
    let [first, second, third] = ["p-1", "p-1-2", "p-1-3"].map(|branch| db.try_start(item, own(branch)).unwrap().id);
    let shows = || shown(&db.state.item_attempts(item).unwrap()).map(|attempt| attempt.id);
    assert_eq!(shows(), Some(third), "the newest of equals");
    db.agent(first, AttemptChange::Implement).unwrap();
    assert_eq!(shows(), Some(first), "the furthest");
    db.user(third, AttemptChange::Drop).unwrap();
    assert_eq!(db.item_state(item), ItemState::InProgress);
    let other = db.deliver(second, None);
    db.agent(second, AttemptChange::Submit(other)).unwrap();
    let mine = db.deliver(first, None);
    db.land(first, mine).unwrap();
    assert_eq!(
        [first, second, third].map(|attempt| db.stage(attempt)),
        [StageName::Kept, StageName::Dropped, StageName::Dropped]
    );
    assert_eq!(
        db.attempt(second).deliveries[0].state,
        DeliveryState::Dropped(DropReason::AttemptDropped)
    );
    assert_eq!(shows(), None);
    let reopen = || AttemptChange::Reopen(Reopened::Planning);
    for dropped in [second, third] {
        assert_eq!(refused(db.user(dropped, reopen())), ItemRefusal::HasKept);
    }

    // With none kept, it's the last one.
    let item = db.task();
    let [older, last] = [db.start(item), db.start(item)];
    db.move_item(item, ItemState::Canceled, Mover::User).unwrap();
    assert_eq!(refused(db.user(older, reopen())), ItemRefusal::NotLastAttempt);
    db.user(last, reopen()).unwrap();
    assert_eq!(db.item_state(item), ItemState::InProgress);
}

#[test]
fn an_item_with_subtasks_has_one_attempt_at_a_time() {
    let db = db();
    let parent = db.task();
    let first = db.start(parent);
    let second = db.start(parent);
    let forced = |sql: &str| {
        let done = db.state.conn().execute(sql, []);
        done.expect_err("the database refuses it by itself").to_string()
    };
    let under = |parent: ItemId| db.try_add(TASK, "Subtask", Some(parent)).map(drop);
    assert_eq!(refused(under(parent)), ItemRefusal::SeveralAttempts);
    let child = db.task();
    assert!(
        forced(&format!(
            "UPDATE items SET parent = {} WHERE id = {}",
            parent.0, child.0
        ))
        .contains("several")
    );
    db.user(second, AttemptChange::Drop).unwrap();
    under(parent).unwrap();
    assert_eq!(
        refused(db.try_start(parent, AttemptBranches::Unnamed)),
        ItemRefusal::OneAttemptWithSubtasks
    );
    assert_eq!(
        refused(db.user(second, AttemptChange::Reopen(Reopened::Planning))),
        ItemRefusal::OneAttemptWithSubtasks
    );
    assert!(
        forced(&format!(
            "INSERT INTO attempts (item, project, number, stage, started_at) VALUES ({}, {}, 9, 'planning', 1)",
            parent.0, db.project.0
        ))
        .contains("several")
    );
    assert!(
        forced(&format!(
            "UPDATE attempts SET stage = 'planning', ended_at = NULL WHERE id = {}",
            second.0
        ))
        .contains("several")
    );
    // One after another is fine.
    db.user(first, AttemptChange::Drop).unwrap();
    db.start(parent);

    let in_parts = db.task();
    db.agent(db.start(in_parts), AttemptChange::InParts).unwrap();
    assert_eq!(refused(under(in_parts)), ItemRefusal::PartsAndSubtasks);
}

/// An item under way is In Progress until its attempts end; without one it moves anywhere, as before.
#[test]
fn an_item_worked_on_stays_in_progress() {
    let db = db();
    let item = db.task();
    let attempt = db.start(item);
    for to in [ItemState::Backlog, ItemState::Todo] {
        for by in [Mover::User, Mover::Agent, Mover::Tracker, Mover::Piton] {
            assert_eq!(refused(db.move_item(item, to, by)), ItemRefusal::WorkedOn);
        }
    }
    db.user(attempt, AttemptChange::Drop).unwrap();
    for by in [Mover::User, Mover::Tracker] {
        for to in [
            ItemState::Backlog,
            ItemState::Todo,
            ItemState::Canceled,
            ItemState::Done,
            ItemState::InProgress,
        ] {
            db.move_item(item, to, by).unwrap();
            assert_eq!(db.item_state(item), to);
            assert_eq!(db.stage(attempt), StageName::Dropped);
        }
    }
}

/// Dropping the attempt is no way around the user's word: a Task that was started is done when they say so.
#[test]
fn an_agent_cant_finish_a_task_by_dropping_its_attempt() {
    for in_parts in [true, false] {
        let db = db();
        let item = db.task();
        let attempt = db.start(item);
        if in_parts {
            db.agent(attempt, AttemptChange::InParts).unwrap();
        }
        db.agent(attempt, AttemptChange::Drop).unwrap();
        for from in [ItemState::InProgress, ItemState::Todo, ItemState::Canceled] {
            db.move_item(item, from, Mover::User).unwrap();
            for by in [Mover::Agent, Mover::Piton] {
                let done = db.move_item(item, ItemState::Done, by);
                assert_eq!(refused(done), ItemRefusal::OnlyUserFinishes);
                assert_eq!(db.item_state(item), from);
            }
        }
        db.move_item(item, ItemState::Done, Mover::User).unwrap();
    }
    // One that never started here may be done elsewhere, and an Epic is complete with its Tasks.
    let db = db();
    db.move_item(db.task(), ItemState::Done, Mover::Agent).unwrap();
    let epic = db.add(ItemKind::Epic, None);
    db.agent(db.start(epic), AttemptChange::Drop).unwrap();
    db.move_item(epic, ItemState::Done, Mover::Agent).unwrap();
}

#[test]
fn a_live_branch_is_one_attempts() {
    let db = db();
    let taken = ItemRefusal::BranchTaken { branch: "p-1".into() };
    let first = db.try_start(db.task(), own("p-1")).unwrap().id;
    assert_eq!(refused(db.try_start(db.task(), own("p-1"))), taken);
    let other = db.start(db.task());
    assert_eq!(refused(db.agent(other, AttemptChange::Branches(own("p-1")))), taken);
    assert_eq!(
        refused(db.agent(other, AttemptChange::Branches(own(" ")))),
        ItemRefusal::EmptyBranch
    );
    let into_target = AttemptBranches::SubtasksIntoTarget { target: "main".into() };
    let changed = db.agent(other, AttemptChange::Branches(into_target.clone())).unwrap();
    assert_eq!(changed.branches, into_target);
    // It's free once the attempt ended, which then can't come back to it.
    db.user(first, AttemptChange::Drop).unwrap();
    db.agent(other, AttemptChange::Branches(own("p-1"))).unwrap();
    assert_eq!(
        refused(db.user(first, AttemptChange::Reopen(Reopened::Planning))),
        taken
    );
    db.deliver(other, None);
    assert_eq!(
        refused(db.agent(other, AttemptChange::Branches(own("p-9")))),
        ItemRefusal::BranchesFixed
    );
    assert_eq!(
        refused(db.agent(other, delivery(Some("Part")))),
        ItemRefusal::DeliveryUnderWay
    );
    // Another project's branches are its own.
    let (project, rules) = project(&db.dir, &db.state, "other");
    let there = Db { project, rules, ..db };
    there.try_start(there.task(), own("p-1")).unwrap();
}

#[test]
fn what_a_delivery_needs() {
    let db = db();
    let attempt = db.start(db.task());
    assert_eq!(
        refused(db.agent(attempt, delivery(Some("Part")))),
        ItemRefusal::WholeWithTitle
    );
    let nowhere = AttemptChange::Deliver(NewDelivery {
        branch: "p-1".into(),
        target: "".into(),
        title: None,
    });
    assert_eq!(refused(db.agent(attempt, nowhere)), ItemRefusal::EmptyBranch);
    assert_eq!(
        refused(db.agent(AttemptId(99), AttemptChange::Plan)),
        ItemRefusal::UnknownAttempt
    );
    assert_eq!(
        refused(db.try_start(ItemId(99), AttemptBranches::Unnamed)),
        ItemRefusal::UnknownItem
    );
    assert_eq!(db.state.attempt(AttemptId(99)).unwrap(), None);
}

/// What the database refuses by itself, whatever the code above it does.
#[test]
fn the_database_keeps_its_own_rules() {
    let db = db();
    let item = db.task();
    let [kept, other] = [db.try_start(item, own("a")).unwrap().id, db.start(item)];
    db.user(kept, AttemptChange::FinishUnseen).unwrap();
    let live = db.try_start(db.task(), own("b")).unwrap().id;
    let delivery = db.deliver(live, None);
    let (elsewhere, _) = project(&db.dir, &db.state, "other");
    let same_branch = db.start(db.task());
    for (what, sql) in [
        (
            "a second kept attempt",
            format!("UPDATE attempts SET stage = 'kept' WHERE id = {}", other.0),
        ),
        (
            "a live attempt that ended",
            format!("UPDATE attempts SET ended_at = 1 WHERE id = {}", live.0),
        ),
        (
            "ready without its content",
            format!("UPDATE attempts SET stage = 'ready' WHERE id = {}", live.0),
        ),
        (
            "a branch two live attempts have",
            format!(
                "UPDATE attempts SET branch = 'b', start = 'main', target = 'main' WHERE id = {}",
                same_branch.0
            ),
        ),
        (
            "a branch without its target",
            format!("UPDATE attempts SET branch = 'c' WHERE id = {}", same_branch.0),
        ),
        (
            "an attempt in another project than its item",
            format!("UPDATE attempts SET project = {} WHERE id = {}", elsewhere.0, live.0),
        ),
        (
            "merged without a merge",
            format!("UPDATE deliveries SET state = 'merged' WHERE id = {}", delivery.0),
        ),
        (
            "dropped without a reason",
            format!("UPDATE deliveries SET state = 'dropped' WHERE id = {}", delivery.0),
        ),
        (
            "a delivery in another project than its attempt",
            format!(
                "UPDATE deliveries SET project = {} WHERE id = {}",
                elsewhere.0, delivery.0
            ),
        ),
        (
            "a stage of another item's attempt",
            format!(
                "INSERT INTO stage_changes (item, attempt, became, by, at) VALUES ({}, {}, 'ready', 'user', 1)",
                item.0, live.0
            ),
        ),
    ] {
        assert!(db.state.conn().execute(&sql, []).is_err(), "{what}");
    }
}

/// Random changes, most of them refused by some rule: after each, what ties items, attempts, deliveries, and merges together
/// holds, and a refused one changed nothing.
#[test]
fn whatever_happens_the_records_fit_together() {
    let db = db();
    let epic = db.add(ItemKind::Epic, None);
    let items = [
        epic,
        db.task(),
        db.task(),
        db.add(TASK, Some(epic)),
        db.add(ItemKind::Review, None),
    ];
    // A small generator of its own, so a failure repeats.
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut pick = |of: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % of as u64) as usize
    };
    let movers = [Mover::User, Mover::Agent, Mover::Tracker, Mover::Piton];
    let all = |db: &Db| {
        items.map(|item| {
            (
                db.state.item(item).unwrap().unwrap(),
                db.state.item_attempts(item).unwrap(),
                db.state.item_history(item).unwrap(),
                db.state.attempt_stages(item).unwrap(),
            )
        })
    };
    let (mut done, mut refusals, mut last_pull) = (0, 0, 0);
    let mut before = all(&db);
    for step in 0..3000 {
        let item = items[pick(items.len())];
        let by = movers[pick(movers.len())];
        let at = 100 + step;
        let attempts = db.state.item_attempts(item).unwrap();
        let action = pick(18);
        // Only one of the Tasks gets subtasks, so the others go on shipping in parts.
        let result = if item == items[1] && pick(40) == 0 {
            db.try_add(TASK, "Subtask", Some(item)).map(drop)
        } else if attempts.is_empty() || action == 0 {
            db.state.start_attempt(item, AttemptBranches::Unnamed, by, at).map(drop)
        } else if action <= 2 {
            use ItemState::*;
            let to = [Backlog, Todo, InProgress, Done, Canceled][pick(5)];
            let change = ItemChange::State { to, by };
            db.state.change_item(item, change, &db.rules, at).map(drop)
        } else {
            let attempt = &attempts[pick(attempts.len())];
            let delivery = match attempt.deliveries.len() {
                0 => DeliveryId(0),
                some => attempt.deliveries[pick(some)].id,
            };
            let title = [None, Some("Part")][pick(2)];
            let change = match action {
                3 => AttemptChange::Plan,
                4 => AttemptChange::Implement,
                5 => AttemptChange::Report(ReadyContent::Unread),
                6 => settled(["1", "2"][pick(2)]),
                7 => AttemptChange::InParts,
                8 => AttemptChange::Finish,
                9 => AttemptChange::FinishUnseen,
                10 => AttemptChange::Drop,
                11 | 12 => AttemptChange::Reopen(Reopened::Implementing),
                13 | 14 => self::delivery(title),
                15 => AttemptChange::Land {
                    delivery,
                    landed: landed("c"),
                },
                16 => AttemptChange::DropDelivery {
                    delivery,
                    why: DropDelivery::Replaced,
                },
                _ => {
                    last_pull += 1;
                    pull(delivery, last_pull)
                }
            };
            db.state.change_attempt(attempt.id, change, by, at).map(drop)
        };
        let now = all(&db);
        match result {
            Ok(()) => done += 1,
            Err(ItemError::Refused(_)) => {
                refusals += 1;
                assert_eq!(now, before, "step {step}: a refused change changed something");
            }
            Err(e @ ItemError::State(_)) => panic!("step {step}: the database refused what the rules let through: {e}"),
        }
        for (item, attempts, states, stages) in &now {
            let live = attempts.iter().filter(|attempt| attempt.live()).count();
            let kept = attempts.iter().filter(|a| a.stage.name() == StageName::Kept).count();
            assert!(
                live == 0 || item.state == KeptState::InProgress,
                "step {step}: {item:?}"
            );
            assert!(kept <= 1 && (kept == 0 || live == 0), "step {step}: {attempts:?}");
            assert!(item.id != epic || live <= 1, "step {step}: {attempts:?}");
            assert_eq!(states.last().map(|change| change.became), Some(item.state.state()));
            for attempt in attempts {
                let outcome = |delivery: &&Delivery, is| delivery.state.outcome() == is;
                let all = &attempt.deliveries;
                let under_way = all.iter().filter(|d| outcome(d, DeliveryOutcome::UnderWay)).count();
                assert!(under_way <= usize::from(attempt.live()), "step {step}: {attempt:?}");
                match attempt.shipping {
                    Shipping::InParts => {
                        let mut parts = all.iter().filter(|d| !outcome(d, DeliveryOutcome::Discarded));
                        assert!(parts.all(|d| d.title.is_some()), "step {step}: {attempt:?}");
                        let dropped = attempt.stage.name() == StageName::Dropped;
                        let parent = db.state.items().has_children(item.id).unwrap();
                        assert!(dropped || !parent, "step {step}: {attempt:?}");
                    }
                    Shipping::Whole => assert_eq!(attempt.parts().count(), 0, "step {step}: {attempt:?}"),
                }
                let own: Vec<_> = stages.iter().filter(|change| change.attempt == attempt.id).collect();
                assert_eq!(own.last().map(|change| change.became), Some(attempt.stage.name()));
                assert!(own.windows(2).all(|pair| pair[1].was == Some(pair[0].became)));
            }
        }
        before = now;
    }
    assert!(done > 500 && refusals > 500, "{done} done, {refusals} refused");
    assert_eq!(all(&db.reopened()), before);
}
