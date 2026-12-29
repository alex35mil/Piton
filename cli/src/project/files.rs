//! A checkout's files as the apps browse them: which there are (Git's tracked and untracked ones, never ignored; for a
//! worker not made yet, those of the branch it starts from), and
//! one file's highlighted text. Everything is read on the host with the daemon's read-only Git ([`super::git`]), and a
//! working file only after its symlinks resolve inside the checkout, so a path an agent wrote never shows a file outside
//! it. The checkout's changes are [`super::changes`].

use std::{
    collections::BTreeSet,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use serde::Serialize;

use super::git;
use crate::code::{self, Highlighted, Language};

/// The most files a listing has, of a checkout's files or of its changes.
pub(super) const MAX_FILES: usize = 50_000;

/// A preview's most lines, and bytes of text.
const PREVIEW_LINES: usize = 1_000;
const PREVIEW_BYTES: usize = 256 * 1024;

/// The largest encoded [`Content`]. The apps' WebSocket drops its whole connection over a 16 MiB message, and dense code's
/// runs take several times the room of its text.
const MAX_ENCODED: usize = 8 * 1024 * 1024;

/// Why a checkout couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CheckoutError {
    #[error("this folder isn't in a Git checkout ({0})")]
    NotACheckout(String),
    #[error("git: {0}")]
    Git(String),
}

/// The checkout whose files are listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListedCheckout {
    /// The one this folder is in.
    Existing(PathBuf),
    /// A worker of `source` that isn't made yet, which will start from `base`; without one, from the default branch.
    NewWorker { source: PathBuf, base: Option<String> },
}

/// A checkout's files, relative to its top folder, in Git's order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Listing {
    Files {
        root: PathBuf,
        files: Vec<String>,
        /// There were more than a listing holds.
        truncated: bool,
    },
    /// The folder isn't in a Git checkout.
    NoCheckout,
}

/// How much of a file or a diff is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extent {
    Whole,
    /// Its first lines, for looking through files quickly.
    Preview,
}

/// What there is to show of a file (`T` is its [`Highlighted`] text) or of its changes (a [`code::Diff`]), or why nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Content<T> {
    Text {
        #[serde(skip_serializing_if = "Option::is_none")]
        language: Option<Language>,
        shown: T,
        /// Lines a preview left out.
        more: usize,
    },
    Unavailable {
        reason: Unavailable,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Unavailable {
    Binary,
    TooLarge,
    Missing,
    /// Its path or a symlink on it leads out of the checkout.
    Outside,
    /// Not a regular file (a submodule), or the system refused it.
    Unreadable,
}

/// One file's content, by its path in the checkout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileContent<T> {
    pub path: String,
    pub content: Content<T>,
}

/// The top folder of the checkout `workspace` is in.
pub(super) fn root(workspace: &Path) -> Result<PathBuf, CheckoutError> {
    git::read(workspace, &["rev-parse", "--show-toplevel"])
        .map(PathBuf::from)
        .map_err(CheckoutError::NotACheckout)
}

pub fn list(checkout: &ListedCheckout) -> Result<Listing, CheckoutError> {
    let (ListedCheckout::Existing(folder) | ListedCheckout::NewWorker { source: folder, .. }) = checkout;
    let root = match root(folder) {
        Ok(root) => root,
        Err(CheckoutError::NotACheckout(_)) => return Ok(Listing::NoCheckout),
        Err(e @ CheckoutError::Git(_)) => return Err(e),
    };
    let branch = match checkout {
        ListedCheckout::Existing(_) => None,
        ListedCheckout::NewWorker { base, .. } => fetched_branch(&root, base.as_deref()),
    };
    let mut files = match branch {
        Some(branch) => {
            let tree = git::bytes(&root, &["ls-tree", "-r", "-z", "--name-only", "--full-tree", &branch]);
            entries(&tree.map_err(CheckoutError::Git)?).collect()
        }
        None => working_files(&root)?,
    };
    let truncated = files.len() > MAX_FILES;
    files.truncate(MAX_FILES);
    Ok(Listing::Files { root, files, truncated })
}

/// The remote's `base`, else its default branch, as the checkout at `root` last fetched it: the source gets an umbrella
/// branch only once something shipped into it.
fn fetched_branch(root: &Path, base: Option<&str>) -> Option<String> {
    [base.map(str::to_string), super::diff::default_branch(root)]
        .into_iter()
        .flatten()
        .map(|branch| format!("refs/remotes/origin/{branch}"))
        .find(|branch| git::read(root, &["rev-parse", "--verify", "--quiet", branch]).is_ok())
}

/// The files in the checkout at `root` now.
fn working_files(root: &Path) -> Result<Vec<String>, CheckoutError> {
    let names = |args: &[&str]| -> Result<BTreeSet<String>, CheckoutError> {
        Ok(entries(&git::bytes(root, args).map_err(CheckoutError::Git)?).collect())
    };
    let deleted = names(&["ls-files", "-z", "--deleted"])?;
    Ok(
        names(&["ls-files", "-z", "--cached", "--others", "--exclude-standard"])?
            .into_iter()
            // A nested repository is listed as its folder.
            .filter(|path| !path.ends_with('/') && !deleted.contains(path))
            .collect(),
    )
}

/// The entries of Git's NUL-separated output.
pub(super) fn entries(output: &[u8]) -> impl Iterator<Item = String> + '_ {
    output
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| String::from_utf8_lossy(entry).into_owned())
}

/// The file at `path` in the checkout `workspace` is in, highlighted.
pub fn read(workspace: &Path, path: &str, extent: Extent) -> Result<FileContent<Highlighted>, CheckoutError> {
    let root = root(workspace)?;
    let content = match read_inside(&root, Path::new(path)).and_then(text) {
        Ok(text) => shown(Language::from_path(Path::new(path)), &text, extent),
        Err(reason) => Content::Unavailable { reason },
    };
    Ok(FileContent {
        path: path.to_string(),
        content,
    })
}

fn shown(language: Option<Language>, text: &str, extent: Extent) -> Content<Highlighted> {
    let (text, more) = match extent {
        Extent::Whole => (text, 0),
        Extent::Preview => {
            let lines: Vec<&str> = text.split_inclusive('\n').collect();
            let kept = previewed(lines.iter().map(|line| line.len()));
            if kept == 0 && !lines.is_empty() {
                return Content::Unavailable {
                    reason: Unavailable::TooLarge,
                };
            }
            let end = lines[..kept].iter().map(|line| line.len()).sum();
            (&text[..end], lines.len() - kept)
        }
    };
    bounded(language, more, (*code::highlight(language, text)).clone(), || {
        Highlighted::plain(text)
    })
}

/// How many of the lines, by their sizes, a preview shows.
pub(super) fn previewed(sizes: impl Iterator<Item = usize>) -> usize {
    sizes
        .take(PREVIEW_LINES)
        .scan(0, |total, size| {
            *total += size;
            (*total <= PREVIEW_BYTES).then_some(())
        })
        .count()
}

/// What's shown, as content a client can take: highlighted, else plain when that's too large to send, else too large.
pub(super) fn bounded<T: Serialize>(
    language: Option<Language>,
    more: usize,
    highlighted: T,
    plain: impl FnOnce() -> T,
) -> Content<T> {
    let fits = |shown: &T| encoded(shown) <= MAX_ENCODED;
    if fits(&highlighted) {
        return Content::Text {
            language,
            shown: highlighted,
            more,
        };
    }
    let shown = plain();
    match fits(&shown) {
        true => Content::Text {
            language: None,
            shown,
            more,
        },
        false => Content::Unavailable {
            reason: Unavailable::TooLarge,
        },
    }
}

/// How many bytes `value` takes as JSON, counted without keeping them. One that can't be encoded can't be sent.
fn encoded(value: &impl Serialize) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    match serde_json::to_writer(&mut count, value) {
        Ok(()) => count.0,
        Err(_) => usize::MAX,
    }
}

/// A file's bytes as text with LF line endings. A NUL makes it binary, as Git decides; other bytes that aren't UTF-8
/// show as replacement characters.
pub(super) fn text(bytes: Vec<u8>) -> Result<String, Unavailable> {
    match bytes.contains(&0) {
        true => Err(Unavailable::Binary),
        false => Ok(code::lf(&String::from_utf8_lossy(&bytes))),
    }
}

/// The bytes of the file at `path` (absolute, or relative to `root`), only when it's inside `root` after resolving
/// symlinks, a regular file, and no larger than highlighting takes.
pub fn read_inside(root: &Path, path: &Path) -> Result<Vec<u8>, Unavailable> {
    let path = root.join(path);
    let root = root.canonicalize().map_err(|_| Unavailable::Unreadable)?;
    let resolved = match path.canonicalize() {
        Ok(resolved) => resolved,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            // Nothing there: missing only when its folder is still the root's.
            let inside = path
                .parent()
                .and_then(|parent| parent.canonicalize().ok())
                .is_some_and(|parent| parent.starts_with(&root));
            return Err(match inside {
                true => Unavailable::Missing,
                false => Unavailable::Outside,
            });
        }
        Err(_) => return Err(Unavailable::Unreadable),
    };
    if !resolved.starts_with(&root) {
        return Err(Unavailable::Outside);
    }
    match std::fs::metadata(&resolved) {
        Ok(meta) if !meta.is_file() => Err(Unavailable::Unreadable),
        Ok(meta) if meta.len() > code::MAX_INPUT as u64 => Err(Unavailable::TooLarge),
        Ok(_) => std::fs::read(&resolved).map_err(|_| Unavailable::Unreadable),
        Err(_) => Err(Unavailable::Unreadable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkout() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git::read(dir.path(), &["init", "-q", "-b", "main"]).unwrap();
        dir
    }

    fn reason<T>(content: Content<T>) -> Option<Unavailable> {
        match content {
            Content::Text { .. } => None,
            Content::Unavailable { reason } => Some(reason),
        }
    }

    #[test]
    fn lists_tracked_and_untracked_files_from_a_folder_inside() {
        let dir = checkout();
        std::fs::create_dir_all(dir.path().join("src/déjà vu")).unwrap();
        for name in ["src/déjà vu/a b.rs", "gone.txt", "new.txt", "skipped.log"] {
            std::fs::write(dir.path().join(name), "x\n").unwrap();
        }
        std::fs::write(dir.path().join(".gitignore"), "*.log\n").unwrap();
        git::read(dir.path(), &["add", "src", "gone.txt"]).unwrap();
        std::fs::remove_file(dir.path().join("gone.txt")).unwrap();
        let folder = ListedCheckout::Existing(dir.path().join("src"));
        assert_eq!(listed(&folder), [".gitignore", "new.txt", "src/déjà vu/a b.rs"]);
    }

    fn listed(checkout: &ListedCheckout) -> Vec<String> {
        match list(checkout).unwrap() {
            Listing::Files { files, truncated, .. } => {
                assert!(!truncated);
                files
            }
            Listing::NoCheckout => panic!("no checkout"),
        }
    }

    #[test]
    fn a_new_worker_has_the_files_of_the_branch_it_starts_from() {
        let dir = checkout();
        let commit = |name: &str| {
            std::fs::write(dir.path().join(name), "x\n").unwrap();
            git::read(dir.path(), &["add", name]).unwrap();
            let author = [
                "-c",
                "user.name=a",
                "-c",
                "user.email=a@b",
                "-c",
                "commit.gpgsign=false",
            ];
            git::read(dir.path(), &[&author[..], &["commit", "-q", "-m", name]].concat()).unwrap();
        };
        let worker = |base: Option<&str>| {
            listed(&ListedCheckout::NewWorker {
                source: dir.path().into(),
                base: base.map(str::to_string),
            })
        };
        commit("a.rs");
        std::fs::write(dir.path().join("untracked"), "x").unwrap();
        assert_eq!(worker(None), ["a.rs", "untracked"], "no remote: the source's own");
        let fetched = |branch: &str| {
            git::read(
                dir.path(),
                &["update-ref", &format!("refs/remotes/origin/{branch}"), "HEAD"],
            )
            .unwrap();
        };
        fetched("main");
        git::read(
            dir.path(),
            &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main"],
        )
        .unwrap();
        commit("b.rs");
        fetched("21-rollout");
        commit("c.rs");
        assert_eq!(worker(None), ["a.rs"]);
        assert_eq!(worker(Some("21-rollout")), ["a.rs", "b.rs"]);
        assert_eq!(worker(Some("never-fetched")), ["a.rs"], "the default branch's");
    }

    #[test]
    fn a_folder_outside_git_lists_none() {
        let dir = tempfile::tempdir().unwrap();
        let folder = ListedCheckout::Existing(dir.path().into());
        assert_eq!(list(&folder), Ok(Listing::NoCheckout));
    }

    #[test]
    fn says_why_a_file_has_no_text() {
        let dir = checkout();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), "s").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret"), dir.path().join("link")).unwrap();
        std::fs::write(dir.path().join("image"), b"\x89PNG\0").unwrap();
        std::fs::write(dir.path().join("huge"), vec![b'a'; code::MAX_INPUT + 1]).unwrap();
        std::fs::create_dir(dir.path().join("folder")).unwrap();
        for (path, expected) in [
            ("link", Unavailable::Outside),
            ("../secret", Unavailable::Outside),
            ("image", Unavailable::Binary),
            ("huge", Unavailable::TooLarge),
            ("nothing", Unavailable::Missing),
            ("folder", Unavailable::Unreadable),
        ] {
            let read = read(dir.path(), path, Extent::Whole).unwrap();
            assert_eq!(reason(read.content), Some(expected), "{path}");
        }
    }

    #[test]
    fn a_preview_says_how_many_lines_it_left_out() {
        let text = code::lf(&"let x = 1;\r\n".repeat(PREVIEW_LINES + 5));
        let Content::Text {
            language,
            shown: code,
            more,
        } = shown(Some(Language::Rust), &text, Extent::Preview)
        else {
            panic!("no text");
        };
        assert_eq!(
            (language, code.lines.len(), more),
            (Some(Language::Rust), PREVIEW_LINES, 5)
        );
        assert!(!code.lines[0].iter().any(|run| run.text.contains('\r')));
        let long = "a".repeat(PREVIEW_BYTES + 1);
        assert_eq!(reason(shown(None, &long, Extent::Preview)), Some(Unavailable::TooLarge));
    }

    /// One line of numbers: its runs are many times its text, more than a client's connection takes.
    #[test]
    fn dense_lines_are_sent_plain_and_never_over_the_bound() {
        let numbers = |runs: usize| Highlighted {
            lines: vec![vec![
                code::Run {
                    text: "1".to_string(),
                    meaning: Some(code::Meaning::Number),
                };
                runs
            ]],
        };
        let dense = || numbers(2_000_000);
        let content = bounded(Some(Language::Json), 0, dense(), || numbers(1));
        let Content::Text { language, shown, .. } = &content else {
            panic!("no text");
        };
        assert_eq!((*language, shown.lines[0].len()), (None, 1));
        assert_eq!(reason(bounded(None, 0, dense(), dense)), Some(Unavailable::TooLarge));
    }
}
