//! Each change an agent can ask for, in a real database with two projects whose items have the same numbers. A stage, and
//! saving files first, need the daemon: `tests/e2e/items-fixture.mjs`.

use super::*;
use crate::{
    daemon::own_work::tests::{Host, host_with},
    relations::{TrackerItemId, blocker::Standing},
    tracker::connection::{Exchange, Proposal, TrackerPlace, Yes},
    work::{Blocker, Hold, StateChange, github_rules, plain_rules, with_odd_priorities},
};

const ONE: ItemNumber = ItemNumber(1);
const TWO: ItemNumber = ItemNumber(2);
const THREE: ItemNumber = ItemNumber(3);

fn with() -> WrittenWith {
    WrittenWith {
        harness: "Pi".into(),
        model: "a/one".into(),
    }
}

fn mine(text: &str) -> Words {
    Words {
        text: text.into(),
        users_own: false,
    }
}

fn theirs(text: &str) -> Words {
    Words {
        users_own: true,
        ..mine(text)
    }
}

fn new(title: &str) -> NewOwnItem {
    NewOwnItem {
        title: title.into(),
        kind: ItemKind::Task {
            kind: Some(TaskKind::Feature),
        },
        words: mine("Because."),
        state: ItemState::Todo,
        priority: None,
        parent: None,
        labels: Vec::new(),
        blocked_by: Vec::new(),
        on_users_word: false,
    }
}

fn edit(item: ItemNumber) -> OwnEdit {
    OwnEdit {
        item,
        version: None,
        title: None,
        words: None,
        kind: None,
        state: None,
        priority: None,
        parent: None,
        add_labels: Vec::new(),
        remove_labels: Vec::new(),
        add_blocked_by: Vec::new(),
        remove_blocked_by: Vec::new(),
        place: None,
        on_users_word: false,
    }
}

impl Host {
    /// What an agent of our project asks for.
    fn ask(&self, change: OwnChange) -> Result<OwnChanged> {
        self.own(0).apply(change, &self.projects[0].1, &with(), 9)
    }

    fn edit(&self, edit: OwnEdit) -> Result<OwnChanged> {
        self.ask(OwnChange::Edit(edit))
    }

    fn item(&self, item: ItemNumber) -> Item {
        self.own(0).item(item).unwrap()
    }

    fn history(&self, item: ItemNumber) -> StateChange {
        let id = self.item(item).id;
        let mut history = lock(&self.state).item_history(id).unwrap();
        history.pop().unwrap()
    }

    fn blockers(&self, item: ItemNumber) -> Vec<Blocker> {
        let id = self.item(item).id;
        lock(&self.state).item_blockers(id).unwrap()
    }

    /// Everything of both projects that a change could reach.
    fn all(&self) -> String {
        let state = lock(&self.state);
        let of = |project| {
            let items = state.project_items(project).unwrap();
            let more: Vec<_> = items
                .iter()
                .map(|item| {
                    (
                        state.item_comments(item.id).unwrap(),
                        state.item_attempts(item.id).unwrap(),
                        state.item_history(item.id).unwrap(),
                    )
                })
                .collect();
            (items, more, state.project_blockers(project).unwrap())
        };
        format!("{:?}", self.projects.each_ref().map(|(project, _)| of(*project)))
    }
}

#[test]
fn an_item_is_created_with_all_that_was_said() {
    let host = host_with(github_rules);
    let created = host.ask(OwnChange::Create(NewOwnItem {
        priority: Some("later".into()),
        parent: Some(TWO),
        labels: vec!["area: cli".into()],
        blocked_by: vec![ONE, THREE],
        ..new("Add it")
    }));
    let four = ItemNumber(4);
    let item = host.item(four);
    let version = Some(item_version(&item));
    assert_eq!(created, Ok(OwnChanged::Item { item: four, version }));
    assert_eq!((item.title.as_str(), item.text.text.as_str()), ("Add it", "Because."));
    assert_eq!(item.text.written_with, Some(with()));
    assert_eq!(item.parent, Some(host.item(TWO).id));
    assert_eq!(
        (item.priority.unwrap().0, item.labels),
        (2, vec!["Area: CLI".to_string()])
    );
    assert_eq!(host.blockers(four).len(), 2);
    assert_eq!(host.history(four).by, Mover::Agent);
    let users = host.ask(OwnChange::Create(NewOwnItem {
        words: theirs("I want it."),
        on_users_word: true,
        ..new("Mine")
    }));
    assert!(matches!(
        users,
        Ok(OwnChanged::Item {
            item: ItemNumber(5),
            ..
        })
    ));
    assert_eq!(host.item(ItemNumber(5)).text.written_with, None);
    assert_eq!(host.history(ItemNumber(5)).by, Mover::User);
}

#[test]
fn an_edit_changes_what_it_names_and_nothing_else() {
    let host = host_with(github_rules);
    let all = OwnEdit {
        version: Some(item_version(&host.item(THREE))),
        title: Some("New title".into()),
        words: Some(mine("New text")),
        kind: Some(TaskKind::Chore),
        state: Some(ItemState::Backlog),
        priority: Some(Setting::To("Now".into())),
        parent: Some(Setting::To(TWO)),
        add_labels: vec!["Small".into(), "free".into()],
        add_blocked_by: vec![ONE, TWO],
        place: Some((Side::Above, ONE)),
        ..edit(THREE)
    };
    host.edit(all).unwrap();
    let changed = host.item(THREE);
    assert_eq!(
        (changed.title.as_str(), changed.text.text.as_str()),
        ("New title", "New text")
    );
    assert_eq!(
        changed.kind,
        ItemKind::Task {
            kind: Some(TaskKind::Chore)
        }
    );
    assert_eq!(
        (changed.state.state(), changed.priority.unwrap().0),
        (ItemState::Backlog, 1)
    );
    assert_eq!((changed.parent, changed.labels.len()), (Some(host.item(TWO).id), 2));
    let order: Vec<u32> = host
        .own(0)
        .items()
        .unwrap()
        .iter()
        .map(|own| own.item.number.0)
        .collect();
    assert_eq!(order, [3, 1, 2]);

    // In a group that allows one, the other label goes.
    host.edit(OwnEdit {
        priority: Some(Setting::Clear),
        parent: Some(Setting::Clear),
        add_labels: vec!["Large".into()],
        remove_labels: vec!["free".into()],
        remove_blocked_by: vec!["p1".into()],
        ..edit(THREE)
    })
    .unwrap();
    let cleared = host.item(THREE);
    assert_eq!((cleared.priority, cleared.parent), (None, None));
    assert_eq!(cleared.labels, ["Large"]);
    assert_eq!(host.blockers(THREE).len(), 1);
    assert_eq!((cleared.title, cleared.text), (changed.title, changed.text));

    assert_eq!(host.edit(edit(THREE)), Err(OwnWorkRefusal::NothingToChange));
}

#[test]
fn words_replace_only_the_ones_that_were_read() {
    let host = host_with(plain_rules);
    let read = item_version(&host.item(TWO));
    let title = |version: Option<&str>, title: &str| {
        host.edit(OwnEdit {
            version: version.map(str::to_string),
            title: Some(title.into()),
            ..edit(TWO)
        })
    };
    assert_eq!(title(None, "A"), Err(OwnWorkRefusal::NoVersion));
    title(Some(&read), "A").unwrap();
    let Err(OwnWorkRefusal::Outdated { now, version, .. }) = title(Some(&read), "B") else {
        panic!("an old version was taken");
    };
    assert!(now.starts_with("A\n") && now.contains("ours text"), "{now}");
    title(Some(&version), "B").unwrap();
    assert_eq!(host.item(TWO).title, "B");
    // Another change gives no version: the user may have written something since, which the agent hasn't read.
    let users = ItemChange::Text {
        edit: Edit {
            from: host.item(TWO).text.text,
            to: "The user's.".into(),
        },
        revision: Revision::UserEdit,
    };
    let read = item_version(&host.item(TWO));
    host.change(0, host.item(TWO).id, users);
    let other = host.edit(OwnEdit {
        priority: Some(Setting::To("High".into())),
        ..edit(TWO)
    });
    let version = None;
    assert_eq!(other, Ok(OwnChanged::Item { item: TWO, version }));
    assert!(
        matches!(title(Some(&read), "C"), Err(OwnWorkRefusal::Outdated { now, .. }) if now.contains("The user's."))
    );
    // A version is of title and text apart.
    assert_ne!(version_of(&["ab", "c"]), version_of(&["a", "bc"]));

    let comment = |version: &str, words: Words| {
        host.ask(OwnChange::EditComment {
            item: TWO,
            comment: 1,
            version: version.into(),
            words,
        })
    };
    let added = host.ask(OwnChange::Comment {
        item: TWO,
        words: mine("One"),
    });
    let Ok(OwnChanged::Comment {
        comment: 1, version, ..
    }) = added
    else {
        panic!("{added:?}");
    };
    comment(&version, mine("Two")).unwrap();
    assert!(matches!(comment(&version, mine("Three")), Err(OwnWorkRefusal::Outdated { now, .. }) if now == "Two"));
    assert_eq!(
        host.own(0).comment(TWO, 1).unwrap().author,
        CommentAuthor::Agent(with())
    );
}

#[test]
fn whose_words_they_are_is_kept_and_the_users_are_never_replaced() {
    let host = host_with(plain_rules);
    let said = host.own(0).comment(ONE, 1).unwrap();
    for words in [mine("No."), theirs("No.")] {
        let replaced = host.ask(OwnChange::EditComment {
            item: ONE,
            comment: 1,
            version: comment_version(&said),
            words,
        });
        let refusal = ItemRefusal::UsersComment;
        assert_eq!(replaced, Err(OwnWorkRefusal::Rule { refusal }));
    }
    host.ask(OwnChange::Comment {
        item: ONE,
        words: theirs("Go on."),
    })
    .unwrap();
    assert_eq!(host.own(0).comment(ONE, 2).unwrap().author, CommentAuthor::User);
    for (words, mark) in [(mine("Mine"), Some(with())), (theirs("Theirs"), None)] {
        host.edit(OwnEdit {
            version: Some(item_version(&host.item(ONE))),
            words: Some(words),
            ..edit(ONE)
        })
        .unwrap();
        assert_eq!(host.item(ONE).text.written_with, mark);
    }
}

#[test]
fn what_only_the_user_decides_needs_their_word() {
    let host = host_with(github_rules);
    let rule = |refusal| Err(OwnWorkRefusal::Rule { refusal });
    // P-1 was worked on, and nothing of it merged.
    let finish = |on_users_word| {
        host.edit(OwnEdit {
            state: Some(ItemState::Done),
            on_users_word,
            ..edit(ONE)
        })
    };
    assert_eq!(finish(false), rule(ItemRefusal::NothingMerged));
    // With a subtask, it can be complete without a merge of its own, and an agent can say so.
    host.edit(OwnEdit {
        parent: Some(Setting::To(ONE)),
        ..edit(THREE)
    })
    .unwrap();
    finish(false).unwrap();
    assert_eq!(host.history(ONE).by, Mover::Agent);
    host.edit(OwnEdit {
        parent: Some(Setting::Clear),
        ..edit(THREE)
    })
    .unwrap();
    host.change(
        0,
        host.item(ONE).id,
        ItemChange::State {
            to: ItemState::Todo,
            by: Mover::User,
        },
    );
    finish(true).unwrap();
    let done = host.history(ONE);
    assert_eq!((done.became, done.by), (ItemState::Done, Mover::User));

    host.block(host.item(TWO).id, host.item(THREE).id);
    let waive = |on_users_word| {
        host.ask(OwnChange::Waive {
            item: TWO,
            on_users_word,
        })
    };
    assert_eq!(waive(false), rule(ItemRefusal::OnlyUserWaives));
    assert_eq!(host.blockers(TWO)[0].hold, Hold::Waits);
    waive(true).unwrap();
    assert_eq!(host.blockers(TWO)[0].hold, Hold::Waived);

    let refused = |name: &str| Err(OwnWorkRefusal::UsersLabel { name: name.into() });
    let gate = |add: &[&str], remove: &[&str], on_users_word| {
        host.edit(OwnEdit {
            add_labels: add.iter().map(|name| name.to_string()).collect(),
            remove_labels: remove.iter().map(|name| name.to_string()).collect(),
            on_users_word,
            ..edit(TWO)
        })
    };
    assert_eq!(gate(&["Small", "gate: plan "], &[], false), refused("gate: plan "));
    assert_eq!(host.item(TWO).labels, [""; 0]);
    gate(&["Gate: Plan"], &[], true).unwrap();
    assert_eq!(gate(&[], &["GATE: PLAN"], false), refused("GATE: PLAN"));
    assert_eq!(host.item(TWO).labels, ["Gate: Plan"]);
    gate(&[], &["Gate: Plan"], true).unwrap();
    assert_eq!(host.item(TWO).labels, [""; 0]);
    let create = |on_users_word| {
        host.ask(OwnChange::Create(NewOwnItem {
            labels: vec!["Gate: Plan".into()],
            on_users_word,
            ..new("Asks")
        }))
    };
    assert_eq!(create(false), refused("Gate: Plan"));
    create(true).unwrap();
}

#[test]
fn a_priority_goes_by_its_name_whatever_it_is() {
    let host = host_with(with_odd_priorities);
    let set = |priority| {
        host.edit(OwnEdit {
            priority: Some(priority),
            ..edit(ONE)
        })
    };
    set(Setting::To("none".into())).unwrap();
    assert_eq!(host.item(ONE).priority.unwrap().0, 2);
    host.edit(OwnEdit {
        kind: Some(TaskKind::Audit),
        ..edit(ONE)
    })
    .unwrap();
    assert_eq!(host.item(ONE).priority.unwrap().0, 2, "left out, it stays");
    for (name, place) in [("Later ", 3), ("later", 3), ("NOW", 1)] {
        set(Setting::To(name.into())).unwrap();
        assert_eq!(host.item(ONE).priority.unwrap().0, place, "{name:?}");
    }
    set(Setting::Clear).unwrap();
    assert_eq!(host.item(ONE).priority, None);
    let Err(unknown) = set(Setting::To("Urgent".into())) else {
        panic!("a Priority this project doesn't have was taken");
    };
    assert!(unknown.to_string().contains("Now, none"), "{unknown}");
}

/// The other project has a P-4, we don't.
fn with_a_fourth(rules: fn(&std::path::Path) -> ItemRules) -> Host {
    let host = host_with(rules);
    let fourth = host.own(1).create(new("theirs 4"), &host.projects[1].1, &with(), 2);
    assert!(matches!(
        fourth,
        Ok(OwnChanged::Item {
            item: ItemNumber(4),
            ..
        })
    ));
    host
}

#[test]
fn another_projects_item_is_refused_wherever_it_stands_and_nothing_changes() {
    let host = with_a_fourth(plain_rules);
    let before = host.all();
    for item in [ItemNumber(4), ItemNumber(999)] {
        let unknown = Err(OwnWorkRefusal::UnknownItem { item });
        let done = Some(ItemState::Canceled);
        // Each in a call whose other parts could be done.
        let edits = [
            OwnEdit {
                state: done,
                ..edit(item)
            },
            OwnEdit {
                state: done,
                parent: Some(Setting::To(item)),
                ..edit(THREE)
            },
            OwnEdit {
                state: done,
                add_blocked_by: vec![ONE, item],
                ..edit(THREE)
            },
            OwnEdit {
                state: done,
                place: Some((Side::Above, item)),
                ..edit(THREE)
            },
            OwnEdit {
                state: done,
                place: Some((Side::Below, item)),
                ..edit(THREE)
            },
        ];
        for edit in edits {
            assert_eq!(host.edit(edit.clone()), unknown, "{edit:?}");
        }
        let words = || mine("x");
        for change in [
            OwnChange::Comment { item, words: words() },
            OwnChange::EditComment {
                item,
                comment: 1,
                version: String::new(),
                words: words(),
            },
            OwnChange::Waive {
                item,
                on_users_word: true,
            },
            OwnChange::Create(NewOwnItem {
                parent: Some(item),
                ..new("A")
            }),
            OwnChange::Create(NewOwnItem {
                blocked_by: vec![ONE, item],
                ..new("A")
            }),
        ] {
            assert_eq!(host.ask(change.clone()), unknown, "{change:?}");
        }
        for attempt in [None, Some(1)] {
            let found = host.own(0).live_attempt(item, attempt).map(drop);
            assert_eq!(found, Err(OwnWorkRefusal::UnknownItem { item }));
        }
    }
    assert_eq!(host.all(), before);
}

#[test]
fn a_call_is_applied_whole_or_not_at_all() {
    let host = host_with(github_rules);
    let before = host.all();
    // The last thing each does is refused.
    let refused = [
        OwnEdit {
            version: Some(item_version(&host.item(ONE))),
            title: Some("New".into()),
            add_blocked_by: vec![TWO],
            add_labels: vec!["Small".into()],
            state: Some(ItemState::Todo),
            ..edit(ONE)
        },
        OwnEdit {
            kind: Some(TaskKind::Chore),
            add_labels: vec!["Small".into(), "Kind: chore".into()],
            ..edit(TWO)
        },
        // Only one of them can be meant.
        OwnEdit {
            priority: Some(Setting::To("Now".into())),
            add_labels: vec!["Small".into(), "Large".into()],
            ..edit(TWO)
        },
    ];
    for edit in refused {
        assert!(matches!(host.edit(edit), Err(OwnWorkRefusal::Rule { .. })));
    }
    let itself = host.ask(OwnChange::Create(NewOwnItem {
        labels: vec!["Small".into(), "Large".into()],
        ..new("A")
    }));
    assert!(matches!(itself, Err(OwnWorkRefusal::Rule { .. })));
    assert_eq!(host.all(), before);
}

#[test]
fn a_blocker_goes_by_the_name_reading_gave_it() {
    let host = host_with(plain_rules);
    let yes = Yes {
        proposal: Proposal::for_tests(TrackerPlace::github("acme/app")),
        exchange: Exchange::NARROWEST,
    };
    let issue = |number: u32| TrackerItemId::parse(&format!("github:acme/app#{number}")).unwrap();
    let (ours, other) = (host.items[0][0].id, host.items[1][1].id);
    {
        let state = lock(&host.state);
        for number in [4, 5] {
            state.know_issue_for_tests(&issue(number).to_string(), &format!("#{number}"), "An issue");
        }
        let here = state.connect_tracker(host.projects[0].0, &yes, 1).unwrap();
        let there = state.connect_tracker(host.projects[1].0, &yes, 1).unwrap();
        state.link_item(other, &issue(4), there, Standing::Open, 2).unwrap();
        let add = BlockerChange::Add(NewBlocker::Issue {
            issue: issue(5),
            through: here,
            standing: Standing::Open,
            at: 2,
        });
        state.change_item_blockers(ours, add, Mover::User, 2).unwrap();
    }
    host.block(ours, other);
    let remove = |name: &str| {
        host.edit(OwnEdit {
            remove_blocked_by: vec![name.into()],
            ..edit(ONE)
        })
    };
    for name in [
        "github:acme/app#4",
        "github:acme/app#9",
        "P-2",
        "P-99",
        "another_project",
        "",
    ] {
        let unknown = OwnWorkRefusal::UnknownBlocker {
            item: ONE,
            blocker: name.into(),
        };
        assert_eq!(remove(name), Err(unknown));
    }
    assert_eq!(host.blockers(ONE).len(), 2);
    remove("github:acme/app#5").unwrap();
    assert_eq!(host.blockers(ONE).len(), 1);
}

#[test]
fn work_under_way_is_found_without_its_number_when_theres_one() {
    let host = host_with(plain_rules);
    let found = |item, attempt| host.own(0).live_attempt(item, attempt).map(|its| its.number);
    assert_eq!(found(ONE, None), Ok(1));
    assert_eq!(found(ONE, Some(1)), Ok(1));
    let none = OwnWorkRefusal::UnknownAttempt { item: ONE, attempt: 2 };
    assert_eq!(found(ONE, Some(2)), Err(none));
    assert_eq!(found(TWO, None), Err(OwnWorkRefusal::NotStarted { item: TWO }));
    let id = host.item(ONE).id;
    let second = lock(&host.state).start_attempt(id, AttemptBranches::Unnamed, Mover::User, 3);
    assert_eq!(second.unwrap().number, 2);
    let which = OwnWorkRefusal::WhichAttempt {
        item: ONE,
        attempts: vec![1, 2],
    };
    assert_eq!(found(ONE, None), Err(which));
    assert_eq!(found(ONE, Some(2)), Ok(2));
}
