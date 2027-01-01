//! The uncommitted work of a clone's linked worktrees (`git worktree add`) that goes with the clone. What's staged in one is
//! kept in the clone's Git folder, wherever the worktree is. Its files go too when it's inside the clone, which the clone's
//! own status doesn't show when Git ignores the place. Its commits are `only_here.rs`'s.

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
};

use super::{
    git,
    leftovers::{ChangedFile, FileChange, changes},
    only_here, untrusted_text,
};

/// Git's name for a tree with nothing in it: what a worktree without a commit is compared with.
const NO_FILES: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// What's found in them.
#[derive(Default)]
pub(super) struct Linked {
    /// Of those inside the clone, by their paths in it.
    pub inside: Vec<ChangedFile>,
    /// The Git folders of those inside the clone, and of their submodules: what's staged there is theirs.
    pub inside_folders: Vec<PathBuf>,
    /// Staged in those elsewhere, by the worktree's path and the file's.
    pub staged: Vec<ChangedFile>,
    /// Tells what's staged in those elsewhere from any other content: Git's own lines, with each file's hash.
    pub content: Vec<Vec<u8>>,
}

/// The work of the linked worktrees of the clone at `worker`, whose Git folder is `own`, and of its submodules'
/// (`modules`).
pub(super) fn work(worker: &Path, own: &Path, modules: &[PathBuf]) -> Result<Linked, String> {
    let mut linked = Linked::default();
    for repository in std::iter::once(own).chain(modules.iter().map(PathBuf::as_path)) {
        for folder in folders(&repository.join("worktrees"))? {
            linked
                .add(worker, &folder)
                .map_err(|e| format!("linked worktree {}: {e}", folder.display()))?;
        }
    }
    Ok(linked)
}

/// The Git folder of each worktree in `worktrees`.
pub(super) fn folders(worktrees: &Path) -> Result<Vec<PathBuf>, String> {
    let failed = |e: std::io::Error| format!("{}: {e}", worktrees.display());
    let entries = match std::fs::read_dir(worktrees) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(failed(e)),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(failed)?;
        if entry.file_type().map_err(failed)?.is_dir() {
            found.push(entry.path());
        }
    }
    found.sort();
    Ok(found)
}

impl Linked {
    /// Adds the worktree whose Git folder is `folder`.
    fn add(&mut self, worker: &Path, folder: &Path) -> Result<(), String> {
        let named = untrusted_text(&folder.join("gitdir"), 64 * 1024).map_err(|e| e.to_string())?;
        // The path of the `.git` file in it, which may be written from this folder.
        let place = named.and_then(|text| Some(folder.join(text.trim_end_matches('\n')).parent()?.to_path_buf()));
        // A worktree whose files are gone still has what was staged.
        let place = place.map(|place| place.canonicalize().unwrap_or(place));
        if let Some(place) = &place
            && let Ok(inside) = place.strip_prefix(worker)
            && place.join(".git").is_file()
        {
            let within = |path: String| inside.join(path).to_string_lossy().into_owned();
            self.inside.extend(changes(place)?.into_iter().map(|file| ChangedFile {
                path: within(file.path),
                change: file.change,
            }));
            only_here::collect_modules(&folder.join("modules"), &mut self.inside_folders)?;
            self.inside_folders.push(folder.to_path_buf());
            return Ok(());
        }
        let shown = format!("worktree {}", place.as_deref().unwrap_or(folder).display());
        self.add_staged(folder, &shown)?;
        let modules = folder.join("modules");
        let mut submodules = Vec::new();
        only_here::collect_modules(&modules, &mut submodules)?;
        for submodule in submodules {
            let name = submodule.strip_prefix(&modules).unwrap_or(&submodule).display();
            self.add_staged(&submodule, &format!("{shown}, submodule {name}"))?;
        }
        Ok(())
    }

    /// Adds what's staged in the repository or worktree whose Git folder is `folder`, `shown` as this.
    fn add_staged(&mut self, folder: &Path, shown: &str) -> Result<(), String> {
        // Without an index, as after `--no-checkout`, nothing was staged.
        if !has_index(folder)? {
            return Ok(());
        }
        let head = match git::in_git_folder(folder, &["rev-parse", "--verify", "--quiet", "HEAD"], b"") {
            Ok(_) => "HEAD",
            Err(_) => NO_FILES,
        };
        let args = [
            "diff-index",
            "--cached",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "-z",
            head,
        ];
        let staged = git::in_git_folder(folder, &args, b"")?;
        if staged.is_empty() {
            return Ok(());
        }
        self.staged
            .extend(raw_files(&staged).into_iter().map(|(path, change)| ChangedFile {
                path: format!("staged in {shown}: {path}"),
                change,
            }));
        self.content.push(staged);
        Ok(())
    }
}

fn has_index(folder: &Path) -> Result<bool, String> {
    let index = folder.join("index");
    match index.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", index.display())),
    }
}

/// Everything in the index of the Git folder `folder`, each file with its content's hash: staging another version changes it,
/// also when the file and its times stay as they are.
pub(super) fn index(folder: &Path) -> Result<Vec<u8>, String> {
    match has_index(folder)? {
        true => git::in_git_folder(folder, &["ls-files", "--stage", "-z"], b""),
        false => Ok(Vec::new()),
    }
}

/// `git diff-index --raw -z`: `:<modes> <hashes> <letter>`, then the path.
fn raw_files(out: &[u8]) -> Vec<(String, FileChange)> {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let fields: Vec<&[u8]> = out.split(|byte| *byte == 0).filter(|field| !field.is_empty()).collect();
    let (files, _) = fields.as_chunks::<2>();
    let change = |line: &[u8]| match line
        .rsplit(|byte| *byte == b' ')
        .next()
        .and_then(|letter| letter.first())
    {
        Some(b'A') => FileChange::New,
        Some(b'D') => FileChange::Deleted,
        Some(b'U') => FileChange::Conflicted,
        Some(_) | None => FileChange::Changed,
    };
    files.iter().map(|[line, path]| (text(path), change(line))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{deletion::Agreed, leftovers::leftovers};

    struct Clone {
        dir: tempfile::TempDir,
        worker: PathBuf,
    }

    impl Clone {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let worker = root.join("fix");
            std::fs::create_dir(&worker).unwrap();
            let clone = Self { dir, worker };
            clone.git(&["init", "-q", "-b", "main"]);
            std::fs::write(clone.worker.join("f"), "1").unwrap();
            std::fs::write(clone.worker.join(".gitignore"), ".worktrees/\n").unwrap();
            clone.git(&["add", "."]);
            clone.git(&["commit", "-qm", "one"]);
            clone.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
            clone
        }

        fn git(&self, args: &[&str]) {
            self.git_in(&self.worker, args);
        }

        fn git_in(&self, dir: &Path, args: &[&str]) {
            let settings = [
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "protocol.file.allow=always",
            ];
            let ran = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(settings)
                .args(args)
                .status();
            assert!(ran.unwrap().success(), "{args:?}");
        }

        fn worktree(&self, at: &Path) {
            self.git(&["worktree", "add", "-q", "--detach", at.to_str().unwrap()]);
        }

        fn shown(&self) -> Vec<String> {
            leftovers(&self.worker, Path::new("/nowhere")).lines()
        }
    }

    /// Staged, then undone in the file: the clone's Git folder has the only copy.
    #[test]
    fn work_staged_in_a_worktree_elsewhere_is_listed() {
        let clone = Clone::new();
        let other = clone.dir.path().canonicalize().unwrap().join("other");
        clone.worktree(&other);
        assert_eq!(clone.shown(), [""; 0], "nothing in it");
        std::fs::write(other.join("f"), "staged").unwrap();
        assert_eq!(clone.shown(), [""; 0], "a file there stays");
        clone.git_in(&other, &["add", "f"]);
        std::fs::write(other.join("f"), "1").unwrap();
        let line = format!(" M staged in worktree {}: f", other.display());
        assert_eq!(clone.shown(), ["Uncommitted changes:", &line]);

        // Something else staged in the same file isn't what was shown.
        let seen = leftovers(&clone.worker, Path::new("/nowhere")).seen(true);
        std::fs::write(other.join("f"), "staged again").unwrap();
        clone.git_in(&other, &["add", "f"]);
        std::fs::write(other.join("f"), "1").unwrap();
        let now = leftovers(&clone.worker, Path::new("/nowhere"));
        assert!(!crate::project::deletion::Agreed::Shown(seen).covers(&now));
        // Also once the worktree's files are gone.
        std::fs::remove_dir_all(&other).unwrap();
        assert_eq!(clone.shown(), ["Uncommitted changes:", &line]);
    }

    #[test]
    fn a_worktree_git_ignores_inside_the_worker_is_listed() {
        let clone = Clone::new();
        let inside = clone.worker.join(".worktrees/one");
        clone.worktree(&inside);
        assert_eq!(clone.shown(), [""; 0]);
        std::fs::write(inside.join("f"), "2").unwrap();
        std::fs::write(inside.join("new"), "2").unwrap();
        assert_eq!(
            clone.shown(),
            ["Uncommitted changes:", " M .worktrees/one/f", "?? .worktrees/one/new"]
        );
        let seen = leftovers(&clone.worker, Path::new("/nowhere")).seen(false);
        std::fs::write(inside.join("new"), "another").unwrap();
        let now = leftovers(&clone.worker, Path::new("/nowhere"));
        assert!(
            !crate::project::deletion::Agreed::Shown(seen).covers(&now),
            "an edit to it"
        );
    }

    /// Stages `text` as the file `f` of the checkout at `dir`, whose own `f` stays as it is, as `git add -e` does.
    fn stage(clone: &Clone, dir: &Path, text: &str) {
        let version = clone.dir.path().join("version");
        std::fs::write(&version, text).unwrap();
        let args = ["hash-object", "-w", "--no-filters", version.to_str().unwrap()];
        let id = git::read(dir, &args).unwrap();
        clone.git_in(dir, &["update-index", "--cacheinfo", &format!("100644,{id},f")]);
    }

    fn looked(clone: &Clone) -> crate::project::Leftovers {
        leftovers(&clone.worker, Path::new("/nowhere"))
    }

    /// The list and the files stay the same when another version is staged: the yes was for the first one.
    #[test]
    fn another_staged_version_is_a_change() {
        let clone = Clone::new();
        let inside = clone.worker.join(".worktrees/one");
        clone.worktree(&inside);
        for checkout in [&clone.worker, &inside] {
            std::fs::write(checkout.join("f"), "in the file").unwrap();
            stage(&clone, checkout, "staged");
            let before = looked(&clone);
            assert!(
                Agreed::Shown(before.seen(false)).covers(&looked(&clone)),
                "nothing changed"
            );
            stage(&clone, checkout, "staged another way");
            let now = looked(&clone);
            assert_eq!(before.lines(), now.lines());
            assert!(
                !Agreed::Shown(before.seen(false)).covers(&now),
                "{}",
                checkout.display()
            );
            assert!(Agreed::Shown(before.seen(true)).covers(&now), "an agent at work there");
        }
    }

    /// A linked worktree has its own copy of each submodule, whose Git folder is in the clone's.
    #[test]
    fn a_worktree_s_submodule_is_looked_at_too() {
        let clone = Clone::new();
        let root = clone.dir.path().canonicalize().unwrap();
        let (library, other) = (root.join("library"), root.join("other"));
        clone.git(&["init", "-q", "-b", "main", library.to_str().unwrap()]);
        std::fs::write(library.join("f"), "1").unwrap();
        clone.git_in(&library, &["add", "f"]);
        clone.git_in(&library, &["commit", "-qm", "library"]);
        clone.git(&["submodule", "--quiet", "add", library.to_str().unwrap(), "lib"]);
        clone.git(&["commit", "-qm", "submodule"]);
        clone.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        let inside = clone.worker.join(".worktrees/one");
        for at in [&inside, &other] {
            clone.worktree(at);
            clone.git_in(at, &["submodule", "--quiet", "update", "--init"]);
        }
        assert_eq!(clone.shown(), [""; 0]);

        std::fs::write(inside.join("lib/f"), "edited").unwrap();
        assert_eq!(clone.shown(), ["Uncommitted changes:", " M .worktrees/one/lib"]);
        let seen = looked(&clone).seen(false);
        stage(&clone, &inside.join("lib"), "staged");
        assert!(!Agreed::Shown(seen).covers(&looked(&clone)), "staged in the submodule");
        clone.git_in(&inside.join("lib"), &["reset", "-q", "--hard"]);
        assert_eq!(clone.shown(), [""; 0]);

        // Elsewhere, its files stay, and what's staged and committed in it goes.
        std::fs::write(other.join("lib/f"), "2").unwrap();
        assert_eq!(clone.shown(), [""; 0]);
        clone.git_in(&other.join("lib"), &["add", "f"]);
        let line = format!(" M staged in worktree {}, submodule lib: f", other.display());
        assert_eq!(clone.shown(), ["Uncommitted changes:", &line]);
        clone.git_in(&other.join("lib"), &["commit", "-qm", "only there"]);
        let shown = clone.shown();
        let commit = "in submodule lib of worktree other: only there";
        assert!(shown.iter().any(|line| line.ends_with(commit)), "{shown:?}");
    }

    #[test]
    fn a_worktree_git_can_t_read_is_said() {
        let clone = Clone::new();
        let other = clone.dir.path().join("other");
        clone.worktree(&other);
        std::fs::write(clone.worker.join(".git/worktrees/other/index"), "broken").unwrap();
        let shown = clone.shown();
        assert!(shown[0].starts_with("git status failed: linked worktree"), "{shown:?}");
        // One that was never checked out has nothing.
        clone.git(&[
            "worktree",
            "add",
            "-q",
            "--no-checkout",
            "--detach",
            clone.dir.path().join("bare").to_str().unwrap(),
        ]);
        std::fs::remove_dir_all(clone.worker.join(".git/worktrees/other")).unwrap();
        assert_eq!(clone.shown(), [""; 0]);
    }
}
