//! What boards, pages, and searches show, from a real database file, and that no change of it goes uncounted.

use std::path::PathBuf;

use super::*;
use crate::{
    project::{place::CheckoutPlace, shipped::ReadyContent},
    relations::{Lifecycle, TrackerItemId, blocker::Standing},
    session::status_labels::StatusLabelsTable,
    sync::Random,
    tracker::connection::{Exchange, Proposal, TrackerPlace, Yes},
    work::{
        AttemptBranches, AttemptChange, BlockerChange, CommentAuthor, ItemChange, ItemError, ItemState, LabelChoice,
        Mover, NewBlocker, NewItem, TaskKind, Writer, WrittenWith, github_rules, plain_rules,
    },
    work_files::WorkPath,
};

const TASK: ItemKind = ItemKind::Task { kind: None };

struct Db {
    dir: tempfile::TempDir,
    state: State,
    project: ProjectId,
    rules: ItemRules,
    words: StatusLabels,
}

fn source(dir: &tempfile::TempDir, name: &str) -> PathBuf {
    let path = dir.path().join(name);
    std::fs::create_dir_all(&path).unwrap();
    CheckoutPlace::at(&path).unwrap().source().to_path_buf()
}

fn db() -> Db {
    let dir = tempfile::tempdir().unwrap();
    let state = State::open(&dir.path().join("piton.db")).unwrap();
    let app = source(&dir, "app");
    Db {
        project: state.project_at(&app).unwrap().unwrap().id,
        rules: github_rules(&app),
        words: StatusLabels::new(StatusLabelsTable {
            ready: Some("Your turn".into()),
            ..Default::default()
        }),
        state,
        dir,
    }
}

impl Db {
    fn add(&self, kind: ItemKind, title: &str, with: impl FnOnce(&mut NewItem)) -> ItemId {
        let mut new = NewItem {
            project: self.project,
            kind,
            title: title.into(),
            text: String::new(),
            writer: Writer::User,
            state: ItemState::Todo,
            by: Mover::User,
            priority: None,
            parent: None,
            labels: Vec::new(),
        };
        with(&mut new);
        self.state.add_item(new, &self.rules, 10).unwrap().id
    }

    fn change(&self, item: ItemId, change: ItemChange) -> Result<Item> {
        self.state.change_item(item, change, &self.rules, 20)
    }

    fn showing(&self) -> Showing<'_> {
        Showing {
            rules: Some(&self.rules),
            locked: None,
            words: &self.words,
        }
    }

    fn board(&self) -> Vec<BoardPart> {
        self.state.board(self.project, self.showing()).unwrap().unwrap()
    }

    fn card(&self, item: ItemId) -> Card {
        let found = self.board().into_iter().find_map(|part| match part {
            BoardPart::Card(card) if card.id == item => Some(card),
            BoardPart::Card(_) | BoardPart::Board(_) => None,
        });
        found.unwrap()
    }

    fn page(&self, item: ItemId) -> Vec<PagePart> {
        let none = |_| Vec::new();
        self.state.item_page(item, self.showing(), none).unwrap().unwrap()
    }

    fn page_item(&self, item: ItemId) -> PageItem {
        let found = self.page(item).into_iter().find_map(|part| match part {
            PagePart::Item(item) => Some(*item),
            PagePart::Comment(_)
            | PagePart::Attempt(_)
            | PagePart::Document(_)
            | PagePart::File(_)
            | PagePart::Blocker(_)
            | PagePart::Subtasks { .. }
            | PagePart::History { .. } => None,
        });
        found.unwrap()
    }

    fn found(&self, query: &str) -> Vec<String> {
        let found = self.state.find_items(query, &Within::default()).unwrap();
        found.into_iter().map(|item| item.title).collect()
    }

    /// Connects the project to acme/app on GitHub.
    fn connect(&self) -> crate::tracker::connection::Period {
        let yes = Yes {
            proposal: Proposal::for_tests(TrackerPlace::github("acme/app")),
            exchange: Exchange::NARROWEST,
        };
        self.state.connect_tracker(self.project, &yes, 1).unwrap()
    }

    /// An issue as a read of the tracker leaves it.
    fn issue(&self, number: u64, title: &str) -> TrackerItemId {
        let id = format!("github:acme/app#{number}");
        self.state.know_issue_for_tests(&id, &format!("#{number}"), title);
        TrackerItemId::parse(&id).unwrap()
    }
}

const TODO: Standing = Standing::Status {
    lifecycle: Lifecycle::Todo,
};

#[test]
fn a_card_says_what_the_user_sees() {
    let db = db();
    let epic = db.add(ItemKind::Epic, "Local first", |_| {});
    let task = db.add(
        ItemKind::Task {
            kind: Some(TaskKind::Bugfix),
        },
        "Fix login",
        |new| {
            new.parent = Some(epic);
            new.priority = Some(1);
            new.labels = vec!["small".into(), "free".into()];
        },
    );
    let other = db.add(TASK, "Later", |new| new.parent = Some(epic));
    let waits = BlockerChange::Add(NewBlocker::Item(other));
    db.state.change_item_blockers(task, waits, Mover::User, 11).unwrap();
    let attempt = db
        .state
        .start_attempt(task, AttemptBranches::Unnamed, Mover::Agent, 12)
        .unwrap();
    db.state
        .change_attempt(attempt.id, AttemptChange::Implement, Mover::Agent, 13)
        .unwrap();

    let card = db.card(task);
    assert_eq!(
        serde_json::to_value(BoardPart::Card(card)).unwrap(),
        serde_json::json!({
            "part": "card", "id": task, "name": "P-2", "title": "Fix login", "kind": {"type": "task", "work": "bugfix"},
            "column": "in_progress", "place": "5000000001", "stage": "implementing",
            "priority": {"place": 1, "name": "Now"}, "labels": ["Small", "free"], "parent": epic,
            "waits_for": ["P-3"], "moves": ["done", "canceled"]
        })
    );
    assert_eq!(db.card(epic).subtasks, Some(Subtasks { done: 0, total: 2 }));
    db.change(
        other,
        ItemChange::State {
            to: ItemState::Done,
            by: Mover::User,
        },
    )
    .unwrap();
    assert_eq!(db.card(epic).subtasks, Some(Subtasks { done: 1, total: 2 }));
    assert_eq!(db.card(task).waits_for, [""; 0], "what it waited for is done");

    // The head has every word and choice.
    let Some(BoardPart::Board(head)) = db.board().into_iter().next() else {
        panic!("the head comes first");
    };
    let names: Vec<&str> = head.choices.columns.iter().map(|column| column.name.as_str()).collect();
    assert_eq!(names, ["Backlog", "Todo", "In Progress", "Done", "Canceled"]);
    assert_eq!(head.choices.stages[2].name, "Your turn", "the user's own word");
    assert_eq!(head.choices.priorities, ["Now", "Later"]);
    let keys = |labels: &[LabelChoice]| labels.iter().map(|group| group.key.clone()).collect::<Vec<_>>();
    assert_eq!(keys(&head.choices.epic_labels), ["area"]);
    assert_eq!(keys(&head.choices.task_labels), ["area", "size", "risk", "gate"]);

    // Without the project's settings it still shows, and says why it can't be changed.
    let locked = Showing {
        rules: None,
        locked: Some("it isn't there"),
        words: &db.words,
    };
    let board = db.state.board(db.project, locked).unwrap().unwrap();
    let BoardPart::Board(head) = &board[0] else { panic!() };
    assert_eq!((head.locked.as_deref(), board.len()), (Some("it isn't there"), 4));
    assert!(db.state.board(ProjectId(99), db.showing()).unwrap().is_none());
}

/// A linked item goes by its reference, on its own card and where others name it. Once the tracker is disconnected, by its
/// number again.
#[test]
fn a_linked_item_goes_by_its_reference_while_its_tracker_is_connected() {
    let db = db();
    let through = db.connect();
    let (linked, waiting) = (db.add(TASK, "Linked", |_| {}), db.add(TASK, "Waiting", |_| {}));
    db.state
        .link_item(linked, &db.issue(12, "Linked"), through, TODO, 5)
        .unwrap();
    let add = |blocker| {
        db.state
            .change_item_blockers(waiting, BlockerChange::Add(blocker), Mover::User, 6)
            .unwrap()
    };
    add(NewBlocker::Item(linked));
    add(NewBlocker::Issue {
        issue: db.issue(40, "A teammate's"),
        through,
        standing: TODO,
        at: 6,
    });
    let card = db.card(linked);
    assert_eq!(
        (card.name.as_str(), card.url.as_deref()),
        ("#12", Some("https://github.com/acme/app/issues/12"))
    );
    assert_eq!(db.card(waiting).waits_for, ["#12", "#40"]);
    for query in ["#12", "12", "p-1", "P1"] {
        assert_eq!(db.found(query), ["Linked"], "{query}");
    }

    let before = db.state.work_changes();
    assert!(db.state.disconnect_tracker(db.project, None, 7).unwrap());
    assert!(db.state.work_changes() > before, "open boards are sent it");
    assert_eq!(db.card(linked).name, "P-1");
    assert_eq!(db.card(waiting).waits_for, ["P-1", "#40"]);
    let blockers = db.page(waiting).into_iter().filter_map(|part| match part {
        PagePart::Blocker(blocker) => Some((blocker.title, blocker.followed)),
        PagePart::Item(_)
        | PagePart::Comment(_)
        | PagePart::Attempt(_)
        | PagePart::Document(_)
        | PagePart::File(_)
        | PagePart::Subtasks { .. }
        | PagePart::History { .. } => None,
    });
    let blockers: Vec<_> = blockers.collect();
    let lost = Some(crate::work::Followed::Disconnected);
    assert_eq!(
        blockers,
        [("Linked".to_string(), None), ("A teammate's".to_string(), lost)]
    );
}

/// What's offered is what's taken: every kind of item in every state, without live work and with work at each stage.
#[test]
fn an_item_can_be_moved_where_its_card_says() {
    let states = [
        ItemState::Backlog,
        ItemState::Todo,
        ItemState::InProgress,
        ItemState::Done,
        ItemState::Canceled,
    ];
    let ready = AttemptChange::Report(ReadyContent::Unread);
    let stages = [
        None,
        Some(AttemptChange::Plan),
        Some(AttemptChange::Implement),
        Some(ready),
    ];
    for kind in [TASK, ItemKind::Epic, ItemKind::Review] {
        for (from, started) in states
            .iter()
            .flat_map(|state| stages.iter().map(|stage| (*state, stage)))
        {
            for to in states {
                let db = db();
                let item = db.add(kind, "A", |new| new.state = ItemState::Todo);
                if let Some(stage) = started {
                    let attempt = db
                        .state
                        .start_attempt(item, AttemptBranches::Unnamed, Mover::Agent, 11)
                        .unwrap();
                    db.state
                        .change_attempt(attempt.id, stage.clone(), Mover::Agent, 12)
                        .unwrap();
                }
                if db
                    .change(
                        item,
                        ItemChange::State {
                            to: from,
                            by: Mover::User,
                        },
                    )
                    .is_err()
                {
                    continue; // Live work can't be in Backlog or Todo.
                }
                let card = db.card(item);
                assert_eq!(card.column, from);
                assert_eq!(db.page_item(item).can.moves, card.moves);
                if from == to {
                    assert!(!card.moves.contains(&to));
                    continue;
                }
                let moved = db.change(item, ItemChange::State { to, by: Mover::User });
                let what = format!("{kind:?} from {from:?} to {to:?}, at {started:?}");
                assert_eq!(card.moves.contains(&to), moved.is_ok(), "{what}: {moved:?}");
            }
        }
    }
}

#[test]
fn a_page_has_everything_about_its_item() {
    let db = db();
    let with = WrittenWith {
        harness: "Pi".into(),
        model: "a/one".into(),
    };
    let epic = db.add(ItemKind::Epic, "Local first", |_| {});
    let task = db.add(TASK, "Fix login", |new| {
        new.parent = Some(epic);
        new.text = "It fails.".into();
        new.writer = Writer::Agent(with.clone());
    });
    for author in [
        CommentAuthor::User,
        CommentAuthor::Agent(with.clone()),
        CommentAuthor::Person { name: "ann".into() },
    ] {
        db.state.add_item_comment(task, author, "Hi", &db.rules, 12).unwrap();
    }
    let attempt = db
        .state
        .start_attempt(task, AttemptBranches::Unnamed, Mover::Agent, 13)
        .unwrap();
    let folder = db.state.attempt_source(attempt.id).unwrap().unwrap();
    let plan = WorkPath::parse("plan.md").unwrap();
    db.state
        .edit_document(attempt.id, folder, &plan, None, ("# Plan", &Writer::User), 14)
        .unwrap();

    let item = db.page_item(task);
    assert_eq!((item.text.as_str(), item.written_with), ("It fails.", Some(with)));
    assert_eq!(item.parent.map(|parent| parent.title).as_deref(), Some("Local first"));
    assert_eq!(item.missing_labels, ["area", "size"]);
    assert_eq!((item.stage, item.can.take_parent), (Some(StageName::Planning), true));
    assert!(item.can.take_subtasks && !item.can.waive);
    let mut editable = Vec::new();
    let mut counts = BTreeMap::new();
    for part in db.page(task) {
        let kind = match part {
            PagePart::Item(_) => "item",
            PagePart::Comment(comment) => {
                editable.push(comment.editable);
                "comment"
            }
            PagePart::Attempt(attempt) => {
                assert_eq!((attempt.number, attempt.stage), (1, StageName::Planning));
                "attempt"
            }
            PagePart::Document(document) => {
                assert_eq!((document.path.as_str(), document.shown), ("plan.md", 1));
                "document"
            }
            PagePart::File(_) => "file",
            PagePart::Blocker(_) => "blocker",
            PagePart::Subtasks { items } => {
                assert!(items.is_empty());
                "subtasks"
            }
            PagePart::History { changes } => {
                let became: Vec<Became> = changes.into_iter().map(|change| change.became).collect();
                let stage = StageName::Planning;
                let attempt = attempt.id;
                assert_eq!(
                    became,
                    [
                        Became::State { state: ItemState::Todo },
                        Became::State {
                            state: ItemState::InProgress
                        },
                        Became::Stage { attempt, stage },
                    ]
                );
                "history"
            }
        };
        *counts.entry(kind).or_insert(0) += 1;
    }
    assert_eq!(editable, [true, true, false], "a person's only on the tracker");
    let once = [
        ("attempt", 1),
        ("comment", 3),
        ("document", 1),
        ("history", 1),
        ("item", 1),
        ("subtasks", 1),
    ];
    assert_eq!(counts, BTreeMap::from(once));
    let under: Vec<String> = db
        .page(epic)
        .into_iter()
        .find_map(|part| match part {
            PagePart::Subtasks { items } => Some(items.into_iter().map(|item| item.name).collect()),
            PagePart::Item(_)
            | PagePart::Comment(_)
            | PagePart::Attempt(_)
            | PagePart::Document(_)
            | PagePart::File(_)
            | PagePart::Blocker(_)
            | PagePart::History { .. } => None,
        })
        .unwrap();
    assert_eq!(under, ["P-2"]);
    // A subtask takes none of its own, and its Task is no Epic's any deeper.
    let subtask = db.add(TASK, "Deep", |new| new.parent = Some(task));
    assert!(!db.page_item(subtask).can.take_subtasks);
}

#[test]
fn a_search_finds_names_then_titles_then_texts() {
    let db = db();
    let add = |title: &str, text: &str| db.add(TASK, title, |new| new.text = text.into());
    add("Sign in fails", "On the phone.");
    let done = add("Sign out", "");
    add("Phone layout", "Everyone has to sign it. ÄRGER");
    add("12 monkeys", "");
    db.change(
        done,
        ItemChange::State {
            to: ItemState::Done,
            by: Mover::User,
        },
    )
    .unwrap();
    assert_eq!(
        db.found("SIGN"),
        ["Sign in fails", "Sign out", "Phone layout"],
        "open ones first"
    );
    assert_eq!(db.found("sign phone"), ["Sign in fails", "Phone layout"]);
    assert_eq!(db.found("ärger"), ["Phone layout"]);
    assert_eq!(db.found("p-2"), ["Sign out"]);
    assert_eq!(db.found("12"), ["12 monkeys"]);
    for nothing in ["", "  ", "P-9", "zebra"] {
        assert_eq!(db.found(nothing), [""; 0], "{nothing:?}");
    }
    // In one project, or in all.
    let there = source(&db.dir, "other");
    let other = db.state.project_at(&there).unwrap().unwrap().id;
    let new = NewItem {
        project: other,
        kind: TASK,
        title: "Sign there".into(),
        text: String::new(),
        writer: Writer::User,
        state: ItemState::Todo,
        by: Mover::User,
        priority: None,
        parent: None,
        labels: Vec::new(),
    };
    db.state.add_item(new, &plain_rules(&there), 30).unwrap();
    let within = |project| {
        let within = Within {
            project,
            ..Within::default()
        };
        db.state.find_items("sign", &within).unwrap().len()
    };
    assert_eq!((within(None), within(Some(other)), within(Some(db.project))), (4, 1, 3));
}

/// A search for finished or for some Epic's Tasks finds them, however many others match.
#[test]
fn states_and_a_parent_count_before_the_limit() {
    let db = db();
    let epic = db.add(ItemKind::Epic, "Epic", |_| {});
    let done = db.add(TASK, "Sign done", |new| new.state = ItemState::Done);
    let under = db.add(TASK, "Other", |new| {
        new.text = "sign".into();
        new.parent = Some(epic);
    });
    for n in 0..=FOUND {
        db.add(TASK, &format!("Sign {n}"), |_| {});
    }
    let found = |within: Within| -> Vec<ItemId> {
        let found = db.state.find_items("sign", &within).unwrap();
        found.into_iter().map(|item| item.id).collect()
    };
    let all = found(Within::default());
    assert_eq!(
        (all.len(), all.contains(&done), all.contains(&under)),
        (FOUND, false, false)
    );
    let states = Some(vec![ItemState::Done, ItemState::Canceled]);
    assert_eq!(
        found(Within {
            states,
            ..Within::default()
        }),
        [done]
    );
    let parent = Some(epic);
    assert_eq!(
        found(Within {
            parent,
            ..Within::default()
        }),
        [under]
    );
}

#[test]
fn a_refused_change_and_a_read_count_nothing() {
    let db = db();
    let item = db.add(TASK, "A", |_| {});
    let before = db.state.work_changes();
    db.board();
    db.page(item);
    db.found("a");
    assert!(matches!(
        db.change(item, ItemChange::Priority(Some(9))),
        Err(ItemError::Refused(_))
    ));
    db.state.use_project(db.project, 40).unwrap();
    assert_eq!(db.state.work_changes(), before);
    db.change(item, ItemChange::Priority(Some(1))).unwrap();
    assert!(db.state.work_changes() > before);
}

/// Whatever is done by whichever operation: when a board or a page shows something else, that was counted.
#[test]
fn nothing_that_shows_changes_uncounted() {
    let db = db();
    let mut random = Random(5);
    let mut through = Some(db.connect());
    let mut items: Vec<ItemId> = (0..6).map(|n| db.add(TASK, &format!("Item {n}"), |_| {})).collect();
    items.push(db.add(ItemKind::Epic, "Epic", |_| {}));
    let plan = WorkPath::parse("plan.md").unwrap();
    let mut shown = 0;
    for step in 0..1_500_u64 {
        let at = 100 + step;
        let item = items[random.below(items.len())];
        let other = items[random.below(items.len())];
        let seen = |db: &Db| (db.board(), items.iter().map(|item| db.page(*item)).collect::<Vec<_>>());
        let (before, count) = (seen(&db), db.state.work_changes());
        // Most may be refused: that's fine here.
        match random.below(13) {
            0 => drop(db.change(item, ItemChange::Move(crate::work::Beside::Above(other)))),
            1 => drop(db.change(
                item,
                ItemChange::AddLabel(["Small", "Large", "free"][random.below(3)].into()),
            )),
            2 => drop(db.change(item, ItemChange::RemoveLabel("free".into()))),
            3 => {
                let to = [ItemState::Todo, ItemState::Done, ItemState::Canceled][random.below(3)];
                drop(db.change(item, ItemChange::State { to, by: Mover::User }));
            }
            4 => drop(db.change(item, ItemChange::Parent((random.below(2) == 0).then_some(items[6])))),
            5 => {
                let add = BlockerChange::Add(NewBlocker::Item(other));
                drop(db.state.change_item_blockers(item, add, Mover::User, at));
            }
            6 => drop(
                db.state
                    .change_item_blockers(item, BlockerChange::Waive, Mover::User, at),
            ),
            7 => drop(db.state.start_attempt(item, AttemptBranches::Unnamed, Mover::Agent, at)),
            8 | 9 => {
                let attempts = db.state.item_attempts(item).unwrap();
                if let Some(attempt) = attempts.last() {
                    let folder = db.state.attempt_source(attempt.id).unwrap().unwrap();
                    let text = format!("{}\n", random.below(4));
                    let base = (random.below(2) == 0).then_some(1);
                    let edit = (text.as_str(), &Writer::User);
                    drop(db.state.edit_document(attempt.id, folder, &plan, base, edit, at));
                }
            }
            10 => {
                let number = 1 + random.below(4) as u64;
                let title = format!("Issue {}", random.below(3));
                let issue = db.issue(number, &title);
                if let Some(through) = through {
                    drop(db.state.link_item(item, &issue, through, TODO, at));
                }
            }
            11 => match through.take() {
                Some(_) => drop(db.state.disconnect_tracker(db.project, None, at).unwrap()),
                None => through = Some(db.connect()),
            },
            _ => drop(
                db.state
                    .add_item_comment(item, CommentAuthor::User, "Hi", &db.rules, at),
            ),
        }
        if seen(&db) != before {
            shown += 1;
            assert!(db.state.work_changes() > count, "step {step}");
        }
    }
    assert!(shown > 300, "{shown}");
}
