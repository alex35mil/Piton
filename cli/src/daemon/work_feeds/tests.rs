//! The lines PitonKit decodes, as a connection gets them.

use tokio::sync::mpsc::unbounded_channel;

use super::*;
use crate::{
    apps::work::scratch_reply,
    daemon::feed::Following,
    project::{deletion::FolderOnDisk, identity::ProjectRef},
    session::{
        context::{Checks, PullState},
        status_labels::{StatusLabels, StatusLabelsTable},
    },
    work::{
        AttemptId, Became, BoardHead, Can, Card, Choices, CommentAuthor, CommentId, Followed, FoundItem, Hold,
        ItemKind, ItemLink, ItemState, LabelChoice, Mover, PageAttempt, PageBlocker, PageChange, PageComment,
        PageDelivery, PageDocument, PageFile, PageItem, PagePullRequest, ShownDelivery, ShownPriority, StageName,
        Subtasks, TaskKind, WrittenWith,
    },
    work_files::{ConflictId, DocumentConflict, DocumentId, DocumentRevision, FoundIn, RevisionBy, Scratch},
};

fn choices() -> Choices {
    let words = StatusLabels::new(StatusLabelsTable::default());
    let group = LabelChoice {
        key: "size".into(),
        one: true,
        required: true,
        names: vec!["Small".into(), "Large".into()],
    };
    Choices {
        priorities: vec!["Urgent".into(), "High".into()],
        task_labels: vec![group],
        ..Choices::of(None, &words)
    }
}

fn project() -> ProjectRef {
    ProjectRef {
        id: ProjectId(7),
        name: "app".into(),
        path: "/Users/me/Projects/app".into(),
    }
}

fn card() -> Card {
    Card {
        id: ItemId(12),
        name: "#40".into(),
        url: Some("https://github.com/acme/app/issues/40".into()),
        title: "Fix login".into(),
        kind: ItemKind::Task {
            kind: Some(TaskKind::Bugfix),
        },
        column: ItemState::InProgress,
        place: "5000000001".into(),
        stage: Some(StageName::Implementing),
        priority: Some(ShownPriority {
            place: 1,
            name: Some("Urgent".into()),
        }),
        labels: vec!["Small".into()],
        parent: Some(ItemId(3)),
        waits_for: vec!["P-9".into()],
        subtasks: Some(Subtasks { done: 1, total: 2 }),
        asks: true,
        moves: vec![ItemState::Done, ItemState::Canceled],
    }
}

fn bare(id: u64, kind: ItemKind, place: &str) -> Card {
    Card {
        id: ItemId(id),
        name: format!("P-{id}"),
        url: None,
        title: "Local first".into(),
        kind,
        column: ItemState::Backlog,
        place: place.into(),
        stage: None,
        priority: None,
        labels: vec![],
        parent: None,
        waits_for: vec![],
        subtasks: None,
        asks: false,
        moves: vec![ItemState::Todo],
    }
}

fn page() -> Vec<PagePart> {
    let with = WrittenWith {
        harness: "Pi".into(),
        model: "a/one".into(),
    };
    let link = |id, name: &str| ItemLink {
        id: ItemId(id),
        name: name.into(),
        title: "Local first".into(),
        state: ItemState::Todo,
    };
    let comment = |id, author, editable: bool| {
        PagePart::Comment(PageComment {
            id: CommentId(id),
            author,
            text: "Hi".into(),
            created_at: id,
            edited_at: editable.then_some(9),
            editable,
        })
    };
    let blocker = |by, name: &str, project: Option<&str>, hold, followed| {
        PagePart::Blocker(PageBlocker {
            by,
            name: name.into(),
            title: "First this".into(),
            project: project.map(str::to_string),
            url: None,
            hold,
            followed,
        })
    };
    let delivery = |position, state, pull_requests| PageDelivery {
        position,
        title: Some("The first part".into()),
        branch: "40-fix".into(),
        target: "main".into(),
        state,
        pull_requests,
    };
    let pull = PagePullRequest {
        number: 41,
        url: "https://github.com/acme/app/pull/41".into(),
        title: "Fix login".into(),
        state: Some(PullState::Open),
        checks: Some(Checks::Pending),
    };
    let merged = ShownDelivery::Merged {
        commit: Some("abc".into()),
        at: 8,
    };
    let attempt = AttemptId(2);
    vec![
        PagePart::Item(Box::new(PageItem {
            id: ItemId(12),
            project: project(),
            name: "#40".into(),
            number: "P-12".into(),
            url: Some("https://github.com/acme/app/issues/40".into()),
            title: "Fix login".into(),
            text: "It fails.".into(),
            written_with: Some(with.clone()),
            kind: ItemKind::Task { kind: None },
            state: ItemState::InProgress,
            stage: Some(StageName::Ready),
            priority: Some(ShownPriority { place: 9, name: None }),
            labels: vec!["free".into()],
            missing_labels: vec!["size".into()],
            parent: Some(link(3, "P-3")),
            created_at: 1,
            updated_at: 2,
            closed_at: None,
            choices: choices(),
            can: Can {
                moves: vec![ItemState::Done],
                take_parent: true,
                take_subtasks: false,
                waive: true,
            },
            locked: Some("the folder isn't there".into()),
        })),
        comment(1, CommentAuthor::User, true),
        comment(2, CommentAuthor::Agent(with.clone()), true),
        comment(3, CommentAuthor::Person { name: "ann".into() }, false),
        PagePart::Attempt(PageAttempt {
            id: attempt,
            number: 1,
            stage: StageName::Ready,
            branch: Some("40-fix".into()),
            in_parts: true,
            deliveries: vec![
                delivery(1, merged, vec![]),
                delivery(2, ShownDelivery::Dropped, vec![]),
                delivery(3, ShownDelivery::Submitted, vec![pull]),
                delivery(4, ShownDelivery::Open, vec![]),
            ],
            started_at: 3,
            ended_at: None,
            problems: vec![PageProblem {
                path: Some("big.bin".into()),
                message: "it's too large".into(),
            }],
        }),
        PagePart::Document(PageDocument {
            id: DocumentId(4),
            attempt,
            path: "plan.md".into(),
            shown: 2,
            conflicts: vec![DocumentConflict {
                id: ConflictId(6),
                base: Some(1),
                theirs: 3,
                found: FoundIn::Edit,
                found_at: 7,
            }],
            removed_at: None,
        }),
        PagePart::File(PageFile {
            attempt,
            path: "designs/a.html".into(),
            content: "ab".repeat(32),
            size: 10,
            at: 5,
            removed_at: Some(6),
        }),
        blocker(BlockedBy::Item(ItemId(9)), "P-9", Some("other"), Hold::Waits, None),
        blocker(
            BlockedBy::Issue("github:acme/app#50".parse().unwrap()),
            "#50",
            None,
            Hold::Waived,
            Some(Followed::Disconnected),
        ),
        PagePart::Subtasks {
            items: vec![link(13, "P-13")],
        },
        PagePart::History {
            changes: vec![
                PageChange {
                    became: Became::State { state: ItemState::Todo },
                    by: Mover::User,
                    at: 1,
                },
                PageChange {
                    became: Became::Stage {
                        attempt,
                        stage: StageName::Planning,
                    },
                    by: Mover::Agent,
                    at: 2,
                },
            ],
        },
    ]
}

/// Disconnecting a tracker goes through none of the items' operations. What's open hears of it all the same, and then has what
/// a new app gets: names, and a blocker nobody hears of any more.
#[test]
fn what_is_open_follows_a_tracker_that_is_disconnected() {
    use crate::{
        project::place::CheckoutPlace,
        relations::{Lifecycle, blocker::Standing},
        state::State,
        tracker::connection::{Exchange, Proposal, TrackerPlace, Yes},
        work::{BlockerChange, NewBlocker, NewItem, Writer, plain_rules},
    };
    let dir = tempfile::tempdir().unwrap();
    let state = State::open(&dir.path().join("piton.db")).unwrap();
    let source = CheckoutPlace::at(dir.path()).unwrap().source().to_path_buf();
    let project = state.project_at(&source).unwrap().unwrap().id;
    let rules = plain_rules(&source);
    let yes = Yes {
        proposal: Proposal::for_tests(TrackerPlace::github("acme/app")),
        exchange: Exchange::NARROWEST,
    };
    let through = state.connect_tracker(project, &yes, 1).unwrap();
    let standing = Standing::Status {
        lifecycle: Lifecycle::Todo,
    };
    let add = |title: &str| {
        let new = NewItem {
            project,
            kind: ItemKind::Epic,
            title: title.into(),
            text: String::new(),
            writer: Writer::User,
            state: ItemState::Todo,
            by: Mover::User,
            priority: None,
            parent: None,
            labels: vec![],
        };
        state.add_item(new, &rules, 2).unwrap().id
    };
    let (linked, waiting) = (add("Linked"), add("Waiting"));
    state.know_issue_for_tests("github:acme/app#12", "#12", "Linked");
    state.know_issue_for_tests("github:acme/app#40", "#40", "A teammate's");
    let issue = |id: &str| id.parse().unwrap();
    state
        .link_item(linked, &issue("github:acme/app#12"), through, standing, 3)
        .unwrap();
    let blocker = NewBlocker::Issue {
        issue: issue("github:acme/app#40"),
        through,
        standing,
        at: 3,
    };
    state
        .change_item_blockers(waiting, BlockerChange::Add(blocker), Mover::User, 3)
        .unwrap();

    let words = StatusLabels::new(StatusLabelsTable::default());
    let showing = Showing {
        rules: Some(&rules),
        locked: None,
        words: &words,
    };
    let board = || state.board(project, showing).unwrap().unwrap();
    let page = || state.item_page(waiting, showing, |_| vec![]).unwrap().unwrap();
    let (out, mut lines) = unbounded_channel();
    let following = Following::default();
    let weak = Arc::downgrade(&following);
    let mut feeds = (
        Feed::new("board", ("project", project.0), board()),
        Feed::new("item", ("item", waiting.0), page()),
    );
    feeds.0.follow(&weak, &out);
    feeds.1.follow(&weak, &out);
    let first: Vec<String> = [lines.try_recv().unwrap(), lines.try_recv().unwrap()]
        .map(|line| line.to_string())
        .into();
    assert!(first[0].contains("\"#12\"") && first[1].contains("\"read\""));

    let mut changes = state.follow_work();
    changes.borrow_and_update();
    assert!(state.disconnect_tracker(project, None, 4).unwrap());
    assert!(changes.has_changed().unwrap(), "what's open is worked out again");
    feeds.0.replace(board());
    feeds.1.replace(page());
    let change: serde_json::Value = serde_json::from_str(&lines.try_recv().unwrap()).unwrap();
    assert_eq!(
        (&change["type"], &change["set"][0]["name"]),
        (&"board_change".into(), &"P-1".into())
    );
    let change: serde_json::Value = serde_json::from_str(&lines.try_recv().unwrap()).unwrap();
    assert_eq!(change["set"][0]["followed"], "disconnected");
    assert!(lines.try_recv().is_err());
}

/// Writes the lines and replies PitonKit decodes (`apps/packages/PitonKit/Tests/Fixtures/work.jsonl`): a board and a page, each
/// with a change, then a search's items, a document's revisions, and the scratch files there are to remove, or none. Fails when the committed file is stale; regenerate with
/// `PITON_WRITE_FIXTURES=1 cargo test fixtures` in cli/.
#[test]
fn work_fixtures() {
    let (out, mut lines) = unbounded_channel();
    let following = Following::default();
    let weak = Arc::downgrade(&following);
    let head = |locked: Option<&str>| {
        BoardPart::Board(BoardHead {
            project: project(),
            choices: choices(),
            locked: locked.map(str::to_string),
        })
    };
    let epic = BoardPart::Card(bare(3, ItemKind::Epic, "5000000000"));
    let review = BoardPart::Card(bare(14, ItemKind::Review, "5000000002"));
    let mut board = Feed::new(
        "board",
        ("project", 7),
        vec![head(None), BoardPart::Card(card()), epic, review],
    );
    board.follow(&weak, &out);
    let moved = bare(3, ItemKind::Epic, "5000000003");
    board.replace(vec![
        head(Some("it isn't there")),
        BoardPart::Card(card()),
        BoardPart::Card(moved),
    ]);
    let mut shown = Feed::new("item", ("item", 12), page());
    shown.follow(&weak, &out);
    let mut fewer = page();
    fewer.remove(1);
    shown.replace(fewer);
    let found = FoundItem {
        id: ItemId(12),
        project: project(),
        name: "#40".into(),
        title: "Fix login".into(),
        kind: ItemKind::Epic,
        state: ItemState::Done,
    };
    let with = WrittenWith {
        harness: "Pi".into(),
        model: "a/one".into(),
    };
    let writers = [
        RevisionBy::User,
        RevisionBy::Agent(with),
        RevisionBy::Folder,
        RevisionBy::Piton,
    ];
    let revisions: Vec<DocumentRevision> = (1..)
        .zip(writers)
        .map(|(number, by)| DocumentRevision { number, by, at: 5 })
        .collect();
    let mut content = String::new();
    while let Ok(line) = lines.try_recv() {
        content += &format!("{line}\n");
    }
    content += &format!("{}\n", serde_json::json!({"items": [found]}));
    content += &format!("{}\n", serde_json::json!({"revisions": revisions}));
    let scratch = Scratch {
        folder: FolderOnDisk::made_up(7, 1_800_000_000_123_456_789),
        files: 3,
        bytes: 5_000_000_000,
    };
    content += &format!("{}\n", scratch_reply(Some(scratch)));
    content += &format!("{}\n", scratch_reply(None));
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../apps/packages/PitonKit/Tests/Fixtures/work.jsonl");
    if std::env::var_os("PITON_WRITE_FIXTURES").is_some() {
        std::fs::write(&path, &content).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(&path).unwrap_or_default(),
        content,
        "stale: run `PITON_WRITE_FIXTURES=1 cargo test fixtures` in cli/"
    );
}
