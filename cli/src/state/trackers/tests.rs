//! Connections and the issues known through them, in a real database file, reopened where it matters.

use std::path::Path;

use super::*;
use crate::{
    config::tables::sync::OthersIssues,
    project::place::CheckoutPlace,
    relations::TrackerItem,
    tracker::connection::{ComesIn, Exchange, Standing as Stands, look},
    work::{
        AttemptBranches, BlockedBy, BlockerChange, Hold, ItemChange, ItemError, ItemKind, ItemRules, ItemState, Mover,
        NewBlocker, NewItem, SeenBlocker, Writer, plain_rules,
    },
};

struct Db {
    dir: tempfile::TempDir,
    state: State,
    own: (ProjectId, ItemRules),
    other: (ProjectId, ItemRules),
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
    Db { dir, state, own, other }
}

fn yes(name: &str) -> Yes {
    Yes {
        proposal: Proposal::for_tests(TrackerPlace::github(name)),
        exchange: Exchange::NARROWEST,
    }
}

fn issue(text: &str) -> TrackerItemId {
    TrackerItemId::parse(&format!("github:{text}")).unwrap()
}

fn refused<T: std::fmt::Debug>(result: Result<T>) -> ItemRefusal {
    match result {
        Err(ItemError::Refused(refusal)) => refusal,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

impl Db {
    fn reopened(self) -> Db {
        let Db { dir, state, own, other } = self;
        drop(state);
        let state = State::open(&dir.path().join("piton.db")).unwrap();
        Db { dir, state, own, other }
    }

    fn connect(&self, name: &str, at: u64) -> Period {
        self.state.connect_tracker(self.own.0, &yes(name), at).unwrap()
    }

    fn disconnect(&self, at: u64) -> bool {
        self.state.disconnect_tracker(self.own.0, None, at).unwrap()
    }

    fn item_in(&self, (project, rules): &(ProjectId, ItemRules)) -> ItemId {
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
        self.state.add_item(new, rules, 1).unwrap().id
    }

    fn item(&self) -> ItemId {
        self.item_in(&self.own)
    }

    /// An issue whose title the relations keep.
    fn titled(&self, text: &str) -> TrackerItemId {
        let item = TrackerItem {
            id: issue(text),
            reference: None,
            title: "Theirs".into(),
            url: None,
        };
        self.state.read_tracker_item(Path::new("/p"), &item, None, 1).unwrap();
        item.id
    }

    /// The connection of `item`'s project, or one that never was.
    fn through(&self, item: ItemId) -> Period {
        let project = self.state.item(item).unwrap().unwrap().project;
        let kept = self.state.tracker_connection(project).unwrap();
        kept.map_or(
            Period {
                tracker: TrackerId(99),
                nth: 1,
            },
            |kept| kept.period,
        )
    }

    fn link(&self, item: ItemId, issue: &TrackerItemId, at: u64) -> Result<()> {
        self.state
            .link_item(item, issue, self.through(item), Standing::Open, at)
    }

    fn wait(&self, item: ItemId, issue: &TrackerItemId, standing: Standing, at: u64) -> Result<()> {
        let new = NewBlocker::Issue {
            issue: issue.clone(),
            through: self.through(item),
            standing,
            at,
        };
        self.state
            .change_item_blockers(item, BlockerChange::Add(new), Mover::User, at)
            .map(drop)
    }

    fn read(&self, through: Period, issue: &TrackerItemId, reading: RemoteReading, at: u64) {
        self.state.read_remote_item(through, issue, reading, at).unwrap();
    }

    fn close(&self, item: ItemId, to: ItemState) {
        let change = ItemChange::State { to, by: Mover::User };
        self.state.change_item(item, change, &self.own.1, 50).unwrap();
    }

    /// What `item` waits for: each with its hold, and whether an issue is still followed.
    fn waits_for(&self, item: ItemId) -> Vec<(BlockedBy, Hold, Option<Followed>)> {
        let blockers = self.state.item_blockers(item).unwrap();
        let shown = |by: &Blocking| match by {
            Blocking::Item { .. } => None,
            Blocking::Issue { followed, .. } => Some(*followed),
        };
        blockers.iter().map(|b| (b.by.named(), b.hold, shown(&b.by))).collect()
    }

    fn owed(&self) -> Vec<WaitEnd> {
        self.state
            .waits_over()
            .unwrap()
            .into_iter()
            .map(|over| over.end)
            .collect()
    }
}

#[test]
fn a_project_has_one_connection_with_its_newest_yes() {
    let db = db();
    assert_eq!(db.state.tracker_connection(db.own.0).unwrap(), None);
    let first = db.connect("acme/app", 1);
    let wider = Yes {
        exchange: Exchange {
            comes_in: ComesIn::Everything {
                others_issues: OthersIssues::Backlog,
            },
            share_new_items: true,
        },
        ..yes("acme/app")
    };
    assert_eq!(db.state.connect_tracker(db.own.0, &wider, 2).unwrap(), first);
    let db = db.reopened();
    let kept = db.state.tracker_connection(db.own.0).unwrap().unwrap();
    assert_eq!(
        (kept.period, kept.yes == wider, kept.connected_at),
        (first, true, 1),
        "the newest yes, in the same period"
    );
    // The earlier, narrower one isn't kept anywhere, and neither is a later one that's replaced.
    db.connect("acme/app", 3);
    let yeses: i64 = db
        .state
        .conn()
        .query_row("SELECT count(*) FROM trackers WHERE yes LIKE '%backlog%'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(yeses, 0);
    assert_eq!(
        db.state.tracker_connection(db.other.0).unwrap(),
        None,
        "another project"
    );
}

/// #35: nothing of an item changes, and the same place gets its links back.
#[test]
fn switching_and_disconnecting_keep_items_and_links() {
    let db = db();
    let (item, known) = (db.item(), db.item());
    let first = db.connect("acme/app", 1);
    let (ours, theirs) = (db.titled("acme/app#1"), db.titled("acme/app#2"));
    db.link(item, &ours, 2).unwrap();
    db.wait(known, &theirs, Standing::Open, 2).unwrap();
    let before = db.state.project_items(db.own.0).unwrap();
    assert!(db.disconnect(3));
    assert!(!db.disconnect(4), "once");
    assert_eq!(db.state.item_copy(item).unwrap(), None, "set aside");
    let db = db.reopened();
    assert_eq!(db.state.tracker_connection(db.own.0).unwrap(), None);

    // Another place, where the item gets another copy.
    let second = db.connect("acme/new", 5);
    assert_ne!(second, first);
    let there = db.titled("acme/new#1");
    db.link(item, &there, 6).unwrap();
    assert_eq!(db.state.item_copy(item).unwrap(), Some(there.clone()));

    // Back, without disconnecting first.
    assert_eq!(db.connect("acme/app", 7), Period { nth: 2, ..first });
    let db = db.reopened();
    assert_eq!(db.state.item_copy(item).unwrap(), Some(ours));
    assert_eq!(
        db.waits_for(known),
        [(BlockedBy::Issue(theirs), Hold::Waits, Some(Followed::Read))]
    );
    assert_eq!(db.connect("acme/new", 8), Period { nth: 2, ..second });
    assert_eq!(db.state.item_copy(item).unwrap(), Some(there));
    assert_eq!(db.state.project_items(db.own.0).unwrap(), before);
}

/// Only what the disconnect set aside comes back.
#[test]
fn a_replaced_copy_stays_replaced() {
    let db = db();
    let item = db.item();
    db.connect("acme/app", 1);
    let (old, new) = (db.titled("acme/app#1"), db.titled("acme/app#2"));
    db.link(item, &old, 2).unwrap();
    let replaced = "UPDATE remote_items SET retired = 'replaced' WHERE remote_id = ?1";
    db.state.conn().execute(replaced, params![old.to_string()]).unwrap();
    db.link(item, &new, 3).unwrap();
    db.disconnect(4);
    db.connect("acme/app", 5);
    assert_eq!(db.state.item_copy(item).unwrap(), Some(new));
}

#[test]
fn an_issue_is_one_item_everywhere() {
    let db = db();
    let (item, second) = (db.item(), db.item());
    let there = db.item_in(&db.other);
    let ours = db.titled("acme/app#1");
    assert_eq!(refused(db.link(item, &ours, 2)), ItemRefusal::NoTracker);
    db.connect("acme/app", 1);
    db.state.connect_tracker(db.other.0, &yes("acme/app"), 1).unwrap();
    assert_eq!(
        refused(db.link(item, &issue("acme/app#9"), 2)),
        ItemRefusal::UnknownIssue
    );
    for elsewhere in ["acme/other#1", "ghe.acme.com/acme/app#1"] {
        let elsewhere = db.titled(elsewhere);
        assert_eq!(refused(db.link(item, &elsewhere, 2)), ItemRefusal::NotOnTracker);
    }
    db.link(item, &ours, 2).unwrap();
    db.link(item, &ours, 3).unwrap();
    assert_eq!(refused(db.link(second, &ours, 4)), ItemRefusal::IssueTaken);
    assert_eq!(refused(db.link(there, &ours, 4)), ItemRefusal::IssueTaken);
    let another = db.titled("acme/app#2");
    assert_eq!(refused(db.link(item, &another, 4)), ItemRefusal::HasCopy);
    // While its tracker is disconnected, too.
    db.disconnect(5);
    assert_eq!(refused(db.link(there, &ours, 6)), ItemRefusal::IssueTaken);
}

/// A Linear ID doesn't say its team, so an item can meet its own issue again through another one.
#[test]
fn a_link_through_another_tracker_isnt_taken_for_a_live_one() {
    let db = db();
    let item = db.item();
    let team = |team: &str| Yes {
        proposal: Proposal::for_tests(TrackerPlace::Linear { team: team.into() }),
        exchange: Exchange::NARROWEST,
    };
    db.state.connect_tracker(db.own.0, &team("a"), 1).unwrap();
    let theirs = TrackerItem {
        id: TrackerItemId::parse("linear:issue:x").unwrap(),
        reference: None,
        title: "Theirs".into(),
        url: None,
    };
    db.state.read_tracker_item(Path::new("/p"), &theirs, None, 1).unwrap();
    db.link(item, &theirs.id, 2).unwrap();
    db.state.connect_tracker(db.own.0, &team("b"), 3).unwrap();
    assert_eq!(refused(db.link(item, &theirs.id, 4)), ItemRefusal::LinkSetAside);
}

/// Connecting takes back an earlier no to that tracker, and disconnecting keeps one.
#[test]
fn a_no_is_to_the_tracker_it_was_said_to() {
    let db = db();
    let subject = |name: &str| Subject::Connection(yes(name).proposal);
    let said = |name: &str| db.state.agreement(db.own.0, &subject(name)).unwrap();
    for name in ["acme/app", "acme/new"] {
        db.state
            .keep_agreement(db.own.0, &subject(name), Answer::Denied, 1)
            .unwrap();
    }
    db.connect("acme/app", 2);
    assert_eq!((said("acme/app"), said("acme/new")), (None, Some(Answer::Denied)));
    db.state
        .disconnect_tracker(db.own.0, Some(&subject("acme/app")), 3)
        .unwrap();
    assert_eq!(said("acme/app"), Some(Answer::Denied));
    // A no to the connected tracker ends the connection, and one to another leaves it.
    db.connect("acme/app", 4);
    let now = || db.state.tracker_connection(db.own.0).unwrap();
    let decline = |name: &str| {
        let proposal = yes(name).proposal;
        db.state
            .decline_tracker(db.own.0, &proposal, now().as_ref(), 5)
            .unwrap()
    };
    assert_eq!(decline("acme/new"), Declined::Kept);
    assert!(db.state.tracker_connection(db.own.0).unwrap().is_some());
    assert_eq!(decline("acme/app"), Declined::Disconnected);
    assert_eq!(now(), None);
    assert_eq!(said("acme/app"), Some(Answer::Denied));
    // One to a question from before the project was connected, or connected with other answers, changes nothing.
    for asked_over in [None, Some("first")] {
        db.connect("acme/app", 6);
        let asked_over = asked_over.and_then(|_| now());
        let wider = Yes {
            exchange: Exchange {
                share_new_items: true,
                ..Exchange::NARROWEST
            },
            ..yes("acme/app")
        };
        db.state.connect_tracker(db.own.0, &wider, 7).unwrap();
        let proposal = yes("acme/app").proposal;
        let late = db
            .state
            .decline_tracker(db.own.0, &proposal, asked_over.as_ref(), 8)
            .unwrap();
        assert_eq!((late, said("acme/app")), (Declined::Outdated, None));
        assert!(now().is_some_and(|kept| kept.yes == wider));
    }
}

/// What can happen to a connection: the files or the user's settings change, or the user decides about what's there then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// The files name a tracker, by its place and the clone's remote.
    Names(&'static str, &'static str),
    /// The user's settings share new items, or don't.
    Shares(bool),
    Connect,
    Decline,
    Disconnect,
}

/// Every order of connecting, pausing, a no, a disconnect, and changed files: the connection may be used exactly while the
/// user's newest yes is to what's there now, and nothing they said after it was against that tracker.
#[test]
fn no_order_of_things_leaves_an_older_yes_in_force() {
    use Step::{Connect, Decline, Disconnect, Names, Shares};
    const OWN: &str = "git@github.com:acme/app.git";
    let steps = [
        Names("acme/app", OWN),
        Names("acme/app", "git@github.com:me/app.git"),
        Names("acme/new", OWN),
        Shares(true),
        Shares(false),
        Connect,
        Decline,
        Disconnect,
    ];
    const LENGTH: u32 = 4;
    let db = db();
    let (mut used, mut paused) = (0, 0);
    for order in 0..steps.len().pow(LENGTH) {
        let order = (0..LENGTH).map(|at| steps[order / steps.len().pow(at) % steps.len()]);
        let start = [Names("acme/app", OWN), Shares(true), Connect];
        let order: Vec<Step> = start.into_iter().chain(order).collect();
        let project = db.own.0;
        let clear = "DELETE FROM trackers; DELETE FROM agreements;";
        db.state.conn().execute_batch(clear).unwrap();
        // What's there after each step, and what the user decided about it.
        let (mut names, mut shares) = (("", ""), false);
        let mut decided = Vec::new();
        for (at, step) in order.iter().enumerate() {
            let now = Yes {
                proposal: match names {
                    ("", _) => yes("acme/app").proposal,
                    (place, remote) => yes(place).proposal.cloned_from(remote),
                },
                exchange: Exchange {
                    comes_in: ComesIn::Picked,
                    share_new_items: shares,
                },
            };
            let at = at as u64;
            match step {
                Names(place, remote) => names = (*place, *remote),
                Shares(share) => shares = *share,
                Connect => drop(db.state.connect_tracker(project, &now, at).unwrap()),
                Decline => {
                    let over = db.state.tracker_connection(project).unwrap();
                    db.state
                        .decline_tracker(project, &now.proposal, over.as_ref(), at)
                        .unwrap();
                }
                Disconnect => drop(db.state.disconnect_tracker(project, None, at).unwrap()),
            }
            decided.push((*step, names, shares));
        }
        let now = Yes {
            proposal: yes(names.0).proposal.cloned_from(names.1),
            exchange: Exchange {
                comes_in: ComesIn::Picked,
                share_new_items: shares,
            },
        };
        let stands = look(db.state.tracker_connection(project).unwrap(), Ok(now));
        let newest = decided.iter().rposition(|(step, ..)| *step == Connect);
        let may = newest.is_some_and(|newest| {
            let (_, connected, shared) = decided[newest];
            let against = |(step, about, _): &(Step, (&str, &str), bool)| match step {
                Disconnect => true,
                Decline => about.0 == connected.0,
                Names(..) | Shares(_) | Connect => false,
            };
            (connected, shared) == (names, shares) && !decided[newest..].iter().any(against)
        });
        assert_eq!(matches!(stands, Stands::Connected(_)), may, "{order:?}: {stands:?}");
        used += u32::from(may);
        paused += u32::from(matches!(stands, Stands::Paused { .. }));
    }
    assert!(used > 400 && paused > 400, "{used} used, {paused} paused");
}

/// A deleted issue, and one of a tracker that's disconnected, hold work up as before, and say that nobody hears of them.
#[test]
fn what_isnt_followed_any_more_still_blocks() {
    let db = db();
    let item = db.item();
    db.state
        .start_attempt(item, AttemptBranches::Unnamed, Mover::Agent, 1)
        .unwrap();
    let (theirs, done) = (db.titled("acme/other#7"), db.titled("acme/app#8"));
    assert_eq!(
        refused(db.wait(item, &theirs, Standing::Open, 2)),
        ItemRefusal::NoTracker
    );
    let first = db.connect("acme/app", 1);
    db.wait(item, &theirs, Standing::Open, 2).unwrap();
    db.wait(item, &done, Standing::Closed, 2).unwrap();
    let holds = |db: &Db| -> Vec<(Hold, Option<Followed>)> {
        db.waits_for(item)
            .into_iter()
            .map(|(_, hold, seen)| (hold, seen))
            .collect()
    };
    for known in [&theirs, &done] {
        db.read(first, known, RemoteReading::Gone, 3);
    }
    let gone = Some(Followed::Gone);
    assert_eq!(holds(&db), [(Hold::Waits, gone), (Hold::Finished, gone)]);
    db.read(first, &theirs, RemoteReading::Standing(Standing::Open), 2);
    assert_eq!(holds(&db)[0], (Hold::Waits, gone), "an older read");
    db.read(first, &theirs, RemoteReading::Standing(Standing::Open), 4);
    assert_eq!(holds(&db)[0], (Hold::Waits, Some(Followed::Read)), "it's back");

    db.disconnect(5);
    let apart = Some(Followed::Disconnected);
    assert_eq!(holds(&db), [(Hold::Waits, apart), (Hold::Finished, apart)]);
    // A read that was under way when the user disconnected, and is over before or after they connect again.
    db.read(first, &theirs, RemoteReading::Standing(Standing::Closed), 6);
    assert_eq!((holds(&db)[0], db.owed()), ((Hold::Waits, apart), vec![]));
    let again = db.connect("acme/app", 6);
    db.read(first, &theirs, RemoteReading::Standing(Standing::Closed), 6);
    assert_eq!(
        (holds(&db)[0], db.owed()),
        ((Hold::Waits, Some(Followed::Read)), vec![])
    );
    let late = NewBlocker::Issue {
        issue: theirs.clone(),
        through: first,
        standing: Standing::Closed,
        at: 6,
    };
    let second = db.item();
    let late = db
        .state
        .change_item_blockers(second, BlockerChange::Add(late), Mover::User, 6);
    assert_eq!(refused(late), ItemRefusal::ConnectionChanged);
    let linked = db.state.link_item(second, &done, first, Standing::Open, 6);
    assert_eq!(refused(linked), ItemRefusal::ConnectionChanged);
    assert_ne!(again, first);
}

/// An item that waits for an open issue, last followed through acme/new, and the project is connected to acme/app, which
/// knows the issue too. Its agent is at work.
fn last_followed_elsewhere() -> (Db, ItemId, TrackerItemId) {
    let db = db();
    let item = db.item();
    let started = db.state.start_attempt(item, AttemptBranches::Unnamed, Mover::Agent, 1);
    started.unwrap();
    let theirs = db.titled("acme/other#7");
    db.connect("acme/app", 1);
    db.wait(item, &theirs, Standing::Open, 2).unwrap();
    db.connect("acme/new", 3);
    db.wait(item, &theirs, Standing::Open, 4).unwrap();
    db.connect("acme/app", 5);
    (db, item, theirs)
}

const APART: Option<Followed> = Some(Followed::Disconnected);
const FOLLOWED: Option<Followed> = Some(Followed::Read);

#[test]
fn a_blocker_last_followed_through_another_tracker_holds_and_says_so() {
    let (db, item, theirs) = last_followed_elsewhere();
    let holds = [(BlockedBy::Issue(theirs.clone()), Hold::Waits, APART)];
    assert_eq!(db.waits_for(item), holds);
    // What the connected tracker says of the issue isn't taken for it: nothing starts too early.
    let through = db.through(item);
    db.read(through, &theirs, RemoteReading::Standing(Standing::Closed), 6);
    assert_eq!((db.waits_for(item).as_slice(), db.owed()), (holds.as_slice(), vec![]));
}

#[test]
fn adding_it_again_follows_it_through_the_connected_tracker() {
    let (db, item, theirs) = last_followed_elsewhere();
    db.wait(item, &theirs, Standing::Open, 6).unwrap();
    let by = BlockedBy::Issue(theirs.clone());
    assert_eq!(db.waits_for(item), [(by.clone(), Hold::Waits, FOLLOWED)]);
    db.read(db.through(item), &theirs, RemoteReading::Standing(Standing::Closed), 7);
    assert_eq!(db.waits_for(item), [(by.clone(), Hold::Finished, FOLLOWED)]);
    assert_eq!(db.owed(), [WaitEnd::Finished(SeenBlocker::Named(by))]);
    // One that finished meanwhile ends the wait as it's added.
    let (db, item, theirs) = last_followed_elsewhere();
    db.wait(item, &theirs, Standing::Closed, 6).unwrap();
    let by = SeenBlocker::Named(BlockedBy::Issue(theirs));
    assert_eq!(db.owed(), [WaitEnd::Finished(by)]);
}

#[test]
fn connecting_its_own_tracker_again_follows_it() {
    let (db, item, theirs) = last_followed_elsewhere();
    db.connect("acme/new", 6);
    let by = BlockedBy::Issue(theirs.clone());
    assert_eq!(db.waits_for(item), [(by.clone(), Hold::Waits, FOLLOWED)]);
    db.read(db.through(item), &theirs, RemoteReading::Standing(Standing::Closed), 7);
    assert_eq!(db.owed(), [WaitEnd::Finished(SeenBlocker::Named(by))]);
}

#[test]
fn the_user_goes_on_without_it() {
    let (db, item, theirs) = last_followed_elsewhere();
    let waive = BlockerChange::Waive;
    db.state.change_item_blockers(item, waive, Mover::User, 6).unwrap();
    let waived = [(BlockedBy::Issue(theirs), Hold::Waived, APART)];
    assert_eq!(db.waits_for(item), waived);
    // Connecting any tracker leaves what the user said.
    db.connect("acme/third", 7);
    db.connect("acme/app", 8);
    assert_eq!(db.waits_for(item), waived);
}

#[test]
fn removing_it_ends_the_wait() {
    let (db, item, theirs) = last_followed_elsewhere();
    let by = BlockedBy::Issue(theirs);
    let remove = BlockerChange::Remove {
        blocker: by.clone(),
        by_attempt: None,
    };
    db.state.change_item_blockers(item, remove, Mover::User, 6).unwrap();
    let end = WaitEnd::Removed(SeenBlocker::Named(by));
    assert_eq!((db.waits_for(item), db.owed()), (vec![], vec![end]));
}

/// A tracker of another kind, or on another server, can't say anything of an issue.
#[test]
fn an_item_waits_only_for_what_its_tracker_reaches() {
    let db = db();
    let item = db.item();
    db.connect("acme/app", 1);
    let enterprise = db.titled("ghe.acme.com/acme/app#1");
    let linear = TrackerItemId::parse("linear:issue:a").unwrap();
    for elsewhere in [enterprise, linear] {
        assert_eq!(
            refused(db.wait(item, &elsewhere, Standing::Open, 2)),
            ItemRefusal::NotOnTracker
        );
    }
}

/// Each way a blocker can stand when its issue becomes an item's copy, in both projects that know it.
#[test]
fn what_waits_for_an_issue_waits_for_the_item_it_becomes() {
    for (standing, closed, holds, owed) in [
        (Standing::Open, false, Hold::Waits, false),
        (Standing::Open, true, Hold::Finished, true),
        (Standing::Closed, false, Hold::Waits, false),
        (Standing::Closed, true, Hold::Finished, false),
    ] {
        let db = db();
        db.connect("acme/app", 1);
        db.state.connect_tracker(db.other.0, &yes("acme/app"), 1).unwrap();
        let (waiting, twice, item) = (db.item(), db.item(), db.item());
        let there = db.item_in(&db.other);
        db.state
            .start_attempt(waiting, AttemptBranches::Unnamed, Mover::Agent, 1)
            .unwrap();
        let theirs = db.titled("acme/app#7");
        for held in [waiting, twice, there, item] {
            db.wait(held, &theirs, standing, 2).unwrap();
        }
        let add = BlockerChange::Add(NewBlocker::Item(item));
        db.state.change_item_blockers(twice, add, Mover::User, 3).unwrap();
        if closed {
            db.close(item, ItemState::Done);
        }
        db.state
            .link_item(item, &theirs, db.through(item), standing, 4)
            .unwrap();
        let case = format!("{standing:?}, closed: {closed}");
        for held in [waiting, twice, there] {
            assert_eq!(db.waits_for(held), [(BlockedBy::Item(item), holds, None)], "{case}");
        }
        assert_eq!(db.waits_for(item), [], "{case}: not for itself");
        let end = WaitEnd::Finished(SeenBlocker::Named(BlockedBy::Item(item)));
        assert_eq!(db.owed(), Vec::from_iter(owed.then_some(end)), "{case}");
        // From then on the item says how far it is, not a read of its issue, and waiting for the issue is waiting for it.
        db.read(db.through(item), &theirs, RemoteReading::Standing(Standing::Closed), 60);
        assert_eq!(db.waits_for(waiting)[0].1, holds, "{case}");
        let late = db.item();
        db.wait(late, &theirs, Standing::Open, 61).unwrap();
        assert_eq!(db.waits_for(late), [(BlockedBy::Item(item), holds, None)], "{case}");
        // Whoever still knows it as the issue takes it off by that.
        let remove = BlockerChange::Remove {
            blocker: BlockedBy::Issue(theirs),
            by_attempt: None,
        };
        db.state.change_item_blockers(late, remove, Mover::User, 62).unwrap();
        assert_eq!(db.waits_for(late), [], "{case}");
    }
}

/// Each way a read can get in, for an issue nobody has yet and for an item's copy, once the connection it was read through
/// ended: before the project is connected again, and after.
#[test]
fn nothing_read_through_an_ended_connection_gets_in() {
    for again in [false, true] {
        let db = db();
        let (item, other) = (db.item(), db.item());
        let ended = db.connect("acme/app", 1);
        let (copy, free) = (db.titled("acme/app#1"), db.titled("acme/app#2"));
        db.link(item, &copy, 2).unwrap();
        db.wait(item, &free, Standing::Open, 2).unwrap();
        db.disconnect(3);
        if again {
            db.connect("acme/app", 4);
        }
        let rows = || -> Vec<(i64, i64, Option<i64>)> {
            let query = "SELECT finished, read_at, gone_at FROM remote_items ORDER BY id";
            let mut statement = db.state.conn().prepare(query).unwrap();
            let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)));
            rows.unwrap().map(std::result::Result::unwrap).collect()
        };
        let before = (rows(), db.waits_for(item), db.state.project_items(db.own.0).unwrap());
        let why = match again {
            true => ItemRefusal::ConnectionChanged,
            false => ItemRefusal::NoTracker,
        };
        for issue in [&copy, &free] {
            for reading in [RemoteReading::Standing(Standing::Closed), RemoteReading::Gone] {
                db.read(ended, issue, reading, 9);
            }
            let late = NewBlocker::Issue {
                issue: issue.clone(),
                through: ended,
                standing: Standing::Closed,
                at: 9,
            };
            let added = db
                .state
                .change_item_blockers(other, BlockerChange::Add(late), Mover::User, 9);
            assert_eq!(refused(added), why, "{issue}");
            for linked in [item, other] {
                let linked = db.state.link_item(linked, issue, ended, Standing::Closed, 9);
                assert_eq!(refused(linked), why, "{issue}");
            }
        }
        assert_eq!(db.waits_for(other), [], "again: {again}");
        let after = (rows(), db.waits_for(item), db.state.project_items(db.own.0).unwrap());
        assert_eq!(after, before, "again: {again}");
    }
}

/// An item can wait for the issue and for the item it becomes, and the user can have waived one of them.
#[test]
fn two_waits_that_become_one_go_on_as_the_one_nobody_waived() {
    for (waived_first, holds) in [(true, Hold::Waits), (false, Hold::Waived)] {
        let db = db();
        db.connect("acme/app", 1);
        let (waiting, item) = (db.item(), db.item());
        let theirs = db.titled("acme/app#7");
        let change = |change| db.state.change_item_blockers(waiting, change, Mover::User, 3).unwrap();
        change(BlockerChange::Add(NewBlocker::Item(item)));
        if waived_first {
            change(BlockerChange::Waive);
        }
        db.wait(waiting, &theirs, Standing::Open, 4).unwrap();
        if !waived_first {
            change(BlockerChange::Waive);
        }
        db.link(item, &theirs, 5).unwrap();
        assert_eq!(
            db.waits_for(waiting),
            [(BlockedBy::Item(item), holds, None)],
            "{waived_first}"
        );
    }
}

/// What the database refuses by itself, whatever the code above it does.
#[test]
fn the_database_keeps_its_own_rules() {
    let db = db();
    let (item, second) = (db.item(), db.item());
    let there = db.item_in(&db.other);
    let tracker = db.connect("acme/app", 1).tracker.0;
    let (ours, more) = (db.titled("acme/app#1"), db.titled("acme/app#2"));
    db.link(item, &ours, 2).unwrap();
    let (own, other, item, second, there) = (db.own.0.0, db.other.0.0, item.0, second.0, there.0);
    let remote = "INSERT INTO remote_items (tracker, project, item, remote_id, finished, read_at) VALUES";
    for (what, sql) in [
        (
            "two connections",
            format!(
                "INSERT INTO trackers (project, provider, place, yes, connected_at) VALUES ({own}, 'github', 'x', '{{}}', 1)"
            ),
        ),
        (
            "connected without a yes",
            format!("UPDATE trackers SET yes = NULL WHERE id = {tracker}"),
        ),
        (
            "a yes that outlives the connection",
            format!("UPDATE trackers SET disconnected_at = 9 WHERE id = {tracker}"),
        ),
        (
            "two copies of an item",
            format!("{remote} ({tracker}, {own}, {item}, '{more}', 0, 1)"),
        ),
        (
            "another project's tracker",
            format!("{remote} ({tracker}, {other}, NULL, '{more}', 0, 1)"),
        ),
        (
            "another project's item",
            format!("{remote} ({tracker}, {own}, {there}, '{more}', 0, 1)"),
        ),
        (
            "an issue nobody titled",
            format!("{remote} ({tracker}, {own}, {second}, 'github:acme/app#99', 0, 1)"),
        ),
    ] {
        assert!(db.state.conn().execute(&sql, []).is_err(), "{what}");
    }
}
