//! Where a settings file came from, read from the file system and Git: whether a project's local file is the user's own,
//! whether the settings of a folder above a project are in a Git repository, and whether any other file or folder is (fnox's,
//! `launch/fnox_files.rs`). Only this module asks; `crate::trust`
//! joins its answer with what the user decided into [`crate::config::KeptGrants`], which every resolution follows.
//!
//! When it can't tell, the answer is never "the user's own". When Git couldn't even be started, there's no answer
//! ([`GitNotRun`]): that passes, so nobody is asked to decide about the file because of it.

use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    fs::Metadata,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    process::{Command, Output},
};

use crate::{
    config::model::paths::{AGENTS_DIR, PITON_DIR},
    processes::open_files::explain,
    project::repository::SettingsSource,
};

/// A project's local files that can grant something, by their names in `.piton/`.
pub const LOCAL_FILES: [&str; 2] = ["config.local.toml", LOCAL_MCP];
pub const LOCAL_MCP: &str = "mcp.local.json";

/// Where a project's local file came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalOrigin {
    /// Git doesn't have it, and it's a file of its own.
    User,
    /// Followed, but not for what only the user's own files may set: a link to a place in no repository, or a file of a
    /// project without Git.
    Unverified,
    /// Git has it, or it leads into a repository.
    Repository,
    /// Git couldn't say. Read as the repository's, and looked at again the next time.
    Unknown,
}

/// Git couldn't be started, so nothing is known about the file.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("can't tell whether {} is your own, because Git couldn't run: {reason}", file.display())]
pub struct GitNotRun {
    pub file: PathBuf,
    pub reason: String,
}

/// How far back Git is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// The index and the last commit: cheap, for a look at something that was looked at before.
    Now,
    /// Every commit a branch, a remote's branch, a tag, or the reflog still leads to: for a file that may have left Git
    /// before Piton first saw it.
    History,
}

/// Where `checkout`'s local file `name` came from; `None` when there's no such file.
pub fn local_file(checkout: &Path, name: &str, home: &Path, reach: Reach) -> Result<Option<LocalOrigin>, GitNotRun> {
    let file = checkout.join(PITON_DIR).join(name);
    match file.symlink_metadata() {
        Ok(entry) => origin(checkout, name, home, reach, Some(&entry)).map(Some),
        Err(e) if absent(&e) => Ok(None),
        Err(_) => Ok(Some(LocalOrigin::Unknown)),
    }
}

/// What the local file `name`, which isn't there yet, will be once it's written.
pub fn new_local_file(checkout: &Path, name: &str, home: &Path, reach: Reach) -> Result<LocalOrigin, GitNotRun> {
    origin(checkout, name, home, reach, None)
}

/// The checkout's repository, and any around it: one can hold a file though a repository was made in its folder.
fn repositories<'a>(checkout: &'a Path, home: &'a Path) -> impl Iterator<Item = &'a Path> {
    let around = checkout.ancestors().skip(1).take_while(move |dir| *dir != home);
    std::iter::once(checkout).chain(around).filter(|dir| has_git(dir))
}

fn origin(
    checkout: &Path,
    name: &str,
    home: &Path,
    reach: Reach,
    entry: Option<&Metadata>,
) -> Result<LocalOrigin, GitNotRun> {
    let dir = checkout.join(PITON_DIR);
    if has_git(&dir) {
        return Ok(LocalOrigin::Repository);
    }
    let linked_dir = dir.symlink_metadata().is_ok_and(|m| m.is_symlink());
    let linked = linked_dir || entry.is_some_and(Metadata::is_symlink);
    if linked {
        let real = match entry {
            Some(_) => std::fs::canonicalize(dir.join(name)),
            None => std::fs::canonicalize(&dir),
        };
        let (Ok(target), Ok(inside)) = (real, std::fs::canonicalize(checkout)) else {
            return Ok(LocalOrigin::Unknown);
        };
        if target.starts_with(&inside) || in_repository(&target, home) {
            return Ok(LocalOrigin::Repository);
        }
    }
    let mut found = None;
    for repository in repositories(checkout, home) {
        let file = entry.map(|entry| (entry.dev(), entry.ino()));
        let has = git_has(repository, checkout, name, file, reach).map_err(|reason| GitNotRun {
            file: dir.join(name),
            reason,
        })?;
        match has {
            None => return Ok(LocalOrigin::Unknown),
            Some(true) => return Ok(LocalOrigin::Repository),
            Some(false) => found = Some(()),
        }
    }
    Ok(match found {
        Some(()) if !linked && has_git(checkout) => LocalOrigin::User,
        Some(()) | None => LocalOrigin::Unverified,
    })
}

/// The files whose change can change where a local file of `checkout` came from: the index and `HEAD` of its repository and
/// of each one around it.
pub fn git_state(checkout: &Path, home: &Path) -> Vec<PathBuf> {
    repositories(checkout, home)
        .flat_map(|repository| [(repository, "index"), (repository, "HEAD")])
        .filter_map(|(repository, name)| {
            let out = git(repository, &["rev-parse", "--path-format=absolute", "--git-path", name]).ok()?;
            let path = String::from_utf8_lossy(&out.stdout).trim_end_matches('\n').to_string();
            (out.status.success() && !path.is_empty()).then(|| PathBuf::from(path))
        })
        .collect()
}

/// Why nobody can tell where a folder's settings come from: a place that can't be looked at.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}: {reason}", path.display())]
pub struct SettingsUnclear {
    pub path: PathBuf,
    pub reason: String,
}

/// Where what `folder`, above a project, sets comes from when it's in a Git repository: its `.piton/`, `.agents/`, or
/// `.agents/skills/`, or what one of them, or a settings file, links to. None when it's in none. The home folder's own
/// repository doesn't count: the global files are in it too.
pub fn settings_source(folder: &Path, home: &Path) -> Option<Result<SettingsSource, SettingsUnclear>> {
    let piton = folder.join(PITON_DIR);
    let agents = folder.join(AGENTS_DIR);
    let files = ["config.toml", "mcp.json"].into_iter().chain(LOCAL_FILES);
    let looked_at: Vec<PathBuf> = files
        .map(|name| piton.join(name))
        .chain([agents.join("skills"), agents, piton.clone()])
        .collect();
    let mut repositories: BTreeSet<PathBuf> = around(folder, home).map(Path::to_path_buf).collect();
    for path in looked_at {
        match std::fs::canonicalize(&path) {
            Ok(real) => {
                repositories.extend(around(&real, home).map(Path::to_path_buf));
                if has_git(&real) {
                    repositories.insert(real);
                }
            }
            Err(e) if absent(&e) => {}
            Err(e) => {
                let reason = e.to_string();
                return Some(Err(SettingsUnclear { path, reason }));
            }
        }
    }
    if repositories.is_empty() {
        return None;
    }
    Some(
        SettingsSource::at(folder, &repositories).map_err(|(path, e)| SettingsUnclear {
            path,
            reason: e.to_string(),
        }),
    )
}

/// Every folder of a repository `path` is in, nearest first.
pub fn repositories_around(path: &Path, home: &Path) -> Vec<PathBuf> {
    around(path, home).map(Path::to_path_buf).collect()
}

/// `path` and the folders above it, below the home folder, that hold a `.git`.
fn around<'a>(path: &'a Path, home: &'a Path) -> impl Iterator<Item = &'a Path> {
    path.ancestors()
        .take_while(move |dir| *dir != home)
        .filter(|dir| has_git(dir))
}

pub fn in_repository(path: &Path, home: &Path) -> bool {
    around(path, home).next().is_some()
}

/// The farthest of `path` and the folders above it, below the home folder, that holds a `.git`. No folder above that
/// one is in a repository, and every folder below is.
pub fn outermost_repository(path: &Path, home: &Path) -> Option<PathBuf> {
    around(path, home).last().map(Path::to_path_buf)
}

/// Whether `dir` holds a `.git` of any kind (a folder, a worktree's or submodule's file, a link), or can't say.
fn has_git(dir: &Path) -> bool {
    match dir.join(".git").symlink_metadata() {
        Ok(_) => true,
        Err(e) => !absent(&e),
    }
}

fn absent(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

/// Git in `repository`: a broken one never answers for the one around it. Fails with why when it can't be started.
fn git(repository: &Path, args: &[&str]) -> Result<Output, String> {
    crate::processes::output::output(&mut prepared(repository, args)?).map_err(|e| explain(&e))
}

/// The daemon's own Git (`project::git`), without any `GIT_*` variable this process inherited: none may change the answer.
fn prepared(repository: &Path, args: &[&str]) -> Result<Command, String> {
    let mut command = crate::project::git::command(repository, args)?;
    let set: Vec<OsString> = command
        .get_envs()
        .filter(|(_, value)| value.is_some())
        .map(|(name, _)| name.to_os_string())
        .collect();
    for (name, _) in std::env::vars_os() {
        if name.as_bytes().starts_with(b"GIT_") && !set.contains(&name) {
            command.env_remove(name);
        }
    }
    command
        .env("GIT_CEILING_DIRECTORIES", repository.parent().unwrap_or(repository))
        .stdin(std::process::Stdio::null());
    Ok(command)
}

/// Whether `repository` has `.piton/<name>` of `checkout`, which is it or is inside it, as far back as `reach` says;
/// `None` when Git can't say, and an error with why when it can't be started. `file` is the device and inode of the file on
/// disk: a volume that ignores case finds it under other spellings too.
fn git_has(
    repository: &Path,
    checkout: &Path,
    name: &str,
    file: Option<(u64, u64)>,
    reach: Reach,
) -> Result<Option<bool>, String> {
    let Ok(dir) = checkout.strip_prefix(repository).map(|dir| dir.join(PITON_DIR)) else {
        return Ok(None);
    };
    let Some(dir) = dir.to_str() else { return Ok(None) };
    let committed = git(repository, &["rev-parse", "--quiet", "--verify", "HEAD^{commit}"])?
        .status
        .success();
    let mut list = vec!["ls-files", "-z"];
    if committed {
        list.push("--with-tree=HEAD");
    }
    let inside = format!(":(icase,literal){dir}");
    list.extend(["--", &inside]);
    let listed = git(repository, &list)?;
    if !listed.status.success() {
        return Ok(None);
    }
    let own = format!("{dir}/{name}");
    let now = listed
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .any(|path| {
            // The folder itself: a link or a submodule Git has.
            path.eq_ignore_ascii_case(dir.as_bytes())
                || path.eq_ignore_ascii_case(own.as_bytes())
                || file.is_some_and(|file| {
                    repository
                        .join(OsStr::from_bytes(path))
                        .symlink_metadata()
                        .is_ok_and(|m| (m.dev(), m.ino()) == file)
                })
        });
    Ok(match (now, reach) {
        (true, _) => Some(true),
        (false, Reach::Now) => Some(false),
        (false, Reach::History) => {
            // Letters another one folds to where case is ignored (`ſ` to `s`), which Git's match doesn't know.
            let any_spelling = format!(":(icase,glob){}/{}", as_glob(dir), name.replace(['s', 'k'], "*"));
            let log = ["log", "--all", "--reflog", "-1", "--format=%H", "--", &any_spelling];
            let found = git(repository, &log)?;
            found.status.success().then_some(!found.stdout.is_empty())
        }
    })
}

/// `path` as a glob that matches only it.
fn as_glob(path: &str) -> String {
    let mut out = String::new();
    for c in path.chars() {
        if ['*', '?', '[', '\\'].contains(&c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Repo {
        _dir: tempfile::TempDir,
        home: PathBuf,
        checkout: PathBuf,
    }

    fn repo() -> Repo {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        let checkout = home.join("work/app");
        std::fs::create_dir_all(checkout.join(".piton")).unwrap();
        Repo {
            _dir: dir,
            home,
            checkout,
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=T", "-c", "user.email=t@example.org"])
            .args(["-c", "protocol.file.allow=always"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    const CONFIG: &str = "config.local.toml";

    impl Repo {
        fn file(&self) -> PathBuf {
            self.checkout.join(".piton").join(CONFIG)
        }
        fn origin(&self) -> Option<LocalOrigin> {
            local_file(&self.checkout, CONFIG, &self.home, Reach::Now).unwrap()
        }
    }

    #[test]
    fn a_local_file_git_does_not_have_is_the_users() {
        let r = repo();
        assert_eq!(r.origin(), None);
        std::fs::write(r.file(), "").unwrap();
        assert_eq!(r.origin(), Some(LocalOrigin::Unverified), "a project without Git");
        git(&r.checkout, &["init", "-q"]);
        assert_eq!(r.origin(), Some(LocalOrigin::User), "before the first commit");
        git(&r.checkout, &["commit", "-qm", "x", "--allow-empty"]);
        assert_eq!(r.origin(), Some(LocalOrigin::User));
        std::fs::write(r.checkout.join(".gitignore"), "*.local.toml\n").unwrap();
        assert_eq!(r.origin(), Some(LocalOrigin::User), "ignored");
    }

    #[test]
    fn a_local_file_in_the_index_or_the_last_commit_is_the_repositorys() {
        let r = repo();
        std::fs::write(r.file(), "").unwrap();
        git(&r.checkout, &["init", "-q"]);
        git(&r.checkout, &["add", "-f", ".piton"]);
        assert_eq!(r.origin(), Some(LocalOrigin::Repository), "the index alone");
        git(&r.checkout, &["commit", "-qm", "x"]);
        git(&r.checkout, &["rm", "-q", "--cached", ".piton/config.local.toml"]);
        assert_eq!(r.origin(), Some(LocalOrigin::Repository), "the last commit alone");
        assert_eq!(local_file(&r.checkout, LOCAL_MCP, &r.home, Reach::Now), Ok(None));
        git(&r.checkout, &["commit", "-qm", "y"]);
        assert_eq!(r.origin(), Some(LocalOrigin::User));
    }

    /// First seen after it left the index and the last commit.
    #[test]
    fn the_history_remembers_a_local_file() {
        let history = |r: &Repo| local_file(&r.checkout, CONFIG, &r.home, Reach::History).unwrap();
        let r = repo();
        std::fs::write(r.file(), "").unwrap();
        git(&r.checkout, &["init", "-q"]);
        assert_eq!(history(&r), Some(LocalOrigin::User), "before the first commit");
        git(&r.checkout, &["commit", "-qm", "x", "--allow-empty"]);
        assert_eq!(history(&r), Some(LocalOrigin::User));
        git(&r.checkout, &["add", "-f", ".piton"]);
        git(&r.checkout, &["commit", "-qm", "settings"]);
        let clone = r.home.join("clone");
        git(
            &r.home,
            &["clone", "-q", r.checkout.to_str().unwrap(), clone.to_str().unwrap()],
        );
        let let_go = |checkout: &Path, commit: &[&str]| {
            git(checkout, &["rm", "-q", "--cached", ".piton/config.local.toml"]);
            git(checkout, commit);
        };
        let_go(&r.checkout, &["commit", "-qm", "y"]);
        assert_eq!(history(&r), Some(LocalOrigin::Repository), "an earlier commit");

        // Amended away in a clone: its reflog has the commit, and without one, the remote's branch.
        let clone = Repo {
            _dir: r._dir,
            home: r.home,
            checkout: clone,
        };
        let_go(
            &clone.checkout,
            &["commit", "-q", "--amend", "--allow-empty", "-m", "z"],
        );
        assert_eq!(history(&clone), Some(LocalOrigin::Repository), "the reflog");
        git(&clone.checkout, &["reflog", "expire", "--expire=now", "--all"]);
        assert_eq!(history(&clone), Some(LocalOrigin::Repository), "the remote's branch");
    }

    #[test]
    fn another_spelling_of_the_name_counts() {
        let r = repo();
        git(&r.checkout, &["init", "-q"]);
        // `ſ` folds to `s` where case is ignored, which Git's own case-insensitive match doesn't know.
        for spelling in ["MCP.Local.json", "mcp.local.j\u{17f}on"] {
            let spelled = r.checkout.join(".piton").join(spelling);
            std::fs::write(&spelled, "{}").unwrap();
            git(&r.checkout, &["add", "-f", ".piton"]);
            let found = local_file(&r.checkout, LOCAL_MCP, &r.home, Reach::Now).unwrap();
            assert!(
                matches!(found, None | Some(LocalOrigin::Repository)),
                "{spelling}: {found:?}"
            );
            git(&r.checkout, &["rm", "-qf", "--cached", "-r", ".piton"]);
            std::fs::remove_file(spelled).unwrap();
        }
    }

    #[test]
    fn a_link_is_the_repositorys_when_it_leads_into_one() {
        let r = repo();
        git(&r.checkout, &["init", "-q"]);
        let link = |target: &Path| {
            let _ = std::fs::remove_file(r.file());
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(target, "").unwrap();
            std::os::unix::fs::symlink(target, r.file()).unwrap();
        };
        link(&r.home.join("plain/config.toml"));
        assert_eq!(r.origin(), Some(LocalOrigin::Unverified));
        git(&r.checkout, &["add", "-f", ".piton"]);
        assert_eq!(r.origin(), Some(LocalOrigin::Repository), "Git has the link");
        git(&r.checkout, &["rm", "-q", "--cached", ".piton/config.local.toml"]);
        link(&r.checkout.join("settings/config.toml"));
        assert_eq!(r.origin(), Some(LocalOrigin::Repository), "into the checkout");
        link(&r.home.join("dotfiles/config.toml"));
        git(&r.home.join("dotfiles"), &["init", "-q"]);
        assert_eq!(r.origin(), Some(LocalOrigin::Repository), "into another repository");
        std::fs::remove_file(r.home.join("dotfiles/config.toml")).unwrap();
        assert_eq!(r.origin(), Some(LocalOrigin::Unknown), "to nothing");
    }

    #[test]
    fn a_piton_folder_that_is_a_link_or_a_repository_is_the_repositorys() {
        let r = repo();
        git(&r.checkout, &["init", "-q"]);
        let settings = r.checkout.join("settings");
        std::fs::create_dir_all(&settings).unwrap();
        std::fs::write(settings.join(CONFIG), "").unwrap();
        std::fs::remove_dir(r.checkout.join(".piton")).unwrap();
        std::os::unix::fs::symlink("settings", r.checkout.join(".piton")).unwrap();
        assert_eq!(r.origin(), Some(LocalOrigin::Repository));

        let s = repo();
        let module = s.home.join("module");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(module.join(CONFIG), "").unwrap();
        git(&module, &["init", "-q"]);
        git(&module, &["add", "."]);
        git(&module, &["commit", "-qm", "x"]);
        std::fs::remove_dir(s.checkout.join(".piton")).unwrap();
        git(&s.checkout, &["init", "-q"]);
        git(
            &s.checkout,
            &["submodule", "--quiet", "add", module.to_str().unwrap(), ".piton"],
        );
        assert_eq!(s.origin(), Some(LocalOrigin::Repository));
    }

    /// A repository made inside another one doesn't make the outer one's file the user's.
    #[test]
    fn a_repository_around_the_checkout_can_have_its_file() {
        let r = repo();
        let work = r.home.join("work");
        std::fs::write(r.file(), "").unwrap();
        git(&work, &["init", "-q"]);
        git(&r.checkout, &["init", "-q"]);
        git(&r.checkout, &["commit", "-qm", "x", "--allow-empty"]);
        assert_eq!(r.origin(), Some(LocalOrigin::User), "the outer one doesn't have it");
        // As a submodule the outer one has only the checkout.
        assert_eq!(
            git_state(&r.checkout, &r.home),
            [
                r.checkout.join(".git/index"),
                r.checkout.join(".git/HEAD"),
                work.join(".git/index"),
                work.join(".git/HEAD"),
            ]
        );
        git(&work, &["add", "app"]);
        git(&work, &["commit", "-qm", "x"]);
        assert_eq!(r.origin(), Some(LocalOrigin::User), "a submodule");
        assert_eq!(
            local_file(&r.checkout, CONFIG, &r.home, Reach::History),
            Ok(Some(LocalOrigin::User))
        );

        let r = repo();
        let work = r.home.join("work");
        std::fs::write(r.file(), "").unwrap();
        git(&work, &["init", "-q"]);
        git(&work, &["add", "-f", "app"]);
        git(&work, &["commit", "-qm", "x"]);
        git(&r.checkout, &["init", "-q"]);
        git(&r.checkout, &["commit", "-qm", "x", "--allow-empty"]);
        assert_eq!(r.origin(), Some(LocalOrigin::Repository));
    }

    #[test]
    fn a_file_that_is_not_there_yet_is_what_it_will_be() {
        let r = repo();
        let new = |r: &Repo| new_local_file(&r.checkout, CONFIG, &r.home, Reach::History).unwrap();
        assert_eq!(new(&r), LocalOrigin::Unverified);
        git(&r.checkout, &["init", "-q"]);
        assert_eq!(new(&r), LocalOrigin::User);
        std::fs::write(r.file(), "").unwrap();
        git(&r.checkout, &["add", "-f", ".piton"]);
        git(&r.checkout, &["commit", "-qm", "x"]);
        git(&r.checkout, &["rm", "-qf", ".piton/config.local.toml"]);
        git(&r.checkout, &["commit", "-qm", "y"]);
        assert_eq!(new(&r), LocalOrigin::Repository, "its history");
    }

    /// Replacing the commit that had the file doesn't take it out of the history.
    #[test]
    fn a_replaced_commit_still_counts() {
        let r = repo();
        std::fs::write(r.file(), "").unwrap();
        git(&r.checkout, &["init", "-q"]);
        git(&r.checkout, &["commit", "-qm", "empty", "--allow-empty"]);
        git(&r.checkout, &["tag", "empty"]);
        git(&r.checkout, &["add", "-f", ".piton"]);
        git(&r.checkout, &["commit", "-qm", "x"]);
        git(&r.checkout, &["replace", "HEAD", "empty"]);
        git(&r.checkout, &["rm", "-q", "--cached", ".piton/config.local.toml"]);
        assert_eq!(r.origin(), Some(LocalOrigin::Repository));
    }

    /// The daemon's own Git keeps what it sets, and nothing inherited is left to change the answer.
    #[test]
    fn git_runs_without_inherited_variables() {
        let command = prepared(Path::new("/r/app"), &["ls-files"]).unwrap();
        let set = |name: &str| {
            let found = command.get_envs().find(|(key, _)| *key == OsStr::new(name));
            found.map(|(_, value)| value.map(|v| v.to_string_lossy().into_owned()))
        };
        assert_eq!(set("GIT_CEILING_DIRECTORIES"), Some(Some("/r".into())));
        assert_eq!(set("GIT_NO_REPLACE_OBJECTS"), Some(Some("1".into())));
        assert_eq!(set("GIT_OPTIONAL_LOCKS"), Some(Some("0".into())));
        for (name, _) in std::env::vars_os().filter(|(name, _)| name.as_bytes().starts_with(b"GIT_")) {
            let name = name.to_string_lossy();
            assert!(set(&name).is_some(), "{name} is inherited");
        }
    }

    /// A name no program can be started with stands for any reason Git doesn't start.
    #[test]
    fn git_that_cannot_be_started_gives_no_answer() {
        let r = repo();
        git(&r.checkout, &["init", "-q"]);
        let found = new_local_file(&r.checkout, "config\0.toml", &r.home, Reach::History);
        let Err(GitNotRun { file, reason }) = &found else {
            panic!("{found:?}");
        };
        assert_eq!(file, &r.checkout.join(".piton/config\0.toml"));
        let said = found.as_ref().unwrap_err().to_string();
        assert!(
            said.contains("because Git couldn't run") && said.ends_with(reason),
            "{said}"
        );
    }

    #[test]
    fn git_that_cannot_answer_leaves_it_unknown() {
        let r = repo();
        std::fs::write(r.file(), "").unwrap();
        git(&r.home.join("work"), &["init", "-q"]);
        std::fs::create_dir(r.checkout.join(".git")).unwrap();
        assert_eq!(r.origin(), Some(LocalOrigin::Unknown), "never the repository around it");
        std::fs::remove_dir(r.checkout.join(".git")).unwrap();
        git(&r.checkout, &["init", "-q"]);
        std::fs::write(r.checkout.join(".git/index"), "broken").unwrap();
        assert_eq!(r.origin(), Some(LocalOrigin::Unknown));
    }

    #[test]
    fn a_folder_above_is_in_a_repository_wherever_its_git_is() {
        let folder = |arrange: &dyn Fn(&Path, &Path)| {
            let r = repo();
            let work = r.home.join("work");
            std::fs::create_dir_all(work.join(".piton")).unwrap();
            arrange(&r.home, &work);
            settings_source(&work, &r.home).is_some()
        };
        let mark = |dir: PathBuf| {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(".git"), "gitdir: elsewhere").unwrap();
        };
        assert!(!folder(&|_, _| {}));
        assert!(!folder(&|home, _| mark(home.to_path_buf())), "the home folder's own");
        assert!(folder(&|_, work| mark(work.to_path_buf())));
        assert!(folder(&|_, work| mark(work.join(".piton"))));
        assert!(folder(&|_, work| mark(work.join(".agents"))));
        assert!(folder(&|_, work| mark(work.join(".agents/skills"))));
        assert!(
            !folder(&|_, work| mark(work.join(".agents/skills/one"))),
            "one the user added"
        );
        assert!(folder(&|_, work| {
            std::os::unix::fs::symlink("/nowhere", work.join(".git")).unwrap();
        }));
        let linked = |target: &'static str, name: &'static str| {
            folder(&move |home, work| {
                mark(home.join("dotfiles"));
                std::fs::write(home.join("dotfiles/file"), "").unwrap();
                std::fs::create_dir_all(home.join("dotfiles/dir")).unwrap();
                let link = work.join(name);
                let _ = std::fs::remove_dir(&link);
                std::os::unix::fs::symlink(home.join(target), link).unwrap();
            })
        };
        assert!(linked("dotfiles/dir", ".piton"));
        assert!(linked("dotfiles/file", ".piton/config.toml"));
        assert!(linked("dotfiles/dir", ".agents"));
        assert!(!linked("work", ".agents"));
    }
}
