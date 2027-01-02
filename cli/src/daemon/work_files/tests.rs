//! Saving work folders with real files, real Git, and a real database: passes over a folder that an agent changes, edits from the
//! app beside it, folders that go and come back, and the real watcher with writers in processes of their own.

use std::{
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use super::{saving::*, watching, *};
use crate::{
    config::Paths,
    launch::Env,
    project::{
        SHARED_PATH,
        place::{CheckoutPlace, tests::Disk},
        private_files::tests::Meanwhile,
    },
    session::now_ms,
    work::{AttemptBranches, AttemptChange, ItemKind, ItemState, Mover, NewItem, Writer, plain_rules},
    work_files::{FoundIn, Limits, RevisionBy},
};

pub(super) struct Fixture {
    pub disk: Disk,
    pub source: PathBuf,
    pub state: Arc<Mutex<State>>,
    pub saver: Saver,
    pub site: Site,
}

fn open_state(disk: &Disk) -> Arc<Mutex<State>> {
    Arc::new(Mutex::new(State::open(&disk.root.join("state/piton.db")).unwrap()))
}

impl Fixture {
    /// A project with an item that's worked on, and its folder.
    pub fn new() -> Self {
        let f = Self::without_rule();
        std::fs::write(f.source.join(".gitignore"), "/.piton/.local\n").unwrap();
        f.open();
        f
    }

    /// The same as setup never ran there, and nothing is in the folder's place.
    fn without_rule() -> Self {
        let disk = Disk::new();
        let source = disk.repository("app");
        std::fs::create_dir_all(disk.root.join("state")).unwrap();
        std::fs::create_dir(disk.root.join("config")).unwrap();
        let state = open_state(&disk);
        let place = CheckoutPlace::kept_source(&source).unwrap();
        let attempt = {
            let state = lock(&state);
            let project = state.project_at(&source).unwrap().unwrap().id;
            let new = NewItem {
                project,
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
            let item = state.add_item(new, &plain_rules(&source), 1).unwrap();
            state
                .start_attempt(item.id, AttemptBranches::Unnamed, Mover::User, 1)
                .unwrap()
        };
        let site = Self::site_of(&state, &place, attempt.id);
        Self {
            saver: Saver::new(state.clone(), Contents::new(&disk.root.join("state"))),
            disk,
            source,
            state,
            site,
        }
    }

    fn site_of(state: &Arc<Mutex<State>>, place: &CheckoutPlace, attempt: AttemptId) -> Site {
        let state = lock(state);
        Site {
            attempt,
            folder: state.attempt_folder(attempt).unwrap().unwrap().1,
            source: place.clone(),
            source_id: state.attempt_source(attempt).unwrap().unwrap(),
            project: state.attempt_folder(attempt).unwrap().unwrap().0,
        }
    }

    /// Another attempt at the same item, once the first ended.
    pub fn second_attempt(&self) -> Site {
        let attempt = {
            let state = lock(&self.state);
            let first = state.attempt(self.site.attempt).unwrap().unwrap();
            state
                .change_attempt(first.id, AttemptChange::Drop, Mover::User, 2)
                .unwrap();
            state
                .start_attempt(first.item, AttemptBranches::Unnamed, Mover::User, 3)
                .unwrap()
        };
        Self::site_of(&self.state, &self.site.source, attempt.id)
    }

    /// The daemon stops and another one starts.
    fn restarted(self) -> Self {
        let Self {
            disk,
            source,
            state,
            saver,
            site,
        } = self;
        drop((saver, state));
        let state = open_state(&disk);
        Self {
            saver: Saver::new(state.clone(), Contents::new(&disk.root.join("state"))),
            disk,
            source,
            state,
            site,
        }
    }

    pub fn paths(&self) -> Paths {
        Paths {
            home: self.disk.root.clone(),
            global: self.disk.root.join("config"),
        }
    }

    fn folder(&self) -> PathBuf {
        self.source.join(SHARED_PATH).join("work/P-1")
    }

    fn open(&self) -> Vec<RuleAdded> {
        let place = self.site.source.clone();
        self.saver
            .open(&self.site, &place, &self.paths(), &Env::default())
            .unwrap()
            .1
    }

    /// Passes until the folder is as it was saved.
    pub fn save(&self) {
        self.save_site(&self.site);
    }

    fn save_site(&self, site: &Site) {
        for _ in 0..50 {
            match self.saver.save(site, &self.paths(), &Env::default()) {
                Next::AtAChange => return,
                Next::Soon => std::thread::sleep(Duration::from_millis(10)),
                Next::Later => panic!("{:?}", self.saver.problems(site.attempt)),
            }
        }
        panic!("it never settled");
    }

    pub fn write(&self, name: &str, content: impl AsRef<[u8]>) {
        let path = self.folder().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    pub fn file(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.folder().join(name)).ok()
    }

    pub fn documents(&self) -> Vec<Document> {
        self.documents_of(&self.site)
    }

    fn documents_of(&self, site: &Site) -> Vec<Document> {
        lock(&self.state).documents(site.attempt, site.source_id).unwrap()
    }

    fn document(&self, name: &str) -> Document {
        let found = self.documents().into_iter().find(|doc| doc.path.as_str() == name);
        found.unwrap_or_else(|| panic!("no document {name}"))
    }

    fn shown(&self, name: &str) -> String {
        let doc = self.document(name);
        lock(&self.state).document_text(doc.id, doc.shown).unwrap().unwrap()
    }

    /// Every text in the document's history.
    fn history(&self, name: &str) -> Vec<String> {
        let doc = self.document(name);
        let state = lock(&self.state);
        let revisions = state.document_revisions(doc.id).unwrap();
        let text = |revision: &DocumentRevision| state.document_text(doc.id, revision.number).unwrap().unwrap();
        revisions.iter().map(text).collect()
    }

    fn edit(&self, name: &str, base: Option<RevisionNumber>, text: &str) -> Edited {
        let path = WorkPath::parse(name).unwrap();
        let edit = (text, &Writer::User);
        lock(&self.state)
            .edit_document(self.site.attempt, self.site.source_id, &path, base, edit, now_ms())
            .unwrap()
    }

    /// What the user chooses between now.
    fn seen(&self, name: &str) -> SeenConflict {
        let doc = self.document(name);
        SeenConflict {
            id: doc.conflicts[0].id,
            shown: doc.shown,
            theirs: doc.conflicts[0].theirs,
        }
    }

    fn files(&self) -> Vec<ItemFile> {
        lock(&self.state).item_files(self.site.attempt).unwrap()
    }

    pub fn problems(&self) -> Vec<(Option<String>, String)> {
        let problems = self.saver.problems(self.site.attempt);
        problems
            .into_iter()
            .map(|problem| (problem.path, problem.message))
            .collect()
    }
}

const BASE: &str = "one\n\ntwo\n\nthree\n";

#[test]
fn each_version_of_a_document_and_the_newest_of_a_file_are_kept() {
    let f = Fixture::new();
    f.write("plan.md", "first\n");
    f.write("designs/a.html", "<p>1");
    f.write("designs/shot.png", b"\x89PNG\x00\xff");
    f.write("scratch/try.md", "no");
    f.write(".plan.md.swp", "no");
    f.save();
    f.write("plan.md", "second\n");
    f.write("designs/a.html", "<p>2");
    f.save();
    f.save();
    assert_eq!(f.history("plan.md"), ["first\n", "second\n"]);
    assert_eq!(f.shown("plan.md"), "second\n");
    let names: Vec<String> = f.documents().iter().map(|doc| doc.path.to_string()).collect();
    assert_eq!(names, ["plan.md"]);
    let files = f.files();
    let names: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(names, ["designs/a.html", "designs/shot.png"]);
    assert_eq!(f.saver.read_content(&files[0].content).unwrap(), b"<p>2");
    assert_eq!(f.saver.read_content(&files[1].content).unwrap(), b"\x89PNG\x00\xff");
    // The replaced content is gone.
    assert_eq!(
        std::fs::read_dir(f.disk.root.join("state/work-files")).unwrap().count(),
        2
    );
    assert_eq!(f.problems(), []);
}

/// Two files with one content, and one of them changes.
#[test]
fn a_content_stays_while_a_file_has_it() {
    let f = Fixture::new();
    f.write("a.txt", "same");
    f.write("b.txt", "same");
    f.save();
    f.write("a.txt", "other");
    f.save();
    let contents: Vec<Vec<u8>> = f
        .files()
        .iter()
        .map(|file| f.saver.read_content(&file.content).unwrap())
        .collect();
    assert_eq!(contents, [b"other".to_vec(), b"same".to_vec()]);
}

#[test]
fn a_change_before_a_restart_or_without_a_daemon_is_saved_at_the_next_start() {
    let f = Fixture::new();
    f.write("plan.md", "first\n");
    f.save();
    f.write("plan.md", "written, and the daemon stops\n");
    let f = f.restarted();
    f.save();
    f.write("notes.md", "while it's off\n");
    f.write("plan.md", "and again\n");
    let f = f.restarted();
    f.save();
    assert_eq!(
        f.history("plan.md"),
        ["first\n", "written, and the daemon stops\n", "and again\n"]
    );
    assert_eq!(f.shown("notes.md"), "while it's off\n");
    // Nothing changed: no new revision.
    let f = f.restarted();
    f.save();
    assert_eq!(f.history("plan.md").len(), 3);
}

#[test]
fn an_edit_reaches_the_file() {
    let f = Fixture::new();
    f.write("plan.md", BASE);
    f.save();
    assert_eq!(f.edit("plan.md", Some(1), "one\n\nTWO\n\nthree\n"), Edited::Shown);
    assert_eq!(f.edit("new/notes.md", None, "mine\n"), Edited::Shown);
    f.save();
    assert_eq!(f.file("plan.md").unwrap(), "one\n\nTWO\n\nthree\n");
    assert_eq!(f.file("new/notes.md").unwrap(), "mine\n");
    f.save();
    assert_eq!(f.history("plan.md").len(), 2, "what Piton wrote isn't a change");
    assert_eq!(f.problems(), []);
}

#[test]
fn edits_of_different_lines_merge_whoever_is_saved_first() {
    let (app, agent, both) = (
        "ONE\n\ntwo\n\nthree\n",
        "one\n\ntwo\n\nTHREE\n",
        "ONE\n\ntwo\n\nTHREE\n",
    );
    // The app's is saved first.
    let f = Fixture::new();
    f.write("plan.md", BASE);
    f.save();
    f.edit("plan.md", Some(1), app);
    f.write("plan.md", agent);
    f.save();
    assert_eq!(
        (f.shown("plan.md").as_str(), f.file("plan.md").unwrap().as_str()),
        (both, both)
    );
    assert_eq!(f.history("plan.md"), [BASE, app, agent, both]);
    // The agent's is, and the app still had the one before.
    let f = Fixture::new();
    f.write("plan.md", BASE);
    f.save();
    f.write("plan.md", agent);
    f.save();
    assert_eq!(f.edit("plan.md", Some(1), app), Edited::Shown);
    f.save();
    assert_eq!(
        (f.shown("plan.md").as_str(), f.file("plan.md").unwrap().as_str()),
        (both, both)
    );
    assert_eq!(f.history("plan.md"), [BASE, agent, app, both]);
    assert!(f.document("plan.md").conflicts.is_empty());
}

/// The daemon stops after each step of taking in a file's change and writing the merge back.
#[test]
fn a_merge_that_was_not_written_back_is_not_merged_again() {
    let (app, agent, both) = (
        "ONE\n\ntwo\n\nthree\n",
        "one\n\ntwo\n\nTHREE\n",
        "ONE\n\ntwo\n\nTHREE\n",
    );
    let f = Fixture::new();
    f.write("plan.md", BASE);
    f.save();
    f.edit("plan.md", Some(1), app);
    f.write("plan.md", agent);
    // Taken in, and not written back.
    let plan = WorkPath::parse("plan.md").unwrap();
    lock(&f.state)
        .take_in_document(f.site.attempt, f.site.source_id, &plan, agent, 5)
        .unwrap();
    let f = f.restarted();
    // The agent goes on meanwhile.
    f.write("plan.md", "one\n\ntwo\n\nTHREE\n\nfour\n");
    f.save();
    let all = format!("{both}\nfour\n");
    assert_eq!(
        (f.shown("plan.md"), f.file("plan.md").unwrap()),
        (all.clone(), all.clone())
    );
    // Written back, and the state doesn't know it yet.
    f.edit("plan.md", Some(f.document("plan.md").shown), "mine\n");
    f.write("plan.md", "mine\n");
    let f = f.restarted();
    let before = f.history("plan.md").len();
    f.save();
    assert_eq!(f.history("plan.md").len(), before);
    assert!(!f.document("plan.md").owes_file());
}

#[test]
fn a_clash_keeps_both_until_the_user_chooses() {
    let (app, agent) = ("one\n\nMINE\n\nthree\n", "one\n\nTHEIRS\n\nthree\n");
    let clashing = || {
        let f = Fixture::new();
        f.write("plan.md", BASE);
        f.save();
        f.edit("plan.md", Some(1), app);
        f.write("plan.md", agent);
        f.save();
        let doc = f.document("plan.md");
        assert_eq!(f.shown("plan.md"), app, "the one that was saved first");
        assert_eq!(f.file("plan.md").unwrap(), agent, "the agent's file isn't touched");
        assert_eq!(doc.folder_conflict().unwrap().base, Some(1));
        let seen = f.seen("plan.md");
        (f, seen)
    };
    for (chosen, revisions) in [(app, 3), (agent, 3), ("one\n\nBOTH\n\nthree\n", 4)] {
        let (f, seen) = clashing();
        lock(&f.state)
            .settle_document(seen, (chosen, &Writer::User), 9)
            .unwrap();
        f.save();
        assert_eq!(
            (f.shown("plan.md").as_str(), f.file("plan.md").unwrap().as_str()),
            (chosen, chosen)
        );
        let history = f.history("plan.md");
        assert!(history.len() == revisions && history.contains(&app.into()) && history.contains(&agent.into()));
        assert!(f.document("plan.md").conflicts.is_empty());
        let again = lock(&f.state).settle_document(seen, ("x", &Writer::User), 9);
        assert!(again.is_err(), "settled once");
    }
    // The agent goes on before the user chose: each version stays in the history.
    let (f, seen) = clashing();
    let further = "one\n\nTHEIRS, further\n\nthree\n";
    f.write("plan.md", further);
    f.save();
    let doc = f.document("plan.md");
    assert_eq!((doc.conflicts.len(), doc.conflicts[0].id), (1, seen.id));
    // A choice between the earlier two would write over the newer one.
    let outdated = lock(&f.state).settle_document(seen, (agent, &Writer::User), 9);
    let current = f.seen("plan.md");
    assert_ne!(current, seen);
    assert!(
        matches!(&outdated, Err(DocumentError::Refused(DocumentRefusal::ConflictWentOn { now, .. })) if *now == current),
        "{outdated:?}"
    );
    assert_eq!(f.document("plan.md"), doc);
    let theirs = lock(&f.state).document_text(doc.id, doc.conflicts[0].theirs).unwrap();
    assert_eq!(theirs.as_deref(), Some(further));
    assert_eq!(f.shown("plan.md"), app);
    // The user edits what's shown, elsewhere: it still clashes, and the file stays.
    f.edit("plan.md", Some(doc.shown), "ONE\n\nMINE\n\nthree\n");
    f.save();
    assert_eq!(f.file("plan.md").unwrap(), further);
    // The agent takes its line back: both fit, and the question is over.
    f.write("plan.md", "one\n\ntwo\n\nthree\n\nfour\n");
    f.save();
    let both = "ONE\n\nMINE\n\nthree\n\nfour\n";
    assert_eq!(
        (f.shown("plan.md").as_str(), f.file("plan.md").unwrap().as_str()),
        (both, both)
    );
    assert!(f.document("plan.md").conflicts.is_empty());
    for kept in [BASE, app, agent, further] {
        assert!(f.history("plan.md").contains(&kept.to_string()), "{kept:?}");
    }
}

#[test]
fn an_edit_from_an_older_version_that_clashes_is_kept_beside_it() {
    let f = Fixture::new();
    f.write("plan.md", BASE);
    f.save();
    f.write("plan.md", "one\n\nagent\n\nthree\n");
    f.save();
    assert_eq!(f.edit("plan.md", Some(1), "one\n\nphone\n\nthree\n"), Edited::Clashes);
    assert_eq!(f.edit("plan.md", Some(1), "one\n\ntablet\n\nthree\n"), Edited::Clashes);
    f.save();
    let doc = f.document("plan.md");
    assert_eq!(
        doc.conflicts.iter().map(|c| c.found).collect::<Vec<_>>(),
        [FoundIn::Edit, FoundIn::Edit]
    );
    assert_eq!(f.shown("plan.md"), "one\n\nagent\n\nthree\n");
    // The agent's file goes on as usual.
    f.write("plan.md", "one\n\nagent\n\nthree\n\nfour\n");
    f.save();
    assert_eq!(f.shown("plan.md"), "one\n\nagent\n\nthree\n\nfour\n");
    assert_eq!(f.document("plan.md").conflicts.len(), 2);
    // It takes over one of the texts, and goes back on its line: neither question is left.
    f.write("plan.md", "one\n\nphone\n\nthree\n");
    f.save();
    assert_eq!(f.document("plan.md").conflicts.len(), 1);
    f.write("plan.md", "one\n\ntwo\n\nthree\n\nfour\n");
    f.save();
    let both = "one\n\ntablet\n\nthree\n\nfour\n";
    assert_eq!(
        (f.shown("plan.md").as_str(), f.file("plan.md").unwrap().as_str()),
        (both, both)
    );
    assert!(f.document("plan.md").conflicts.is_empty());
    let unknown = lock(&f.state).edit_document(
        f.site.attempt,
        f.site.source_id,
        &doc.path,
        Some(99),
        ("x", &Writer::User),
        1,
    );
    assert!(unknown.is_err());
}

#[test]
fn a_removed_file_stays_in_piton() {
    let f = Fixture::new();
    f.write("plan.md", "plan\n");
    f.write("old.md", "old\n");
    f.write("a.html", "<p>");
    f.save();
    std::fs::remove_file(f.folder().join("old.md")).unwrap();
    std::fs::remove_file(f.folder().join("a.html")).unwrap();
    f.save();
    assert!(f.document("old.md").removed_at.is_some() && f.files()[0].removed_at.is_some());
    assert!(f.document("plan.md").removed_at.is_none());
    assert_eq!(f.shown("old.md"), "old\n");
    assert_eq!(f.saver.read_content(&f.files()[0].content).unwrap(), b"<p>");
    f.save();
    assert_eq!(f.file("old.md"), None, "it isn't written again");
    // It's the same document when it's back.
    f.write("old.md", "new\n");
    f.write("a.html", "<p>");
    f.save();
    assert_eq!(f.history("old.md"), ["old\n", "new\n"]);
    assert!(f.document("old.md").removed_at.is_none() && f.files()[0].removed_at.is_none());
    // The user changed it meanwhile: it's written again.
    f.edit("old.md", Some(2), "the user's\n");
    std::fs::remove_file(f.folder().join("old.md")).unwrap();
    f.save();
    assert_eq!(f.file("old.md").unwrap(), "the user's\n");
}

/// `git clean -fdx`, which takes ignored files too, or an emptied folder.
#[test]
fn a_folder_that_is_gone_comes_back_when_it_is_opened() {
    for emptied in [false, true] {
        let f = Fixture::new();
        f.write("plan.md", "plan\n");
        f.write("designs/shot.png", b"\x89PNG\x00\xff");
        f.write("old.md", "old\n");
        f.save();
        std::fs::remove_file(f.folder().join("old.md")).unwrap();
        f.save();
        match emptied {
            true => {
                std::fs::remove_dir_all(f.folder()).unwrap();
                std::fs::create_dir(f.folder()).unwrap();
            }
            false => Disk::git(&f.source, &["clean", "-fdxq"]),
        }
        assert_eq!(f.file("plan.md"), None);
        f.save();
        assert!(
            f.document("plan.md").removed_at.is_none(),
            "nobody decided about the file"
        );
        let f = f.restarted();
        f.open();
        assert_eq!(f.file("plan.md").unwrap(), "plan\n");
        assert_eq!(
            std::fs::read(f.folder().join("designs/shot.png")).unwrap(),
            b"\x89PNG\x00\xff"
        );
        assert_eq!(f.file("old.md"), None, "a removed one doesn't");
        f.save();
        assert_eq!(f.history("plan.md"), ["plan\n"]);
    }
}

#[test]
fn a_second_attempt_has_its_own_files() {
    let f = Fixture::new();
    f.write("plan.md", "the first\n");
    f.save();
    let second = f.second_attempt();
    f.saver
        .open(&second, &second.source, &f.paths(), &Env::default())
        .unwrap();
    f.write("attempt-2/plan.md", "the second\n");
    f.save_site(&second);
    f.save();
    assert_eq!(f.documents().len(), 1);
    assert_eq!(f.shown("plan.md"), "the first\n");
    let theirs = f.documents_of(&second);
    assert_eq!(theirs.len(), 1);
    let text = lock(&f.state).document_text(theirs[0].id, theirs[0].shown).unwrap();
    assert_eq!(text.as_deref(), Some("the second\n"));
    // With the whole folder gone, opening the second one doesn't make the first's look deleted.
    std::fs::remove_dir_all(f.folder()).unwrap();
    f.saver
        .open(&second, &second.source, &f.paths(), &Env::default())
        .unwrap();
    f.save();
    assert!(f.document("plan.md").removed_at.is_none());
    assert_eq!(f.file("attempt-2/plan.md").unwrap(), "the second\n");
}

#[test]
fn what_is_not_saved_says_why() {
    let f = Fixture::new();
    f.write("plan.md", "plan\n");
    f.save();
    let large = std::fs::File::create(f.folder().join("video.mov")).unwrap();
    large.set_len(20 * 1024 * 1024 + 1).unwrap();
    f.write("latin.md", b"caf\xe9");
    std::fs::write(f.disk.root.join("login"), "secret").unwrap();
    symlink(f.disk.root.join("login"), f.folder().join("notes.md")).unwrap();
    std::fs::hard_link(f.disk.root.join("login"), f.folder().join("second.txt")).unwrap();
    nix::unistd::mkfifo(&f.folder().join("pipe"), nix::sys::stat::Mode::S_IRWXU).unwrap();
    f.save();
    // It's still said after a pass about something else.
    f.write("result.md", "saved all the same\n");
    f.save();
    let problems = f.problems();
    let about = |name: &str| {
        let found = problems.iter().find(|(path, _)| path.as_deref() == Some(name));
        found.map(|(_, message)| message.as_str()).unwrap_or_default()
    };
    assert_eq!(problems.len(), 5, "{problems:?}");
    assert!(about("second.txt").contains("hard links") && about("pipe").contains("a pipe"));
    assert!(about("video.mov").contains("larger than 20 MB"));
    assert!(about("latin.md").contains("isn't text"));
    assert!(about("notes.md").contains("link"));
    assert_eq!(f.shown("result.md"), "saved all the same\n");
    let saved = f.saver.save_all(&f.site, &f.paths(), &Env::default(), Duration::ZERO);
    assert_eq!(saved.unwrap().len(), 5, "whoever asks for a save hears of them");
    for name in ["video.mov", "latin.md", "notes.md", "second.txt", "pipe"] {
        std::fs::remove_file(f.folder().join(name)).unwrap();
    }
    f.save();
    assert_eq!(f.problems(), []);
    // The user closed something in there.
    let deny = format!("[sandbox.filesystem]\n{:?} = \"deny\"\n", f.folder().join("private"));
    std::fs::write(f.disk.root.join("config/config.toml"), deny).unwrap();
    f.write("plan.md", "not read\n");
    f.save();
    let problems = f.problems();
    assert!(
        problems[0].0.is_none() && problems[0].1.contains("= \"deny\" in"),
        "{problems:?}"
    );
    assert_eq!(f.shown("plan.md"), "plan\n");
}

/// Everything past a limit is named with its reason, and what's within it is saved.
#[test]
fn what_is_past_a_limit_says_so() {
    let limited = |change: fn(&mut Limits), files: &[(&str, usize)]| {
        let mut f = Fixture::new();
        change(&mut f.saver.limits);
        for (name, size) in files {
            f.write(name, vec![b'x'; *size]);
        }
        f.save();
        let saved: Vec<String> = f.files().iter().map(|file| file.path.to_string()).collect();
        (saved, f.problems())
    };
    let (saved, problems) = limited(|limits| limits.total = 15, &[("a", 10), ("b", 10)]);
    assert_eq!(saved, ["a"]);
    assert!(problems.len() == 1 && problems[0].0.as_deref() == Some("b"));
    assert!(problems[0].1.contains("files are larger than"), "{problems:?}");
    let (saved, problems) = limited(|limits| limits.files = 1, &[("a", 1), ("b", 1)]);
    assert_eq!(saved, ["a"]);
    assert!(problems.len() == 1 && problems[0].0.as_deref() == Some("b"));
    assert!(problems[0].1.contains("more than 1 files"), "{problems:?}");
    let (saved, problems) = limited(|limits| limits.depth = 1, &[("a", 1), ("one/two/b", 1)]);
    assert_eq!(saved, ["a"]);
    assert!(problems.len() == 1 && problems[0].0.as_deref() == Some("one/two"));
    assert!(problems[0].1.contains("folders deep"), "{problems:?}");
    let (saved, problems) = limited(|limits| limits.entries = 2, &[("a", 1), ("b", 1), ("c", 1)]);
    assert_eq!(saved.len(), 2);
    assert!(problems.len() == 1 && problems[0].0.is_none());
    assert!(problems[0].1.contains("more than 2 entries"), "{problems:?}");
}

/// A change can't be written back while Git could pick the folder up. It stays in Piton, and comes later.
#[test]
fn an_edit_waits_while_git_could_pick_it_up() {
    let f = Fixture::new();
    f.write("plan.md", "plan\n");
    f.save();
    std::fs::write(f.source.join(".gitignore"), "").unwrap();
    f.edit("plan.md", Some(1), "the user's\n");
    f.save();
    assert_eq!(f.file("plan.md").unwrap(), "plan\n");
    assert!(
        f.problems()[0].1.contains("a commit could publish it"),
        "{:?}",
        f.problems()
    );
    std::fs::write(f.source.join(".gitignore"), "/.piton/.local\n").unwrap();
    f.save();
    assert_eq!(f.file("plan.md").unwrap(), "the user's\n");
    assert_eq!(f.problems(), []);
}

#[test]
fn todays_work_folders_are_not_touched() {
    let f = Fixture::new();
    let shared = f.source.join(SHARED_PATH);
    let today =
        || ["tasks", "epics"].map(|folder| crate::project::private_files::tests::everything(&shared.join(folder)));
    for entity in ["tasks/12-fix", "epics/7-big/tasks/8-small"] {
        std::fs::create_dir_all(shared.join(entity)).unwrap();
        std::fs::write(shared.join(entity).join("plan.md"), "today's").unwrap();
    }
    let before = today();
    f.write("plan.md", "plan\n");
    f.save();
    f.open();
    assert_eq!(today(), before);
}

/// The project never ran setup.
#[test]
fn opening_adds_the_missing_line_once() {
    let f = Fixture::without_rule();
    let exclude = f.source.join(".git/info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(&exclude, "mine\n").unwrap();
    let added = f.open();
    assert_eq!(added.len(), 1);
    assert!(added[0].to_string().contains("/.piton/.local"));
    assert_eq!(f.open(), []);
    assert_eq!(std::fs::read_to_string(&exclude).unwrap(), "mine\n/.piton/.local\n");
    f.write("plan.md", "plan\n");
    f.save();
    Disk::git(&f.source, &["add", "-A"]);
    let staged = crate::project::git::command(&f.source, &["ls-files", "--cached"])
        .unwrap()
        .output()
        .unwrap();
    let staged = String::from_utf8_lossy(&staged.stdout);
    assert!(!staged.contains(".local"), "{staged}");
}

#[test]
fn a_workers_agent_writes_what_is_saved() {
    let f = Fixture::new();
    let own = f.disk.worker(&f.source, "fix");
    std::fs::write(own.join(".gitignore"), "/.piton/.local\n").unwrap();
    let place = CheckoutPlace::at(&own).unwrap();
    let (path, added) = f.saver.open(&f.site, &place, &f.paths(), &Env::default()).unwrap();
    assert_eq!((path, added), (f.folder(), Vec::new()));
    std::fs::write(own.join(SHARED_PATH).join("work/P-1/plan.md"), "from the worker\n").unwrap();
    f.save();
    assert_eq!(f.shown("plan.md"), "from the worker\n");
}

/// Whoever asks for a save never takes an older version for the newest.
#[test]
fn a_save_that_is_asked_for_says_when_it_is_not_done() {
    let f = Fixture::new();
    f.write("plan.md", "plan\n");
    let save = |limit| f.saver.save_all(&f.site, &f.paths(), &Env::default(), limit);
    let stop = f.disk.root.join("stop");
    let agent = Meanwhile::runs("echo $SECONDS > plan.md", &f.folder(), stop);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(save(Duration::from_millis(300)), Err(NotSaved::Changing));
    drop(agent);
    f.write("plan.md", "the last\n");
    assert_eq!(save(Duration::from_secs(20)), Ok(Vec::new()));
    assert_eq!(f.shown("plan.md"), "the last\n");
}

// ───── With the watcher ─────

/// The daemon's part while it runs: a watcher, and passes until it's dropped.
struct Running {
    fixture: Arc<Fixture>,
    _watching: Watching,
    _runtime: tokio::runtime::Runtime,
}

impl Running {
    fn new(fixture: Fixture) -> Self {
        let fixture = Arc::new(fixture);
        let project = ProjectId(1);
        assert_eq!(lock(&fixture.state).live_attempts().unwrap()[0].0, project);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let (watching, changes) = Watching::new();
        let (folders, passes) = (fixture.clone(), fixture.clone());
        runtime.spawn(watching::run(
            changes,
            move |_| vec![folders.site.folder],
            move |_, folder| {
                assert_eq!(folder, passes.site.folder);
                passes.saver.save(&passes.site, &passes.paths(), &Env::default())
            },
        ));
        watching.watch(&fixture.source.join(SHARED_PATH).join(WORK), project);
        Self {
            fixture,
            _watching: watching,
            _runtime: runtime,
        }
    }

    #[track_caller]
    fn until(&self, what: &str, holds: impl Fn(&Fixture) -> bool) {
        let started = Instant::now();
        while !holds(&self.fixture) {
            assert!(started.elapsed() < Duration::from_secs(20), "never: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn has(f: &Fixture, name: &str, text: &str) -> bool {
        let there = f.documents().iter().any(|doc| doc.path.as_str() == name);
        there && f.shown(name) == text
    }
}

#[test]
fn fast_successive_writes_end_with_the_last_one_saved() {
    let running = Running::new(Fixture::new());
    // Too fast to ever read one in between.
    for n in 0..300 {
        running.fixture.write("plan.md", format!("version {n}\n"));
        std::thread::sleep(Duration::from_millis(3));
    }
    running.until("the last version", |f| Running::has(f, "plan.md", "version 299\n"));
    for n in 0..40 {
        running.fixture.write("plan.md", format!("then {n}\n"));
        std::thread::sleep(Duration::from_millis(50));
    }
    running.until("the last version", |f| Running::has(f, "plan.md", "then 39\n"));
    let history = running.fixture.history("plan.md");
    let between = history.iter().filter(|text| text.starts_with("then")).count();
    assert!(between > 2, "saved while it was written: {history:?}");
    // Each that stands until Piton looked is kept.
    let slow: Vec<String> = (0..6).map(|n| format!("slow {n}\n")).collect();
    for text in &slow {
        running.fixture.write("plan.md", text);
        running.until("a version that stands", |f| Running::has(f, "plan.md", text));
    }
    let history = running.fixture.history("plan.md");
    assert!(history.ends_with(&slow), "{history:?}");
}

/// Two agents, each a process that replaces the whole document over and over, and a user who edits it in the app.
#[test]
fn two_writers_and_the_user_lose_nothing_that_was_read() {
    let running = Running::new(Fixture::new());
    let f = &running.fixture;
    f.write("plan.md", "start\n");
    running.until("the start", |f| Running::has(f, "plan.md", "start\n"));
    let root = &f.disk.root;
    let agent = |name: &str, pause: &str| {
        let script = format!("n=$((n+1)); printf '{name} %s\\n' $n > plan.md; sleep {pause}");
        Meanwhile::runs(&script, &f.folder(), root.join(format!("stop-{name}")))
    };
    let agents = (agent("a", "0.07"), agent("b", "0.19"));
    let mut mine = Vec::new();
    for n in 0..8 {
        std::thread::sleep(Duration::from_millis(200));
        let text = format!("user {n}\n");
        f.edit("plan.md", Some(f.document("plan.md").shown), &text);
        mine.push(text);
    }
    let by = |f: &Fixture, name: &str| f.history("plan.md").iter().any(|text| text.starts_with(name));
    running.until("both agents' texts", |f| by(f, "a ") && by(f, "b "));
    drop(agents);
    f.write("plan.md", "the last\n");
    running.until("the last text, shown or beside it", |f| {
        let doc = f.document("plan.md");
        let text = |n| lock(&f.state).document_text(doc.id, n).unwrap().unwrap();
        doc.in_folder.is_some_and(|n| text(n) == "the last\n")
    });
    // First: what's read later may not be saved yet.
    let read = lock(&f.saver.read).clone();
    let history = f.history("plan.md");
    assert!(!read.is_empty());
    for text in mine.iter().chain(&read) {
        assert!(history.contains(text), "{text:?} of {history:?}");
    }
}

/// The folder of all work is removed and made again while it's watched.
#[test]
fn a_folder_made_again_is_still_watched() {
    let running = Running::new(Fixture::new());
    running.fixture.write("plan.md", "one\n");
    running.until("the first", |f| Running::has(f, "plan.md", "one\n"));
    std::fs::remove_dir_all(running.fixture.source.join(SHARED_PATH)).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    running.fixture.open();
    assert_eq!(running.fixture.file("plan.md").unwrap(), "one\n");
    running.fixture.write("plan.md", "two\n");
    running.until("a change after that", |f| Running::has(f, "plan.md", "two\n"));
}

/// The user moves the project, its folder and its rows. The document is the same one at the new place, and watched there.
#[test]
fn a_moved_projects_documents_go_on_at_its_new_place() {
    let f = Fixture::new();
    f.disk.commit(&f.source, "one");
    let place = CheckoutPlace::kept_source(&f.source).unwrap();
    let found = lock(&f.state).source_found(place.repository()).unwrap();
    assert_eq!(found.folder, f.site.source_id);
    let (watching, changes) = Watching::new();
    let f = Arc::new(f);
    // As the daemon finds a folder: by where its project is now.
    let site = |f: &Fixture| {
        let path = lock(&f.state).project(f.site.project).unwrap().unwrap().path;
        let place = CheckoutPlace::kept_source(&path).ok()?;
        Some(Fixture::site_of(&f.state, &place, f.site.attempt))
    };
    let passes = f.clone();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.spawn(watching::run(
        changes,
        |_| Vec::new(),
        move |_, _| match site(&passes) {
            Some(site) => passes.saver.save(&site, &passes.paths(), &Env::default()),
            None => Next::AtAChange,
        },
    ));
    let until = |text: &str| {
        let started = Instant::now();
        while f.documents().is_empty() || f.shown("plan.md") != text {
            assert!(started.elapsed() < Duration::from_secs(20), "never: {text:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let work = Path::new(SHARED_PATH).join(WORK);
    watching.watch(&f.source.join(&work), f.site.project);
    f.write("plan.md", "before\n");
    until("before\n");

    let to = f.disk.root.join("elsewhere");
    std::fs::rename(&f.source, &to).unwrap();
    // A pass in between finds no project, and takes nothing for deleted.
    std::thread::sleep(Duration::from_millis(500));
    let there = CheckoutPlace::at(&to).unwrap();
    let relocation = crate::project::relocation::Relocation::new(&f.source, &to).unwrap();
    {
        let state = lock(&f.state);
        let moved = state.project_moved(&f.source, there.repository()).unwrap().unwrap();
        state
            .move_project(&moved, &relocation, there.repository(), &[])
            .unwrap();
    }
    watching.watch(&to.join(&work), f.site.project);
    // No folders are listed here for the first look, so only the watcher can tell of these.
    for text in ["after\n", "and again\n"] {
        std::fs::write(to.join(&work).join("P-1/plan.md"), text).unwrap();
        until(text);
    }
    assert_eq!(f.history("plan.md"), ["before\n", "after\n", "and again\n"]);
    assert!(f.document("plan.md").removed_at.is_none());
}

#[test]
fn experiments_start_no_pass() {
    let running = Running::new(Fixture::new());
    running.fixture.write("plan.md", "one\n");
    running.until("the first", |f| Running::has(f, "plan.md", "one\n"));
    // A pass would mark this one removed.
    std::thread::sleep(Duration::from_millis(600));
    running.fixture.edit("waits.md", None, "for a pass\n");
    for n in 0..20 {
        running.fixture.write("scratch/out.md", format!("{n}"));
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(running.fixture.file("waits.md"), None, "no pass ran");
    running.fixture.write("plan.md", "two\n");
    running.until("a pass", |f| f.file("waits.md").is_some());
}

/// What's found in a file isn't taken for the user's or a certain agent's.
#[test]
fn a_revision_says_who_wrote_it() {
    let f = Fixture::new();
    f.write("plan.md", BASE);
    f.save();
    f.edit("plan.md", Some(1), "ONE\n\ntwo\n\nthree\n");
    f.write("plan.md", "one\n\ntwo\n\nTHREE\n");
    f.save();
    let plan = f.document("plan.md").id;
    let revisions = lock(&f.state).document_revisions(plan).unwrap();
    let by: Vec<RevisionBy> = revisions.into_iter().map(|revision| revision.by).collect();
    assert_eq!(
        by,
        [
            RevisionBy::Folder,
            RevisionBy::User,
            RevisionBy::Folder,
            RevisionBy::Piton
        ]
    );
}
