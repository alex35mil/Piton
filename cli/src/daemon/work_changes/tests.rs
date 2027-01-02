//! Each change an app can ask for, as it comes over the connection, applied to a real database: what it does, and that the
//! same one sent again does nothing more. How documents and the daemon's own part go together is `tests/e2e/view.mjs`'s.

use serde_json::{Value, json};

use super::*;
use crate::{
    project::{identity::FolderId, place::CheckoutPlace},
    state::DocumentError,
    work::{AttemptBranches, Comment, Hold, WrittenWith, plain_rules},
};

struct Db {
    dir: tempfile::TempDir,
    state: State,
    project: ProjectId,
    rules: ItemRules,
    sent: std::cell::Cell<u32>,
}

fn db() -> Db {
    let dir = tempfile::tempdir().unwrap();
    let state = State::open(&dir.path().join("piton.db")).unwrap();
    let source = CheckoutPlace::at(dir.path()).unwrap().source().to_path_buf();
    Db {
        project: state.project_at(&source).unwrap().unwrap().id,
        rules: plain_rules(&source),
        sent: Default::default(),
        state,
        dir,
    }
}

fn read(change: Value) -> WorkChange {
    serde_json::from_value(change).unwrap()
}

impl Db {
    fn send(&self, key: &str, change: Value) -> Result<ItemId, ItemError> {
        let change = read(change);
        let key = ChangeKey::parse(key).unwrap();
        self.state
            .once(&key, 50, || apply(&self.state, change, &self.rules, 50))
    }

    /// Sends `change` twice under one key, with what `between` does before the second, which is after a restart: it only knows
    /// what the database has.
    fn twice(&self, change: Value, between: impl FnOnce()) -> ItemId {
        self.sent.set(self.sent.get() + 1);
        let key = format!("change-{}", self.sent.get());
        let item = self.send(&key, change.clone()).unwrap();
        between();
        let restarted = State::open(&self.dir.path().join("piton.db")).unwrap();
        let (change, key) = (read(change), ChangeKey::parse(&key).unwrap());
        let again = restarted.once(&key, 51, || apply(&restarted, change, &self.rules, 51));
        assert_eq!(again.unwrap(), item);
        item
    }

    fn add(&self, title: &str) -> ItemId {
        let add =
            json!({"type": "add", "project": self.project, "kind": {"type": "task"}, "title": title, "state": "todo"});
        self.twice(add, || {})
    }

    fn item(&self, item: ItemId) -> crate::work::Item {
        self.state.item(item).unwrap().unwrap()
    }

    fn comments(&self, item: ItemId) -> Vec<Comment> {
        self.state.item_comments(item).unwrap()
    }
}

#[test]
fn every_change_sent_twice_is_applied_once() {
    let db = db();
    let (first, second) = (db.add("First"), db.add("Second"));
    assert_eq!(
        db.state.project_items(db.project).unwrap().len(),
        2,
        "each was added once"
    );
    let epic = db.twice(
        json!({"type": "add", "project": db.project, "kind": {"type": "epic"}, "title": "Epic", "text": "All of it",
            "state": "backlog", "priority": 2, "labels": ["big"]}),
        || {},
    );
    let added = db.item(epic);
    assert_eq!((added.kind, added.text.text.as_str()), (ItemKind::Epic, "All of it"));
    assert_eq!((added.priority.unwrap().0, added.labels), (2, vec!["big".to_string()]));

    // Another device's change in between stays.
    let by_other = |change: ItemChange| db.state.change_item(first, change, &db.rules, 51).map(drop).unwrap();
    db.twice(json!({"type": "state", "item": first, "to": "done"}), || {
        by_other(ItemChange::State {
            to: ItemState::Todo,
            by: Mover::User,
        })
    });
    assert_eq!(db.item(first).state.state(), ItemState::Todo);
    db.twice(json!({"type": "priority", "item": first, "place": 1}), || {
        by_other(ItemChange::Priority(None))
    });
    assert_eq!(db.item(first).priority, None);
    db.twice(json!({"type": "parent", "item": first, "parent": epic}), || {
        by_other(ItemChange::Parent(None))
    });
    assert_eq!(db.item(first).parent, None);
    db.twice(json!({"type": "add_label", "item": first, "label": "free"}), || {
        by_other(ItemChange::RemoveLabel("free".into()))
    });
    assert_eq!(db.item(first).labels, [""; 0]);
    db.twice(json!({"type": "remove_label", "item": first, "label": "free"}), || {
        by_other(ItemChange::AddLabel("free".into()))
    });
    assert_eq!(db.item(first).labels, ["free"]);
    db.twice(json!({"type": "kind", "item": first, "work": "bugfix"}), || {
        by_other(ItemChange::TaskKind(TaskKind::Chore))
    });
    assert_eq!(
        db.item(first).kind,
        ItemKind::Task {
            kind: Some(TaskKind::Chore)
        }
    );
    db.twice(
        json!({"type": "title", "item": first, "from": "First", "to": "One"}),
        || {
            let edit = Edit {
                from: "One".into(),
                to: "First".into(),
            };
            by_other(ItemChange::Title(edit))
        },
    );
    assert_eq!(
        db.item(first).title,
        "First",
        "the words it was written from are back, and it isn't applied to them"
    );
    db.twice(json!({"type": "text", "item": first, "from": "", "to": "mine"}), || {
        let edit = Edit {
            from: "mine".into(),
            to: String::new(),
        };
        let revision = Revision::UserEdit;
        by_other(ItemChange::Text { edit, revision })
    });
    assert_eq!(db.item(first).text.text, "", "emptied since, it stays so");
    db.twice(
        json!({"type": "place", "item": second, "side": "above", "other": first}),
        || by_other(ItemChange::Move(Beside::Above(second))),
    );
    assert!(db.item(first).rank < db.item(second).rank);

    db.twice(json!({"type": "comment", "item": first, "text": "Hi"}), || {});
    let [comment] = &db.comments(first)[..] else {
        panic!("one comment")
    };
    let edit = json!({"type": "edit_comment", "comment": comment.id, "from": "Hi", "to": "Hi there"});
    let back = || {
        let edit = Edit {
            from: "Hi there".into(),
            to: "Hi".into(),
        };
        let edited = db
            .state
            .edit_item_comment(comment.id, edit, Revision::UserEdit, &db.rules, 51);
        assert_eq!(edited.unwrap().text, "Hi");
    };
    assert_eq!(db.twice(edit, back), first);
    assert_eq!(db.comments(first)[0].text, "Hi", "changed back since, it stays so");

    let holds = || {
        let blockers = db.state.item_blockers(first).unwrap();
        blockers.into_iter().map(|blocker| blocker.hold).collect::<Vec<_>>()
    };
    let blocked = |change| drop(db.state.change_item_blockers(first, change, Mover::User, 51).unwrap());
    let removed = || {
        blocked(BlockerChange::Remove {
            blocker: BlockedBy::Item(second),
            by_attempt: None,
        })
    };
    let added = || blocked(BlockerChange::Add(NewBlocker::Item(second)));
    db.twice(json!({"type": "block", "item": first, "by": second}), removed);
    assert_eq!(holds(), [], "removed since, it stays so");
    added();
    let item = db.twice(json!({"type": "waive", "item": first}), || {
        assert_eq!(holds(), [Hold::Waived]);
        removed();
        added();
    });
    assert_eq!(
        (item, holds()),
        (first, vec![Hold::Waits]),
        "added again since, it blocks"
    );
    db.twice(
        json!({"type": "unblock", "item": first, "by": {"item": second}}),
        || {
            assert_eq!(holds(), []);
            added();
        },
    );
    assert_eq!(holds(), [Hold::Waits], "added again since, it stays");
}

/// What PitonKit sends, which its own tests compare with the same file: one line for each kind of change.
#[test]
fn every_change_of_the_apps_is_read() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../apps/packages/PitonKit/Tests/Fixtures/work-changes.jsonl"
    );
    let lines = std::fs::read_to_string(path).unwrap();
    let kinds: std::collections::BTreeSet<_> = lines
        .lines()
        .map(|line| std::mem::discriminant(&read(serde_json::from_str(line).unwrap())))
        .map(|kind| format!("{kind:?}"))
        .collect();
    assert_eq!(kinds.len(), 17, "one of each kind");
}

#[test]
fn two_edits_of_a_text_go_together_and_a_clash_has_both() {
    let db = db();
    let item = db.add("A");
    let text = |from: &str, to: &str| json!({"type": "text", "item": item, "from": from, "to": to});
    let base = "one\n\ntwo\n\nthree";
    db.send("change-a1", text("", base)).unwrap();
    db.send("change-a2", text(base, "ONE\n\ntwo\n\nthree")).unwrap();
    // Made offline from the same text.
    db.send("change-b1", text(base, "one\n\ntwo\n\nTHREE")).unwrap();
    assert_eq!(db.item(item).text.text, "ONE\n\ntwo\n\nTHREE");

    let clash = WorkChangeError::from(db.send("change-b2", text(base, "eins\n\ntwo\n\nthree")).unwrap_err());
    assert_eq!(
        serde_json::to_value(clash.refusal()).unwrap(),
        json!({"code": "changed", "now": "ONE\n\ntwo\n\nTHREE", "yours": "eins\n\ntwo\n\nthree"})
    );
    assert_eq!(db.item(item).text.text, "ONE\n\ntwo\n\nTHREE");

    // A title is one line: nothing to put together.
    let title = |from: &str| json!({"type": "title", "item": item, "from": from, "to": "B"});
    let refused = WorkChangeError::from(db.send("change-c1", title("Z")).unwrap_err());
    assert_eq!(refused.refusal(), ChangeRefusal::Changed { now: "A", yours: "B" });
    let other = WorkChangeError::from(db.send("change-c2", json!({"type": "waive", "item": 99})).unwrap_err());
    assert_eq!(serde_json::to_value(other.refusal()).unwrap(), json!({"code": "other"}));
}

/// A corrected word leaves an agent's mark; what's written anew is the user's.
#[test]
fn an_edit_stays_an_agents_text_and_a_rewrite_doesnt() {
    let db = db();
    let with = WrittenWith {
        harness: "Pi".into(),
        model: "a/one".into(),
    };
    for (anew, mark) in [(false, Some(with.clone())), (true, None)] {
        let item = db.add("A");
        let edit = Edit {
            from: String::new(),
            to: "Fix teh login".into(),
        };
        let revision = Revision::Agent(with.clone());
        let change = ItemChange::Text { edit, revision };
        db.state.change_item(item, change, &db.rules, 40).unwrap();
        let author = CommentAuthor::Agent(with.clone());
        let said = db.state.add_item_comment(item, author, "Doen", &db.rules, 40).unwrap();
        let key = |what: &str| format!("{what}-{anew}-key");
        let text = json!({"type": "text", "item": item, "from": "Fix teh login", "to": "Fix the login", "anew": anew});
        db.send(&key("text"), text).unwrap();
        let comment = json!({"type": "edit_comment", "comment": said.id, "from": "Doen", "to": "Done", "anew": anew});
        db.send(&key("comment"), comment).unwrap();
        assert_eq!(db.item(item).text.written_with, mark);
        let author = match &mark {
            Some(with) => CommentAuthor::Agent(with.clone()),
            None => CommentAuthor::User,
        };
        assert_eq!(db.comments(item)[0].author, author);
    }
}

/// Written anew while an agent added something that fits: its words are in there, so its mark stays.
#[test]
fn a_rewrite_that_takes_in_an_agents_words_keeps_its_mark() {
    let db = db();
    let with = WrittenWith {
        harness: "Pi".into(),
        model: "a/one".into(),
    };
    let base = "one\n\ntwo\n\nthree";
    let agents = "one\n\ntwo\n\nthree\n\nby an agent";
    let item = db.add("A");
    let by_agent = |from: &str, to: &str| {
        let (from, to) = (from.to_string(), to.to_string());
        (Edit { from, to }, Revision::Agent(with.clone()))
    };
    let (edit, revision) = by_agent("", base);
    db.state
        .change_item(item, ItemChange::Text { edit, revision }, &db.rules, 40)
        .unwrap();
    let author = CommentAuthor::Agent(with.clone());
    let said = db
        .state
        .add_item_comment(item, author.clone(), base, &db.rules, 40)
        .unwrap()
        .id;
    let (edit, revision) = by_agent(base, agents);
    db.state
        .change_item(item, ItemChange::Text { edit, revision }, &db.rules, 41)
        .unwrap();
    let (edit, revision) = by_agent(base, agents);
    db.state.edit_item_comment(said, edit, revision, &db.rules, 41).unwrap();
    let words = |kind: &str, of: &str, id: u64| json!({"type": kind, of: id, "from": base, "to": "ONE\n\ntwo\n\nthree", "anew": true});
    db.send("change-r1", words("text", "item", item.0)).unwrap();
    db.send("change-r2", words("edit_comment", "comment", said.0)).unwrap();
    let both = "ONE\n\ntwo\n\nthree\n\nby an agent";
    let text = db.item(item).text;
    assert_eq!((text.text.as_str(), text.written_with), (both, Some(with)));
    let comment = &db.comments(item)[0];
    assert_eq!((comment.text.as_str(), &comment.author), (both, &author));
}

#[test]
fn a_documents_clash_sent_again_is_one_clash_and_an_outdated_choice_keeps_no_key() {
    let db = db();
    let item = db.add("A");
    let attempt = db
        .state
        .start_attempt(item, AttemptBranches::Unnamed, Mover::Agent, 41)
        .unwrap()
        .id;
    let folder: FolderId = db.state.attempt_source(attempt).unwrap().unwrap();
    let plan = WorkPath::parse("plan.md").unwrap();
    db.state.take_in_document(attempt, folder, &plan, "one", 42).unwrap();
    db.state.take_in_document(attempt, folder, &plan, "two", 43).unwrap();
    let key = |text: &str| ChangeKey::parse(text).unwrap();
    let restarted = || State::open(&db.dir.path().join("piton.db")).unwrap();
    let edit = |state: &State| {
        let edited = state.once(&key("document-1"), 44, || {
            let edit = ("mine", &Writer::User);
            state.edit_document(attempt, folder, &plan, Some(1), edit, 44)?;
            Ok::<_, DocumentError>(item)
        });
        assert_eq!(edited.unwrap(), item);
    };
    let document = || db.state.documents(attempt, folder).unwrap().remove(0);
    let revisions = || db.state.document_revisions(document().id).unwrap().len();
    edit(&db.state);
    assert_eq!(revisions(), 3);
    // The agent goes on, and the edit comes again after a restart.
    db.state
        .take_in_document(attempt, folder, &plan, "two, later", 44)
        .unwrap();
    let (later, kept) = (document(), revisions());
    edit(&restarted());
    assert_eq!((document(), revisions()), (later, kept));
    let [conflict] = &document().conflicts[..] else {
        panic!("one conflict")
    };
    let seen = SeenConflict {
        id: conflict.id,
        shown: 1,
        theirs: conflict.theirs,
    };
    let before = document();
    let settle = |state: &State, seen| {
        state.once(&key("document-2"), 45, || {
            state.settle_document(seen, ("mine", &Writer::User), 45)?;
            Ok::<_, DocumentError>(item)
        })
    };
    assert!(settle(&db.state, seen).is_err(), "the user saw an older version");
    assert_eq!(document(), before);
    assert_eq!(db.state.applied(&key("document-2")).unwrap(), None);
    let seen = SeenConflict {
        shown: before.shown,
        ..seen
    };
    settle(&db.state, seen).unwrap();
    assert_eq!(document().conflicts, []);
    // Another device's edit of what was chosen stays when the choice comes again.
    let other = ("mine and more", &Writer::User);
    let shown = document().shown;
    db.state
        .edit_document(attempt, folder, &plan, Some(shown), other, 46)
        .unwrap();
    let (later, kept) = (document(), revisions());
    assert_eq!(settle(&restarted(), seen).unwrap(), item);
    assert_eq!((document(), revisions()), (later.clone(), kept));
    let text = db.state.document_text(later.id, later.shown).unwrap();
    assert_eq!(text.as_deref(), Some("mine and more"));
}

#[test]
fn a_change_names_its_project() {
    let db = db();
    let item = db.add("A");
    let said = db.twice(json!({"type": "comment", "item": item, "text": "Hi"}), || {});
    let comment = db.comments(said)[0].id;
    let attempt = db
        .state
        .start_attempt(item, AttemptBranches::Unnamed, Mover::Agent, 41)
        .unwrap()
        .id;
    let seen = json!({"id": 1, "shown": 1, "theirs": 2});
    for change in [
        json!({"type": "waive", "item": item}),
        json!({"type": "edit_comment", "comment": comment, "from": "Hi", "to": "Ho"}),
        json!({"type": "edit_document", "attempt": attempt, "path": "plan.md", "base": null, "text": "x"}),
        json!({"type": "settle_document", "attempt": attempt, "seen": seen, "text": "x"}),
    ] {
        assert_eq!(read(change.clone()).project(&db.state).unwrap(), db.project, "{change}");
    }
    for change in [
        json!({"type": "waive", "item": 99}),
        json!({"type": "edit_document", "attempt": 99, "path": "plan.md", "base": null, "text": "x"}),
    ] {
        assert!(read(change).project(&db.state).is_err());
    }
    // A review comes with a pull request, not from an app.
    let review = json!({"type": "add", "project": 1, "kind": {"type": "review"}, "title": "A", "state": "todo"});
    assert!(serde_json::from_value::<WorkChange>(review).is_err());
}
