//! The commits that only a worker's clone has: deleting it loses them. Compared with the clone's remotes and with its
//! source, which it was copied from.
//!
//! | Kind | Counts |
//! | --- | --- |
//! | a branch's, and `HEAD`'s on none | when no remote has it |
//! | a tag's, a note's, any other ref's, and a stash | when neither a remote nor the source has it: a clone starts with the source's |
//! | of a rebase, merge, cherry-pick, or revert that goes on, and what it stashed | the same |
//! | in a linked worktree of the clone | the same |
//! | in a submodule, nested ones and ones not checked out too | the same, with the source's copy of that submodule |
//!
//! Left out: what only the reflog has (amended, reset, a dropped stash), and the names of branches and tags.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use super::{git, leftovers::UnpushedCommit, linked_worktrees, submodules, untrusted_text};

/// A commit only the clone has, with its whole hash.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct OnlyHere {
    pub id: String,
    pub commit: UnpushedCommit,
}

/// Where Git keeps the commits an operation that goes on started from or works on.
const IN_PROGRESS: [&str; 5] = [
    "rebase-merge/orig-head",
    "rebase-apply/orig-head",
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
];
/// Where it keeps the changes such an operation put aside, a stash no list has.
const PUT_ASIDE: [&str; 3] = ["rebase-merge/autostash", "rebase-apply/autostash", "MERGE_AUTOSTASH"];

/// Its commit's whole hash, its short one, and its subject.
const FORMAT: &str = "--format=%H%x09%h%x09%s";

/// The commits only the worker at `worker` has, its own first, then its submodules'.
pub(super) fn commits(worker: &Path, source: &Path) -> Result<Vec<OnlyHere>, String> {
    let worker = worker
        .canonicalize()
        .map_err(|e| format!("{}: {e}", worker.display()))?;
    let own = Repository::at(PathBuf::from(git::read(&worker, &["rev-parse", "--absolute-git-dir"])?));
    // A source that isn't there, or isn't a repository, has nothing.
    let sources = git::read(source, &["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .ok()
        .map(PathBuf::from);

    let mut found = own.unpushed()?;
    found.extend(own.others(sources.as_deref(), &["--branches"])?);

    let mut folders = module_folders(&worker, &own.folder)?;
    // A linked worktree has its own copy of each submodule.
    for worktree in linked_worktrees::folders(&own.folder.join("worktrees"))? {
        collect_modules(&worktree.join("modules"), &mut folders)?;
    }
    for folder in folders {
        // One elsewhere isn't deleted with the worker.
        let Ok(name) = folder.strip_prefix(&worker) else {
            continue;
        };
        let in_source = match folder.strip_prefix(&own.folder) {
            Ok(inside) => sources.as_ref().map(|sources| match of_worktree(inside) {
                Some((_, module)) => sources.join("modules").join(module),
                None => sources.join(inside),
            }),
            Err(_) => Some(source.join(name)),
        };
        let name = shown_name(&own.folder, &folder, name);
        let inside = Repository::at(folder)
            .others(in_source.as_deref(), &[])
            .map_err(|e| format!("submodule {name}: {e}"))?;
        found.extend(inside.into_iter().map(|mut here| {
            here.commit.subject = format!("in submodule {name}: {}", here.commit.subject);
            here
        }));
    }
    let mut seen = HashSet::new();
    found.retain(|here| seen.insert(here.id.clone()));
    Ok(found)
}

/// A submodule's name, from where its Git folder is: in the clone's `modules`, or in the submodule itself.
fn shown_name(own: &Path, folder: &Path, in_worker: &Path) -> String {
    if let Some((worktree, module)) = folder.strip_prefix(own).ok().and_then(of_worktree) {
        return format!("{} of worktree {worktree}", module.display());
    }
    match folder.strip_prefix(own.join("modules")) {
        Ok(module) => module.to_string_lossy().replace("/modules/", "/"),
        Err(_) => in_worker.parent().unwrap_or(in_worker).to_string_lossy().into_owned(),
    }
}

/// The linked worktree and the submodule whose Git folder is `inside` the clone's: `worktrees/<name>/modules/<module>`.
fn of_worktree(inside: &Path) -> Option<(String, &Path)> {
    let inside = inside.strip_prefix("worktrees").ok()?;
    let name = inside.iter().next()?;
    let module = inside.strip_prefix(name).ok()?.strip_prefix("modules").ok()?;
    Some((name.to_string_lossy().into_owned(), module))
}

/// The Git folders of the submodules of the clone at `worker`, whose own is `own`: nested ones, and ones not checked out too.
pub(super) fn module_folders(worker: &Path, own: &Path) -> Result<Vec<PathBuf>, String> {
    let mut folders = submodules::git_folders(worker)?;
    collect_modules(&own.join("modules"), &mut folders)?;
    folders.sort();
    folders.dedup();
    Ok(folders)
}

/// The Git folders under `modules`, each submodule's with the ones inside it. A submodule's name may have slashes. No link is
/// followed.
pub(super) fn collect_modules(modules: &Path, found: &mut Vec<PathBuf>) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("{}: {e}", modules.display());
    let entries = match std::fs::read_dir(modules) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(failed(e)),
    };
    for entry in entries {
        let entry = entry.map_err(failed)?;
        if !entry.file_type().map_err(failed)?.is_dir() {
            continue;
        }
        let folder = entry.path();
        match folder.join("HEAD").symlink_metadata().is_ok() && folder.join("objects").is_dir() {
            true => {
                collect_modules(&folder.join("modules"), found)?;
                found.push(folder);
            }
            false => collect_modules(&folder, found)?,
        }
    }
    Ok(())
}

/// A repository, by its Git folder.
struct Repository {
    folder: PathBuf,
}

impl Repository {
    fn at(folder: PathBuf) -> Self {
        Repository { folder }
    }

    fn git(&self, args: &[&str], input: &str) -> Result<String, String> {
        git::in_git_folder(&self.folder, args, input.as_bytes()).map(|out| String::from_utf8_lossy(&out).into_owned())
    }

    /// The commits of branches, and of each worktree's `HEAD`, that no remote has.
    fn unpushed(&self) -> Result<Vec<OnlyHere>, String> {
        let args = [
            "log",
            FORMAT,
            "--exclude=refs/*",
            "--all",
            "--branches",
            "--not",
            "--remotes",
        ];
        Ok(read_commits(&self.git(&args, "")?, ""))
    }

    /// The commits and stashes that neither a remote, nor one of `listed`, nor the repository at `source` has.
    fn others(&self, source: Option<&Path>, listed: &[&str]) -> Result<Vec<OnlyHere>, String> {
        let source = source.filter(|source| source.join("HEAD").is_file());
        let elsewhere = match source {
            Some(source) => Repository::at(source.to_path_buf()).kept()?,
            None => HashSet::new(),
        };
        let going_on = self.going_on(&IN_PROGRESS)?;
        let mut args = vec!["log", FORMAT, "--ignore-missing", "--exclude=refs/stash", "--all"];
        args.extend(going_on.iter().map(String::as_str));
        args.extend(["--not", "--remotes"]);
        args.extend(listed);
        args.push("--stdin");
        let known: String = elsewhere.iter().map(|id| format!("^{id}\n")).collect();
        let mut found = read_commits(&self.git(&args, &known)?, "");

        let mut stashes = self.stashes()?;
        let put_aside = self.going_on(&PUT_ASIDE)?;
        if !put_aside.is_empty() {
            let mut args = vec!["log", FORMAT, "--ignore-missing", "--no-walk=unsorted"];
            args.extend(put_aside.iter().map(String::as_str));
            stashes.extend(read_commits(&self.git(&args, "")?, "stash: "));
        }
        stashes.retain(|stash| !elsewhere.contains(&stash.id));
        found.extend(stashes);
        Ok(found)
    }

    /// Every stash, the newest first.
    fn stashes(&self) -> Result<Vec<OnlyHere>, String> {
        let tip = self.git(&["for-each-ref", "--format=%(objectname)", "refs/stash"], "")?;
        let tip = tip.trim();
        if tip.is_empty() {
            return Ok(Vec::new());
        }
        let listed = self.git(&["log", "-g", "--format=%H%x09%h%x09%gs", "refs/stash"], "")?;
        let listed = read_commits(&listed, "stash: ");
        // Without its log, only the last one is left.
        match listed.is_empty() {
            true => {
                let last = self.git(&["log", FORMAT, "--no-walk=unsorted", tip], "")?;
                Ok(read_commits(&last, "stash: "))
            }
            false => Ok(listed),
        }
    }

    /// What it keeps: the commits its refs and `HEAD`s name, and its stashes.
    fn kept(&self) -> Result<HashSet<String>, String> {
        let named = self.git(&["log", "--format=%H", "--no-walk=unsorted", "--all"], "")?;
        let stashes = self.stashes()?.into_iter().map(|stash| stash.id);
        Ok(named.lines().map(str::to_string).chain(stashes).collect())
    }

    /// The commits the files `names` have, here and in its linked worktrees.
    fn going_on(&self, names: &[&str]) -> Result<Vec<String>, String> {
        let worktrees = self.folder.join("worktrees");
        let mut folders = vec![self.folder.clone()];
        match std::fs::read_dir(&worktrees) {
            Ok(entries) => folders.extend(entries.flatten().map(|entry| entry.path())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", worktrees.display())),
        }
        let mut commits = Vec::new();
        for path in folders
            .iter()
            .flat_map(|folder| names.iter().map(|name| folder.join(name)))
        {
            let Some(text) = untrusted_text(&path, 64 * 1024).map_err(|e| format!("{}: {e}", path.display()))? else {
                continue;
            };
            for id in text.split_whitespace() {
                if !(id.len() >= 40 && id.bytes().all(|b| b.is_ascii_hexdigit())) {
                    return Err(format!("{} doesn't name a commit", path.display()));
                }
                commits.push(id.to_string());
            }
        }
        Ok(commits)
    }
}

/// Lines of [`FORMAT`], their subjects after `before`.
fn read_commits(out: &str, before: &str) -> Vec<OnlyHere> {
    out.lines()
        .filter_map(|line| {
            let (id, rest) = line.split_once('\t')?;
            let (hash, subject) = rest.split_once('\t').unwrap_or((rest, ""));
            Some(OnlyHere {
                id: id.into(),
                commit: UnpushedCommit {
                    hash: hash.into(),
                    subject: format!("{before}{subject}"),
                },
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A remote, a source cloned from it, and a worker copied from the source as Piton copies it: its `.git` with all that's
    /// in it.
    struct Repositories {
        _dir: tempfile::TempDir,
        root: PathBuf,
        source: PathBuf,
        worker: PathBuf,
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let settings = [
            "-c",
            "protocol.file.allow=always",
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ];
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(settings)
            .args(args)
            .env("GIT_EDITOR", "true")
            .output()
            .unwrap();
        // A conflict ends a rebase or a merge with an error, which is what some cases are for.
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn commit(dir: &Path, file: &str, text: &str) -> String {
        std::fs::write(dir.join(file), text).unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-qm", &format!("{file} {text}")]);
        git(dir, &["rev-parse", "HEAD"])
    }

    fn copy(from: &Path, to: &Path) {
        let done = std::process::Command::new("cp").arg("-R").arg(from).arg(to).status();
        assert!(done.unwrap().success());
    }

    impl Repositories {
        fn new(prepare: impl FnOnce(&Path)) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let (remote, source, worker) = (root.join("remote"), root.join("app"), root.join("app.workers/fix"));
            for name in ["library", "remote"] {
                git(&root, &["init", "-q", "-b", "main", name]);
                commit(&root.join(name), "f", "1");
            }
            git(
                &remote,
                &[
                    "submodule",
                    "--quiet",
                    "add",
                    root.join("library").to_str().unwrap(),
                    "libs/one",
                ],
            );
            git(&remote, &["commit", "-qm", "submodule"]);
            git(&root, &["clone", "-q", "--recurse-submodules", "remote", "app"]);
            prepare(&source);
            std::fs::create_dir(root.join("app.workers")).unwrap();
            copy(&source, &worker);
            Self {
                _dir: dir,
                root,
                source,
                worker,
            }
        }

        fn found(&self) -> Vec<String> {
            let found = commits(&self.worker, &self.source).unwrap();
            found.into_iter().map(|here| here.commit.subject).collect()
        }
    }

    #[test]
    fn what_the_source_has_too_is_not_lost() {
        let repositories = Repositories::new(|source| {
            commit(source, "f", "tagged");
            git(source, &["tag", "local"]);
            git(source, &["reset", "-q", "--hard", "origin/main"]);
            for text in ["one", "two"] {
                std::fs::write(source.join("f"), text).unwrap();
                git(source, &["stash", "push", "-qm", text]);
            }
            let library = source.join("libs/one");
            commit(&library, "f", "in the source's submodule");
            std::fs::write(library.join("f"), "x").unwrap();
            git(&library, &["stash", "-q"]);
        });
        assert_eq!(repositories.found(), [""; 0]);
        // Gone from the source, they're only here.
        git(&repositories.source, &["tag", "-d", "local"]);
        git(&repositories.source, &["stash", "drop", "-q", "stash@{1}"]);
        assert_eq!(repositories.found(), ["f tagged", "stash: On main: one"]);
        // Without a source, so is everything no remote has.
        std::fs::rename(&repositories.source, repositories.root.join("away")).unwrap();
        assert_eq!(repositories.found().len(), 5);
    }

    #[test]
    fn commits_on_no_branch_are_listed() {
        let repositories = Repositories::new(|_| {});
        let worker = &repositories.worker;
        assert_eq!(repositories.found(), [""; 0]);
        commit(worker, "f", "on main");
        assert_eq!(repositories.found(), ["f on main"]);
        git(worker, &["checkout", "-q", "--detach", "origin/main"]);
        commit(worker, "f", "on none");
        let mut found = repositories.found();
        found.sort();
        assert_eq!(found, ["f on main", "f on none"]);
        // Left behind, only the reflog has it.
        git(worker, &["checkout", "-q", "main"]);
        assert_eq!(repositories.found(), ["f on main"]);
        git(worker, &["reset", "-q", "--hard", "origin/main"]);
        assert_eq!(repositories.found(), [""; 0]);
        // A tag, a note, and a ref of someone's own.
        let tagged = commit(worker, "f", "tagged");
        git(worker, &["tag", "-am", "release", "v1"]);
        git(worker, &["reset", "-q", "--hard", "origin/main"]);
        assert_eq!(repositories.found(), ["f tagged"]);
        git(worker, &["tag", "-d", "v1"]);
        git(worker, &["update-ref", "refs/backup/mine", &tagged]);
        assert_eq!(repositories.found(), ["f tagged"]);
        git(worker, &["update-ref", "-d", "refs/backup/mine"]);
        git(worker, &["notes", "add", "-m", "remember", "HEAD"]);
        assert_eq!(repositories.found().len(), 1);
    }

    #[test]
    fn each_stash_is_listed() {
        let repositories = Repositories::new(|_| {});
        let worker = &repositories.worker;
        for text in ["one", "two"] {
            std::fs::write(worker.join("f"), text).unwrap();
            git(worker, &["stash", "push", "-qm", text]);
        }
        assert_eq!(repositories.found(), ["stash: On main: two", "stash: On main: one"]);
        std::fs::remove_file(worker.join(".git/logs/refs/stash")).unwrap();
        assert_eq!(repositories.found(), ["stash: On main: two"]);
    }

    /// What Git put aside for a rebase is on no branch and in no list, and the files show nothing of it.
    #[test]
    fn work_an_unfinished_operation_holds_is_listed() {
        let repositories = Repositories::new(|_| {});
        let worker = &repositories.worker;
        git(worker, &["checkout", "-q", "--detach"]);
        commit(worker, "a", "first");
        commit(worker, "b", "second");
        std::fs::write(worker.join("f"), "put aside").unwrap();
        let stop = [
            "-c",
            "sequence.editor=echo break >",
            "rebase",
            "-q",
            "-i",
            "--autostash",
            "HEAD~2",
        ];
        git(worker, &stop);
        assert!(worker.join(".git/rebase-merge/autostash").is_file());
        assert_eq!(git(worker, &["status", "--porcelain"]), "");
        assert_eq!(
            repositories.found(),
            ["b second", "a first", "stash: On (no branch): autostash"]
        );

        // A merge of a commit that no ref has by now, stopped at a conflict, and a commit being picked or reverted.
        git(worker, &["rebase", "--abort"]);
        git(worker, &["reset", "-q", "--hard", "origin/main"]);
        let theirs = commit(worker, "f", "theirs");
        git(worker, &["reset", "-q", "--hard", "origin/main"]);
        commit(worker, "f", "ours");
        for command in ["merge", "cherry-pick"] {
            git(worker, &[command, &theirs]);
            let found = repositories.found();
            assert!(found.contains(&"f theirs".to_string()), "{command}: {found:?}");
            git(worker, &[command, "--abort"]);
            assert!(!repositories.found().contains(&"f theirs".to_string()), "{command}");
        }
        git(worker, &["revert", "--no-commit", &theirs]);
        assert!(repositories.found().contains(&"f theirs".to_string()), "revert");
        git(worker, &["revert", "--abort"]);

        // Something else in such a file's place is never waited for: nobody can tell what's there.
        let file = worker.join(".git/MERGE_HEAD");
        nix::unistd::mkfifo(&file, nix::sys::stat::Mode::S_IRWXU).unwrap();
        assert!(commits(worker, &repositories.source).is_err());
        std::fs::remove_file(&file).unwrap();
        std::fs::write(&file, "--output=/tmp/x\n").unwrap();
        assert!(commits(worker, &repositories.source).is_err());
    }

    #[test]
    fn a_linked_worktrees_commits_are_listed() {
        let repositories = Repositories::new(|_| {});
        let other = repositories.root.join("other");
        git(
            &repositories.worker,
            &["worktree", "add", "-q", "--detach", other.to_str().unwrap()],
        );
        commit(&other, "f", "in a worktree");
        assert_eq!(repositories.found(), ["f in a worktree"]);
    }

    #[test]
    fn a_submodules_commits_and_stashes_are_listed() {
        let repositories = Repositories::new(|_| {});
        let worker = &repositories.worker;
        let library = worker.join("libs/one");
        commit(&library, "f", "inside");
        std::fs::write(library.join("f"), "x").unwrap();
        git(&library, &["stash", "push", "-qm", "later"]);
        // Shipped by its commit, whose own repository nobody pushed.
        let listed = [
            "in submodule libs/one: f inside",
            "in submodule libs/one: stash: On main: later",
        ];
        let found = repositories.found();
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0], listed[0]);
        assert!(found[1].starts_with("in submodule libs/one: stash: "), "{found:?}");
        // Also once it isn't checked out, and its settings name a folder that's gone.
        std::fs::remove_dir_all(&library).unwrap();
        assert_eq!(repositories.found(), found);
        // And one that has its Git folder in itself.
        git(worker, &["init", "-q", "-b", "main", "own"]);
        commit(&worker.join("own"), "f", "nested");
        git(worker, &["add", "own"]);
        let found = repositories.found();
        assert!(found.contains(&"in submodule own: f nested".to_string()), "{found:?}");
    }
}
