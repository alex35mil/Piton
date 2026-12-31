//! Git's control files: what decides which programs Git runs. A sandboxed agent that could write them would make the
//! next Git command on the host (the user's shell, an editor plugin, the daemon) run its code as the user: hooks, and
//! `core.hooksPath`, `core.fsmonitor`, `core.pager` in the configuration, and `commondir`, which points Git at another
//! git directory whose hooks and configuration it then uses. Everything else in `.git` (objects, refs, the index, logs)
//! stays writable, so commits, branches, fetches, and pushes work in the sandbox.
//!
//! Inside any `.git` folder of a launch's checkouts, at any depth: `hooks/` and what's in it, `config`,
//! `config.worktree`, and `commondir`. These name children of a folder called `.git`, so a linked worktree's `.git`
//! file can still be created anywhere (`git worktree add`). The checkout's own top-level `.git` can't be removed,
//! renamed, or replaced. When a checkout's `.git` is a file (a linked worktree or a submodule) or a link, it can't be
//! changed, and the git directory it shares is covered the same way, as is a linked worktree's own folder in there; the
//! launch keeps those directories in their place (`launch/sandbox/resolve.rs`).
//!
//! Not covered: a `.git` entry created below the checkout's top level, which makes Git run in that folder use whatever
//! git directory it names. Denying it would also break `git worktree add` and checking out initialized submodules,
//! which create such `.git` files; Claude Code leaves it open too. (`git clone` and `git init` into the checkout already
//! fail: they write a new `.git/config`.) Nor the git directories Git keeps inside `.git` for other linked worktrees (`worktrees/<id>/`, which
//! `git worktree add` writes) and submodules (`modules/<name>/`, which `git submodule update` writes): a planted file
//! there runs only when Git runs in that worktree or submodule. See "Agent access" in docs/design.md.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const DOT_GIT: &str = ".git";
/// The entries of a git directory that decide what Git runs.
const CONTROL_FILES: [&str; 3] = ["config", "config.worktree", "commondir"];
const HOOKS: &str = "hooks";

/// The checkouts and git directories one launch protects: canonical, absolute.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitControl {
    /// The launch's checkout and its source (the same folder outside workers).
    pub checkouts: Vec<PathBuf>,
    /// The git directories of a checkout whose `.git` is a file or a link: the one it shares (`git rev-parse
    /// --git-common-dir`: a linked worktree's main repository, a submodule's folder in its superproject) and its own
    /// (`--git-dir`: a linked worktree's folder in there).
    pub git_dirs: Vec<PathBuf>,
}

/// A checkout whose git directory can't be determined, so nothing could close it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownGitDir {
    pub checkout: PathBuf,
    pub reason: String,
}

impl GitControl {
    /// The checkouts' Git control, with each checkout's git directories when its `.git` is a file or a link. Read
    /// with hooks and fsmonitor off: the daemon runs this on the host, in a checkout an agent may have written.
    pub fn of(checkouts: &[&Path]) -> Result<Self, UnknownGitDir> {
        let mut unique: Vec<PathBuf> = Vec::new();
        for checkout in checkouts {
            if !unique.iter().any(|c| c == checkout) {
                unique.push(checkout.to_path_buf());
            }
        }
        let mut git_dirs: Vec<PathBuf> = Vec::new();
        for checkout in &unique {
            let dirs = dirs_elsewhere(checkout).map_err(|reason| UnknownGitDir {
                checkout: checkout.clone(),
                reason,
            })?;
            for dir in dirs {
                // A checkout's own `.git` folder is covered already.
                if !git_dirs.contains(&dir) && !unique.iter().any(|c| dir == c.join(DOT_GIT)) {
                    git_dirs.push(dir);
                }
            }
        }
        Ok(Self {
            checkouts: unique,
            git_dirs,
        })
    }

    /// Whether writing `path` (canonical, absolute) is denied.
    pub fn covers(&self, path: &Path) -> bool {
        self.checkouts.iter().any(|checkout| covers_in_checkout(checkout, path))
            || self.git_dirs.iter().any(|dir| covers_git_dir(dir, path))
    }

    /// The Seatbelt rules: write denies, every name in any case (APFS is case-insensitive by default, so `.GIT/HOOKS`
    /// is `.git/hooks`).
    pub fn seatbelt_rules(&self) -> Vec<String> {
        let dot_git = any_case(DOT_GIT);
        let hooks = any_case(HOOKS);
        let files = CONTROL_FILES.iter().map(|f| any_case(f)).collect::<Vec<_>>().join("|");
        let mut rules = Vec::new();
        for checkout in &self.checkouts {
            let root = regex_escape(&checkout.to_string_lossy());
            // The checkout's own `.git`, file or folder, as an entry: not removed, renamed, or replaced.
            rules.push(format!("(deny file-write* (regex #\"^{root}/{dot_git}$\"))"));
            // Any `.git` folder below it: its hooks and control files.
            rules.push(format!(
                "(deny file-write* (regex #\"^{root}/(.+/)?{dot_git}/{hooks}(/|$)\"))"
            ));
            rules.push(format!(
                "(deny file-write* (regex #\"^{root}/(.+/)?{dot_git}/({files})$\"))"
            ));
        }
        for dir in &self.git_dirs {
            let root = regex_escape(&dir.to_string_lossy());
            rules.push(format!("(deny file-write* (regex #\"^{root}/{hooks}(/|$)\"))"));
            rules.push(format!("(deny file-write* (regex #\"^{root}/({files})$\"))"));
        }
        rules
    }
}

/// Which of Git's control entries a refused write named: what the block cost, and the silence entry for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitControlEntry {
    /// `config`: an upstream setting, a remote, a deleted branch's section.
    Config,
    /// `config.worktree`.
    ConfigWorktree,
    /// `commondir`.
    Commondir,
    /// `hooks/` or what's in it.
    Hooks,
    /// The checkout's `.git` itself, renamed, removed, or replaced.
    GitDir,
}

impl GitControlEntry {
    /// The entry a path Git's control rule refused names, read from its last components (any case): `.git` itself,
    /// `<git dir>/hooks/...`, or `<git dir>/config` and the other control files. The git directory is a `.git`
    /// folder or a shared one, so only the names after it are read. `None` for a path that names none of them.
    pub fn of(path: &Path) -> Option<Self> {
        let names: Vec<String> = path.iter().map(|n| n.to_string_lossy().to_lowercase()).collect();
        if names.last().is_some_and(|n| n == DOT_GIT) {
            return Some(Self::GitDir);
        }
        // `hooks` as a direct child of a `.git` folder (a shared git directory is one too), with anything below it; a
        // checkout folder named `hooks` isn't.
        let in_hooks = names.windows(2).any(|pair| pair[0] == DOT_GIT && pair[1] == HOOKS);
        if in_hooks {
            return Some(Self::Hooks);
        }
        match names.last().map(String::as_str) {
            Some("config") => Some(Self::Config),
            Some("config.worktree") => Some(Self::ConfigWorktree),
            Some("commondir") => Some(Self::Commondir),
            Some(_) | None => None,
        }
    }
}

/// Inside `checkout`: its own `.git` entry, or a control entry of any `.git` folder below it.
fn covers_in_checkout(checkout: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(checkout) else {
        return false;
    };
    let names: Vec<String> = relative
        .iter()
        .map(|name| name.to_string_lossy().to_lowercase())
        .collect();
    if names == [DOT_GIT] {
        return true;
    }
    names.iter().enumerate().any(|(at, name)| {
        name == DOT_GIT
            && match &names[at + 1..] {
                [first, ..] if first == HOOKS => true,
                [only] => CONTROL_FILES.contains(&only.as_str()),
                _ => false,
            }
    })
}

/// Inside a git directory: its hooks and control files.
fn covers_git_dir(dir: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(dir) else {
        return false;
    };
    let names: Vec<String> = relative
        .iter()
        .map(|name| name.to_string_lossy().to_lowercase())
        .collect();
    match names.as_slice() {
        [first, ..] if first == HOOKS => true,
        [only] => CONTROL_FILES.contains(&only.as_str()),
        _ => false,
    }
}

/// The git directories `checkout` uses elsewhere, from Git itself with nothing of the checkout's run. Empty when its
/// `.git` is a folder, or it has none.
fn dirs_elsewhere(checkout: &Path) -> Result<Vec<PathBuf>, String> {
    match checkout.join(DOT_GIT).symlink_metadata() {
        Ok(entry) if entry.is_dir() => return Ok(Vec::new()),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("can't look at its .git: {e}")),
    }
    ["--git-common-dir", "--git-dir"]
        .into_iter()
        .map(|which| {
            let dir = crate::project::git::read(checkout, &["rev-parse", "--path-format=absolute", which])?;
            std::fs::canonicalize(&dir).map_err(|e| format!("can't find {dir}: {e}"))
        })
        .collect()
}

/// A name as a regex matching it in any case: `.git` becomes `\.[gG][iI][tT]`.
fn any_case(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            c if c.is_ascii_alphabetic() => format!("[{}{}]", c.to_ascii_lowercase(), c.to_ascii_uppercase()),
            '.' => "\\.".into(),
            c => c.to_string(),
        })
        .collect()
}

/// A path as a literal inside a Seatbelt regex (`#"..."`).
fn regex_escape(path: &str) -> String {
    let mut out = String::new();
    for c in path.chars() {
        if "\\.^$*+?()[]{}|".contains(c) || c == '"' {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control() -> GitControl {
        GitControl {
            checkouts: vec!["/u/p/repo".into()],
            git_dirs: vec!["/u/p/main/.git".into()],
        }
    }

    /// A refused path names the entry it is, so the notice says what Git skipped.
    #[test]
    fn names_the_entry_a_refused_path_is() {
        let of = |p: &str| GitControlEntry::of(Path::new(p));
        assert_eq!(of("/u/p/repo/.git/config"), Some(GitControlEntry::Config));
        assert_eq!(of("/u/p/repo/.GIT/CONFIG"), Some(GitControlEntry::Config));
        assert_eq!(
            of("/u/p/repo/.git/config.worktree"),
            Some(GitControlEntry::ConfigWorktree)
        );
        assert_eq!(of("/u/p/repo/.git/commondir"), Some(GitControlEntry::Commondir));
        assert_eq!(of("/u/p/repo/.git/hooks/pre-commit"), Some(GitControlEntry::Hooks));
        assert_eq!(of("/u/p/repo/.git/hooks"), Some(GitControlEntry::Hooks));
        assert_eq!(of("/u/p/main/.git/hooks/x"), Some(GitControlEntry::Hooks));
        assert_eq!(of("/u/p/repo/.git"), Some(GitControlEntry::GitDir));
        // A checkout named `hooks`: its `.git/config` is still the configuration.
        assert_eq!(of("/u/p/hooks/.git/config"), Some(GitControlEntry::Config));
        assert_eq!(of("/u/hooks/repo/.git/hooks/x"), Some(GitControlEntry::Hooks));
        assert_eq!(of("/u/p/repo/src/a.rs"), None);
    }

    #[test]
    fn covers_what_decides_what_git_runs() {
        let g = control();
        let c = |p: &str| g.covers(Path::new(p));
        for denied in [
            "/u/p/repo/.git",
            "/u/p/repo/.git/hooks",
            "/u/p/repo/.git/hooks/post-merge",
            "/u/p/repo/.git/config",
            "/u/p/repo/.git/config.worktree",
            "/u/p/repo/.git/commondir",
            // Other case: APFS is case-insensitive.
            "/u/p/repo/.GIT/Hooks/pre-commit",
            "/u/p/repo/.git/CONFIG",
            // Any `.git` folder below the checkout: a nested repository, a submodule's own.
            "/u/p/repo/vendor/lib/.git/config",
            "/u/p/repo/vendor/lib/.git/hooks/x",
            // The shared git directory of a checkout whose `.git` is a file.
            "/u/p/main/.git/config",
            "/u/p/main/.git/hooks/post-merge",
            "/u/p/main/.git/commondir",
        ] {
            assert!(c(denied), "{denied}");
        }
        for allowed in [
            "/u/p/repo/.git/index",
            "/u/p/repo/.git/HEAD",
            "/u/p/repo/.git/refs/heads/main",
            "/u/p/repo/.git/objects/ab/cdef",
            "/u/p/repo/.git/info/exclude",
            "/u/p/repo/.git/config.lock2",
            "/u/p/repo/.git/hooksx",
            // A linked worktree's own folder in the git directory: `git worktree add` writes `commondir` there.
            "/u/p/repo/.git/worktrees/rebase/commondir",
            "/u/p/repo/.git/worktrees/rebase/HEAD",
            // A submodule's git directory inside the superproject's (`git submodule update` writes it); a documented
            // limit, like the linked worktrees' folders.
            "/u/p/repo/.git/modules/lib/config",
            "/u/p/repo/.git/modules/lib/hooks/post-checkout",
            // A linked worktree's `.git` file inside the checkout (the `/pr` rebase's scratch worktree).
            "/u/p/repo/.piton/.local/pull-requests/1/rebase/.git",
            "/u/p/repo/src/.git",
            "/u/p/repo/src/main.rs",
            "/u/p/main/.git/index",
            "/u/p/main/.git/worktrees/w/commondir",
            "/u/p/other/.git/config",
        ] {
            assert!(!c(allowed), "{allowed}");
        }
    }

    #[test]
    /// The rules `cli/tests/probe/protected.sh` checks on the host.
    fn seatbelt_rules() {
        let g = GitControl {
            checkouts: vec!["/u/re.po".into()],
            git_dirs: vec!["/u/main/.git".into()],
        };
        assert_eq!(
            g.seatbelt_rules(),
            [
                r#"(deny file-write* (regex #"^/u/re\.po/\.[gG][iI][tT]$"))"#,
                r#"(deny file-write* (regex #"^/u/re\.po/(.+/)?\.[gG][iI][tT]/[hH][oO][oO][kK][sS](/|$)"))"#,
                r#"(deny file-write* (regex #"^/u/re\.po/(.+/)?\.[gG][iI][tT]/([cC][oO][nN][fF][iI][gG]|[cC][oO][nN][fF][iI][gG]\.[wW][oO][rR][kK][tT][rR][eE][eE]|[cC][oO][mM][mM][oO][nN][dD][iI][rR])$"))"#,
                r#"(deny file-write* (regex #"^/u/main/\.git/[hH][oO][oO][kK][sS](/|$)"))"#,
                r#"(deny file-write* (regex #"^/u/main/\.git/([cC][oO][nN][fF][iI][gG]|[cC][oO][nN][fF][iI][gG]\.[wW][oO][rR][kK][tT][rR][eE][eE]|[cC][oO][mM][mM][oO][nN][dD][iI][rR])$"))"#,
            ]
        );
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A linked worktree's checkout covers the repository it shares; a plain checkout has nothing to share.
    #[test]
    fn a_linked_worktree_covers_its_shared_git_directory() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let main = root.join("main");
        std::fs::create_dir_all(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        git(
            &main,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "i",
            ],
        );
        let linked = root.join("linked");
        git(&main, &["worktree", "add", "-q", "--detach", linked.to_str().unwrap()]);

        let plain = GitControl::of(&[&main, &main]).unwrap();
        assert_eq!(plain.checkouts, std::slice::from_ref(&main));
        assert!(plain.git_dirs.is_empty());

        // A `.git` that's a link shares what it points to.
        let by_link = root.join("by-link");
        std::fs::create_dir_all(&by_link).unwrap();
        std::os::unix::fs::symlink(main.join(".git"), by_link.join(".git")).unwrap();
        assert_eq!(GitControl::of(&[&by_link]).unwrap().git_dirs, [main.join(".git")]);

        // No repository has nothing to share; a `.git` file that leads nowhere is an error that names the checkout.
        let bare = root.join("bare");
        std::fs::create_dir_all(&bare).unwrap();
        assert!(GitControl::of(&[&bare]).unwrap().git_dirs.is_empty());
        std::fs::write(bare.join(".git"), "gitdir: /nonexistent/worktrees/x\n").unwrap();
        assert_eq!(GitControl::of(&[&main, &bare]).unwrap_err().checkout, bare);

        let g = GitControl::of(&[&linked]).unwrap();
        assert_eq!(g.git_dirs, [main.join(".git"), main.join(".git/worktrees/linked")]);
        // Its own folder there is covered like the shared one; another worktree's isn't.
        assert!(g.covers(&main.join(".git/worktrees/linked/commondir")));
        assert!(!g.covers(&main.join(".git/worktrees/linked/HEAD")));
        assert!(!g.covers(&main.join(".git/worktrees/other/commondir")));
        let both = GitControl::of(&[&main, &linked]).unwrap();
        assert_eq!(both.git_dirs, [main.join(".git/worktrees/linked")]);
        assert!(g.covers(&main.join(".git/hooks/post-checkout")));
        assert!(g.covers(&linked.join(".git")), "the worktree's pointer file");
        assert!(!g.covers(&main.join(".git/refs/heads/x")));
    }
}
