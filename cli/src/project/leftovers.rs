//! The work a worker holds that nothing else has: files changed since the last commit, commits on no remote, and an
//! incoming-PR review's unpublished work. Deleting the worker loses it, so every deletion asks first.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
};

use serde::Serialize;

use super::{
    git,
    pr_review::{PrReview, pr_review},
    submodules,
};

/// How many changes, and how many commits, are listed for the apps; the rest are only counted.
const LISTED: usize = 200;
/// How many of each the CLI's and an agent's question name.
const NAMED: usize = 15;

/// What deleting a worker loses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Leftovers {
    /// An incoming PR's review with work on no branch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<UnpublishedReview>,
    pub changes: Found<ChangedFile>,
    pub commits: Found<UnpushedCommit>,
    /// Tells these leftovers from any others, what's only counted included: a confirmation sends it back.
    #[serde(skip)]
    pub fingerprint: String,
}

/// One kind of leftovers, as Git told them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Found<T> {
    /// The first ones, and how many there are in all: zero when there's none.
    Listed { first: Vec<T>, total: usize },
    /// Git failed: there may be some.
    Unreadable { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnpublishedReview {
    pub number: u64,
    /// What isn't published: "rebase", "fix commit".
    pub work: &'static str,
}

/// A file (or a new folder) that isn't as the last commit has it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct ChangedFile {
    pub path: String,
    #[serde(flatten)]
    pub change: FileChange,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum FileChange {
    Changed,
    New,
    /// An untracked folder: Git names it, not its files.
    NewFolder,
    Deleted,
    Renamed {
        from: String,
    },
    Conflicted,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct UnpushedCommit {
    pub hash: String,
    pub subject: String,
}

/// The leftovers of the worker at `path`. A pristine review (see [`PrReview`]) isn't uncommitted work: its staged
/// contribution and held configuration are the tool's.
pub fn leftovers(path: &Path) -> Leftovers {
    let (review, pristine) = match pr_review(path) {
        Some(PrReview::Pristine { .. }) => (None, true),
        // The tools keep HEAD detached, so these commits or rebase progress are on no branch.
        Some(PrReview::Unpublished { number, phase }) => (Some(UnpublishedReview { number, work: phase }), false),
        Some(PrReview::Changed { .. }) | None => (None, false),
    };
    // NUL-separated, so a path is read as it is, never quoted.
    let changes = git::bytes(path, &["status", "--porcelain", "-z"]).and_then(|out| {
        let mut changes = match pristine {
            true => Vec::new(),
            false => changed_files(&out),
        };
        // Work inside a submodule is never the review's.
        for submodule in submodules::with_work(path, submodules::Counted::Everything)? {
            // Listed already when it's at another commit too.
            if !changes.iter().any(|file| file.path == submodule) {
                changes.push(ChangedFile {
                    path: submodule,
                    change: FileChange::Changed,
                });
            }
        }
        Ok(changes)
    });
    let commits = git::read(path, &["log", "--branches", "--not", "--remotes", "--format=%h%x09%s"])
        .map(|out| unpushed_commits(&out));
    let mut hasher = DefaultHasher::new();
    (review.as_ref().map(|r| (r.number, r.work)), &changes, &commits).hash(&mut hasher);
    Leftovers {
        review,
        changes: Found::of(changes),
        commits: Found::of(commits),
        fingerprint: format!("{:016x}", hasher.finish()),
    }
}

impl<T> Found<T> {
    fn of(read: Result<Vec<T>, String>) -> Self {
        match read {
            Ok(mut all) => {
                let total = all.len();
                all.truncate(LISTED);
                Found::Listed { first: all, total }
            }
            Err(message) => Found::Unreadable { message },
        }
    }

    fn is_none(&self) -> bool {
        match self {
            Found::Listed { total, .. } => *total == 0,
            Found::Unreadable { .. } => false,
        }
    }

    /// Under `title`, one line each, as many as are named.
    fn lines(&self, title: &str, command: &str, line: impl Fn(&T) -> String) -> Vec<String> {
        match self {
            Found::Listed { total: 0, .. } => Vec::new(),
            Found::Listed { first, total } => {
                let mut lines = vec![format!("{title}:")];
                lines.extend(first.iter().take(NAMED).map(line));
                if *total > NAMED {
                    lines.push(format!("and {} more", total - NAMED));
                }
                lines
            }
            Found::Unreadable { message } => vec![format!("{command} failed: {message}")],
        }
    }
}

impl Leftovers {
    pub fn is_empty(&self) -> bool {
        self.review.is_none() && self.changes.is_none() && self.commits.is_none()
    }

    /// As lines to show in a terminal or an agent's question.
    pub fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .review
            .iter()
            .map(|UnpublishedReview { number, work }| {
                format!(
                    "Incoming PR #{number}: unpublished {work} work; publish, finish, or restore it through /pr first"
                )
            })
            .collect();
        lines.extend(self.changes.lines("Uncommitted changes", "git status", |file| {
            let path = &file.path;
            match &file.change {
                FileChange::Changed => format!(" M {path}"),
                FileChange::New | FileChange::NewFolder => format!("?? {path}"),
                FileChange::Deleted => format!(" D {path}"),
                FileChange::Renamed { from } => format!("R  {from} -> {path}"),
                FileChange::Conflicted => format!("UU {path}"),
            }
        }));
        lines.extend(self.commits.lines("Unpushed commits", "git log", |commit| {
            format!("{} {}", commit.hash, commit.subject)
        }));
        lines
    }
}

/// `git status --porcelain -z`: `XY path`, and for a rename or a copy the path it's from as the next entry.
fn changed_files(out: &[u8]) -> Vec<ChangedFile> {
    let mut entries = out.split(|b| *b == 0).filter(|entry| !entry.is_empty());
    let mut files = Vec::new();
    while let Some(entry) = entries.next() {
        let [x, y, b' ', path @ ..] = entry else { continue };
        let path = String::from_utf8_lossy(path).into_owned();
        let either = |code: u8| *x == code || *y == code;
        let from = match either(b'R') || either(b'C') {
            true => entries.next().map(|from| String::from_utf8_lossy(from).into_owned()),
            false => None,
        };
        let change = match (x, y) {
            (b'?', _) if path.ends_with('/') => FileChange::NewFolder,
            (b'?', _) => FileChange::New,
            (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => FileChange::Conflicted,
            (b'D', _) | (_, b'D') => FileChange::Deleted,
            (b'A' | b'C', _) | (_, b'A' | b'C') => FileChange::New,
            _ => match from {
                Some(from) => FileChange::Renamed { from },
                None => FileChange::Changed,
            },
        };
        files.push(ChangedFile { path, change });
    }
    files
}

/// `git log --format=%h%x09%s`: a commit a line.
fn unpushed_commits(out: &str) -> Vec<UnpushedCommit> {
    out.lines()
        .map(|line| {
            let (hash, subject) = line.split_once('\t').unwrap_or((line, ""));
            UnpushedCommit {
                hash: hash.into(),
                subject: subject.into(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, change: FileChange) -> ChangedFile {
        ChangedFile {
            path: path.into(),
            change,
        }
    }

    #[test]
    fn git_s_codes_say_what_happened_to_each_file() {
        let out = b" M a b.rs\0?? notes.md\0?? drafts/\0D  gone.rs\0AM added.rs\0R  new.md\0old.md\0UU both.rs\0";
        assert_eq!(
            changed_files(out),
            [
                file("a b.rs", FileChange::Changed),
                file("notes.md", FileChange::New),
                file("drafts/", FileChange::NewFolder),
                file("gone.rs", FileChange::Deleted),
                file("added.rs", FileChange::New),
                file("new.md", FileChange::Renamed { from: "old.md".into() }),
                file("both.rs", FileChange::Conflicted),
            ]
        );
    }

    /// Real Git: what's listed, what's only counted, and a fingerprint that tells apart what the list can't show.
    #[test]
    fn a_repository_s_leftovers_are_listed_and_counted() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        let git = |args: &[&str]| git::read(repo, args).unwrap();
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.name", "T"]);
        git(&["config", "user.email", "t@example.invalid"]);
        git(&["config", "commit.gpgsign", "false"]);
        assert!(leftovers(repo).is_empty(), "nothing yet");
        std::fs::write(repo.join("a"), "1").unwrap();
        git(&["add", "a"]);
        git(&["commit", "-q", "-m", "Add a"]);
        std::fs::write(repo.join("a"), "22").unwrap();
        let found = leftovers(repo);
        assert_eq!(
            found.changes,
            Found::Listed {
                first: vec![file("a", FileChange::Changed)],
                total: 1
            }
        );
        let Found::Listed { first, total: 1 } = &found.commits else {
            panic!("{:?}", found.commits)
        };
        assert_eq!(first[0].subject, "Add a");
        assert_eq!(leftovers(repo).fingerprint, found.fingerprint);

        for n in 0..LISTED + 5 {
            std::fs::write(repo.join(format!("n{n:04}")), "").unwrap();
        }
        let many = leftovers(repo);
        let Found::Listed { first, total } = &many.changes else {
            panic!("{:?}", many.changes)
        };
        assert_eq!((first.len(), *total), (LISTED, LISTED + 6));
        assert!(many.lines().contains(&format!("and {} more", LISTED + 6 - NAMED)));
        // Past what's listed, with the same count.
        std::fs::rename(repo.join("n0204"), repo.join("n9999")).unwrap();
        let other = leftovers(repo);
        assert_eq!(other.changes, many.changes);
        assert_ne!(other.fingerprint, many.fingerprint);
    }

    /// Work in a submodule, or in one inside it, would be lost too; one without any isn't listed.
    #[test]
    fn work_in_a_submodule_is_listed() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let run = |at: &Path, args: &[&str]| {
            let settings = [
                "-c",
                "protocol.file.allow=always",
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
            ];
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(at)
                .args(settings)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        for name in ["inner", "library", "app"] {
            run(&root, &["init", "-q", "-b", "main", name]);
            std::fs::write(root.join(name).join("file"), "1").unwrap();
            run(&root.join(name), &["add", "."]);
            run(&root.join(name), &["commit", "-qm", "one"]);
        }
        let add = |at: &str, name: &str| {
            let url = root.join(name);
            run(
                &root.join(at),
                &["submodule", "--quiet", "add", url.to_str().unwrap(), name],
            );
            run(&root.join(at), &["commit", "-qm", "submodule"]);
        };
        add("library", "inner");
        add("app", "library");
        let app = root.join("app");
        run(&app, &["submodule", "--quiet", "update", "--init", "--recursive"]);
        let listed = |changes: &[ChangedFile]| Found::Listed {
            first: changes.to_vec(),
            total: changes.len(),
        };
        assert_eq!(leftovers(&app).changes, listed(&[]));
        // What only the checkout ignores is new in its submodule.
        std::fs::write(root.join("ignored"), "generated\n").unwrap();
        run(
            &app,
            &["config", "core.excludesFile", root.join("ignored").to_str().unwrap()],
        );
        std::fs::write(app.join(".git/info/exclude"), "generated\n").unwrap();
        std::fs::write(app.join("library/generated"), "").unwrap();
        assert_eq!(leftovers(&app).changes, listed(&[file("library", FileChange::Changed)]));
        // What the submodule itself ignores isn't.
        let exclude = git::read(&app.join("library"), &["rev-parse", "--git-path", "info/exclude"]).unwrap();
        std::fs::write(app.join("library").join(exclude), "generated\n").unwrap();
        assert_eq!(leftovers(&app).changes, listed(&[]));
        std::fs::remove_file(app.join("library/generated")).unwrap();
        // Programs the submodule's own settings name don't run.
        let ran = root.join("ran");
        let program = format!("touch '{}'; cat", ran.display());
        let library = app.join("library");
        run(&library, &["config", "filter.x.clean", &program]);
        run(&library, &["config", "core.fsmonitor", &program]);
        let attributes = git::read(&library, &["rev-parse", "--git-path", "info/attributes"]).unwrap();
        std::fs::create_dir_all(library.join(&attributes).parent().unwrap()).unwrap();
        std::fs::write(library.join(&attributes), "* filter=x\n").unwrap();
        // Touched, with the same content.
        std::fs::write(app.join("library/file"), "1").unwrap();
        assert_eq!(leftovers(&app).changes, listed(&[]));
        for path in ["library/file", "library/new", "library/inner/file", "library/inner/new"] {
            let before = std::fs::read(app.join(path)).ok();
            std::fs::write(app.join(path), "work").unwrap();
            assert_eq!(
                leftovers(&app).changes,
                listed(&[file("library", FileChange::Changed)]),
                "{path}"
            );
            match before {
                Some(content) => std::fs::write(app.join(path), content).unwrap(),
                None => std::fs::remove_file(app.join(path)).unwrap(),
            }
        }
        assert!(!ran.exists());
        // Staged only: the file on disk is as it was committed.
        std::fs::write(app.join("library/file"), "staged").unwrap();
        run(&app.join("library"), &["add", "file"]);
        std::fs::write(app.join("library/file"), "1").unwrap();
        assert_eq!(leftovers(&app).changes, listed(&[file("library", FileChange::Changed)]));
    }

    #[test]
    fn what_git_can_t_read_may_be_lost() {
        let dir = tempfile::tempdir().unwrap();
        let found = leftovers(&dir.path().join("missing"));
        assert!(!found.is_empty());
        assert!(matches!(found.changes, Found::Unreadable { .. }));
        assert!(found.lines()[0].starts_with("git status failed: "));
    }
}
