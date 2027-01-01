//! Work that isn't committed inside a checkout's submodules, which Git's own `status` would find by running in each of
//! them under that repository's settings. Here Git runs with the checkout's own settings instead ([`super::git`]) and
//! takes only the submodule's index, objects, and files.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use super::git;

/// The mode of a submodule's entry in an index.
const SUBMODULE: &str = "160000";

/// Which work counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Counted {
    /// All of it: it would be lost.
    Everything,
    /// What `git status` in the checkout shows: a submodule may be set to be ignored (`submodule.<name>.ignore`).
    Shown,
}

/// What `submodule.<name>.ignore` leaves out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ignored {
    Nothing,
    /// `untracked`
    NewFiles,
    /// `dirty`
    Work,
    /// `all`: also that it's at another commit.
    Everything,
}

/// A repository whose submodules are looked at.
struct Repository<'a> {
    /// The checkout everything is in.
    checkout: &'a Path,
    folder: PathBuf,
    /// Its parts, as Git's environment names them: none for the checkout itself.
    parts: Vec<(&'static str, PathBuf)>,
}

/// The submodules of `checkout` with changed, staged, or new files, or with such a submodule inside: their paths.
pub(super) fn with_work(checkout: &Path, counted: Counted) -> Result<Vec<String>, String> {
    let folder = checkout
        .canonicalize()
        .map_err(|e| format!("{}: {e}", checkout.display()))?;
    let checkout = Repository {
        checkout: &folder,
        folder: folder.clone(),
        parts: Vec::new(),
    };
    let ignored = match counted {
        Counted::Everything => HashMap::new(),
        Counted::Shown => ignored(&folder),
    };
    let mut found = Vec::new();
    for (path, submodule) in checkout.submodules()? {
        let ignored = ignored.get(&path).copied().unwrap_or(Ignored::Nothing);
        if submodule
            .has_work(ignored)
            .map_err(|e| format!("submodule {path}: {e}"))?
        {
            found.push(path);
        }
    }
    Ok(found)
}

/// The Git folders of `checkout`'s checked-out submodules, nested ones too, wherever each one's `.git` says it is.
pub(super) fn git_folders(checkout: &Path) -> Result<Vec<PathBuf>, String> {
    fn add(repository: &Repository<'_>, found: &mut Vec<PathBuf>) -> Result<(), String> {
        for (path, submodule) in repository.submodules()? {
            let folder = git::read(&submodule.folder, &["rev-parse", "--absolute-git-dir"])
                .map_err(|e| format!("submodule {path}: {e}"))?;
            found.push(PathBuf::from(folder));
            add(&submodule, found)?;
        }
        Ok(())
    }
    let folder = checkout
        .canonicalize()
        .map_err(|e| format!("{}: {e}", checkout.display()))?;
    let mut found = Vec::new();
    let repository = Repository {
        checkout: &folder,
        folder: folder.clone(),
        parts: Vec::new(),
    };
    add(&repository, &mut found)?;
    Ok(found)
}

/// The submodules of `checkout` that are set never to show as changed on disk, at another commit either
/// (`ignore = all`), nor when their folder is gone: the daemon's Git lists those, since it's told on the command line what to ignore.
pub(super) fn hidden(checkout: &Path) -> HashSet<String> {
    ignored(checkout)
        .into_iter()
        .filter(|(_, ignored)| *ignored == Ignored::Everything)
        .map(|(path, _)| path)
        .collect()
}

/// What each submodule of `checkout` is set to leave out, by its path: in `.gitmodules`, or the settings, which win, or
/// for all that say nothing themselves (`diff.ignoreSubmodules`).
fn ignored(checkout: &Path) -> HashMap<String, Ignored> {
    if !checkout.join(".gitmodules").is_file() {
        return HashMap::new();
    }
    let file = format!("--file={}", checkout.join(".gitmodules").display());
    let read = |args: &[&str]| -> Vec<(String, String, String)> {
        // None set, or unreadable: then nothing is left out.
        let output = git::text(checkout, args).unwrap_or_default();
        // `submodule.<name>.<variable>\n<value>\0`
        let entry = |entry: &str| {
            let (key, value) = entry.split_once('\n')?;
            let (name, variable) = key.strip_prefix("submodule.")?.rsplit_once('.')?;
            Some((name.to_string(), variable.to_string(), value.to_string()))
        };
        output.split('\0').filter_map(entry).collect()
    };
    let committed = read(&[
        "config",
        "--null",
        &file,
        "--get-regexp",
        r"^submodule\..*\.(path|ignore)$",
    ]);
    let set = read(&["config", "--null", "--get-regexp", r"^submodule\..*\.ignore$"]);
    let (mut paths, mut levels) = (HashMap::new(), HashMap::new());
    for (name, variable, value) in committed.into_iter().chain(set) {
        match variable.as_str() {
            "path" => paths.insert(name, value),
            _ => levels.insert(name, value),
        };
    }
    let others = git::read(checkout, &["config", "--get", "diff.ignoreSubmodules"]).unwrap_or_default();
    paths
        .into_iter()
        .map(|(name, path)| {
            let ignored = match levels.get(&name).unwrap_or(&others).as_str() {
                "all" => Ignored::Everything,
                "dirty" => Ignored::Work,
                "untracked" => Ignored::NewFiles,
                _ => Ignored::Nothing,
            };
            (path, ignored)
        })
        .collect()
}

impl Repository<'_> {
    fn git(&self, args: &[&str]) -> Result<String, String> {
        let parts: Vec<(&str, &Path)> = self.parts.iter().map(|(name, path)| (*name, path.as_path())).collect();
        git::in_submodule(self.checkout, &self.folder, args, &parts)
            .map(|out| String::from_utf8_lossy(&out).into_owned())
    }

    /// The submodules in its index that are checked out, with their paths in it.
    fn submodules(&self) -> Result<Vec<(String, Repository<'_>)>, String> {
        let mut found = Vec::new();
        // `<mode> <object> <stage>\t<path>`
        for entry in self.git(&["ls-files", "--stage", "-z"])?.split('\0') {
            let Some((fields, path)) = entry.split_once('\t') else {
                continue;
            };
            let folder = self.folder.join(path);
            let checked_out = folder.join(".git").symlink_metadata().is_ok();
            // One a merge left unresolved is listed once per side.
            let seen = found.iter().any(|(name, _)| name == path);
            if fields.starts_with(SUBMODULE) && checked_out && !seen {
                found.push((path.to_string(), self.submodule(&folder)?));
            }
        }
        Ok(found)
    }

    fn submodule(&self, folder: &Path) -> Result<Repository<'_>, String> {
        let folder = folder
            .canonicalize()
            .map_err(|e| format!("{}: {e}", folder.display()))?;
        // Always deeper, so this ends, and never what a symlink leads to.
        if folder == self.folder || !folder.starts_with(&self.folder) {
            return Err(format!("{} isn't in {}", folder.display(), self.folder.display()));
        }
        // Where things are: Git runs nothing for these.
        let part = |repository: &Path, args: &[&str]| {
            git::read(repository, &[&["rev-parse"], args].concat()).map(|path| repository.join(path))
        };
        let parts = vec![
            // The checkout's settings, which agents can't write, never the submodule's.
            ("GIT_DIR", part(self.checkout, &["--absolute-git-dir"])?),
            ("GIT_WORK_TREE", folder.clone()),
            ("GIT_INDEX_FILE", part(&folder, &["--git-path", "index"])?),
            ("GIT_OBJECT_DIRECTORY", part(&folder, &["--git-path", "objects"])?),
        ];
        Ok(Repository {
            checkout: self.checkout,
            folder,
            parts,
        })
    }

    fn has_work(&self, ignored: Ignored) -> Result<bool, String> {
        let new_files = || match ignored {
            Ignored::Nothing => self.has_new_files(),
            Ignored::NewFiles | Ignored::Work | Ignored::Everything => Ok(false),
        };
        match ignored {
            Ignored::Work | Ignored::Everything => return Ok(false),
            Ignored::Nothing | Ignored::NewFiles => {}
        }
        let head = match git::read(&self.folder, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]) {
            Ok(head) => head,
            // No commit yet: everything in the index is new.
            Err(_) => return Ok(!self.git(&["ls-files", "-z"])?.is_empty() || new_files()?),
        };
        if !self
            .git(&["diff", "--cached", "--name-only", "-z", &head, "--"])?
            .is_empty()
            || !self.git(&["diff", "--name-only", "-z", "--"])?.is_empty()
            || new_files()?
        {
            return Ok(true);
        }
        for (path, submodule) in self.submodules()? {
            if submodule.has_work(ignored).map_err(|e| format!("{path}: {e}"))? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether it has files that are neither in its index nor ignored, by the user's file, its own `info/exclude`, or its
    /// `.gitignore` files.
    fn has_new_files(&self) -> Result<bool, String> {
        // Not `--exclude-standard`: that would take the checkout's `info/exclude` for the submodule's.
        let mut args = vec!["ls-files", "-z", "--others", "--exclude-per-directory=.gitignore"];
        let own = git::read(&self.folder, &["rev-parse", "--git-path", "info/exclude"])?;
        let own = Some(self.folder.join(own)).filter(|file| file.is_file());
        // The later wins, as in Git.
        let files: Vec<String> = [users_ignore_file(&self.folder, self.checkout), own]
            .into_iter()
            .flatten()
            .map(|file| format!("--exclude-from={}", file.display()))
            .collect();
        args.extend(files.iter().map(String::as_str));
        Ok(!self.git(&args)?.is_empty())
    }
}

/// The user's own file of ignored names (`core.excludesFile`) for the submodule at `folder`, when there's one. The
/// checkout may have another, also by the user's settings for it alone, which says nothing about its submodules.
fn users_ignore_file(folder: &Path, checkout: &Path) -> Option<PathBuf> {
    let file = match git::users_path(folder, checkout, "core.excludesFile") {
        Some(file) => file,
        None => std::env::var_os("XDG_CONFIG_HOME")
            .filter(|folder| !folder.is_empty())
            .map_or_else(|| crate::config::home().join(".config"), PathBuf::from)
            .join("git/ignore"),
    };
    file.is_file().then_some(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The project's settings don't say what a submodule ignores, nor do files they include.
    #[test]
    fn ignored_names_are_the_users_for_the_submodule() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let checkout = root.join("checkout");
        let folder = checkout.join("library");
        for path in [&checkout, &folder] {
            std::fs::create_dir_all(path).unwrap();
            git::read(path, &["init", "-q"]).unwrap();
        }
        std::fs::write(root.join("projects"), "generated\n").unwrap();
        let users = users_ignore_file(&folder, &checkout);
        for path in [&checkout, &folder] {
            let file = root.join("projects");
            git::read(path, &["config", "core.excludesFile", file.to_str().unwrap()]).unwrap();
            assert_eq!(users_ignore_file(&folder, &checkout), users);
        }
    }
}
