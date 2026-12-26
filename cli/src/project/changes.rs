//! A checkout's uncommitted changes as the apps browse them: the unstaged ones (the index against the working tree) and
//! the staged ones (`HEAD` against the index), and one file's highlighted diff in either. A file changed in both is in
//! both. The total against the base branch is [`super::diff`].

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{
    files::{self, CheckoutError, Content, Extent, FileContent, Unavailable},
    git,
};
use crate::code::{self, Diff, Highlighted, Language};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Changes {
    pub root: PathBuf,
    pub unstaged: Vec<Change>,
    pub staged: Vec<Change>,
    /// There were more than a listing holds.
    pub truncated: bool,
}

/// One changed file, relative to the checkout's top folder. A rename is a deletion and an addition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    pub path: String,
    pub status: Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Added,
    Modified,
    Deleted,
    Untracked,
    /// A merge left it unresolved: listed once, under the unstaged changes.
    Conflicted,
}

/// Which of a file's changes a diff shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// All of them, staged or not: `HEAD` against the working tree. A clean file's diff has no changed line.
    Uncommitted,
    Unstaged,
    Staged,
}

/// The changes in the checkout `workspace` is in.
pub fn list(workspace: &Path) -> Result<Changes, CheckoutError> {
    let root = files::root(workspace)?;
    let output = git::bytes(
        &root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--no-renames",
            // Never runs Git inside a submodule, under that repository's own configuration.
            "--ignore-submodules=dirty",
        ],
    )
    .map_err(CheckoutError::Git)?;
    let (unstaged, staged, truncated) = parse(&output, files::MAX_FILES);
    Ok(Changes {
        root,
        unstaged,
        staged,
        truncated,
    })
}

/// `git status`'s entries as the unstaged and the staged changes, at most `most` in all, and whether there were more: a
/// large untracked folder would make a reply no client's connection takes.
fn parse(output: &[u8], most: usize) -> (Vec<Change>, Vec<Change>, bool) {
    let (mut unstaged, mut staged) = (Vec::new(), Vec::new());
    for entry in files::entries(output) {
        // `XY <path>`: the index's letter, the working tree's.
        let (Some(codes), Some(path)) = (entry.get(..2), entry.get(3..)) else {
            continue;
        };
        // A nested repository is listed as its folder.
        if path.ends_with('/') {
            continue;
        }
        if unstaged.len() + staged.len() >= most {
            return (unstaged, staged, true);
        }
        let change = |status| Change {
            path: path.to_string(),
            status,
        };
        match codes {
            "??" => unstaged.push(change(Status::Untracked)),
            "DD" | "AU" | "UD" | "UA" | "DU" | "AA" | "UU" => unstaged.push(change(Status::Conflicted)),
            _ => {
                staged.extend(status(&codes[..1]).map(change));
                unstaged.extend(status(&codes[1..]).map(change));
            }
        }
    }
    (unstaged, staged, false)
}

/// One side's letter; `None` when that side is unchanged.
fn status(letter: &str) -> Option<Status> {
    match letter {
        "A" => Some(Status::Added),
        "D" => Some(Status::Deleted),
        // `M`, and `T`: a file that became a symlink, or the other way.
        "M" | "T" => Some(Status::Modified),
        _ => None,
    }
}

/// The diff of the file at `path` in the checkout `workspace` is in.
pub fn diff(workspace: &Path, path: &str, scope: Scope, extent: Extent) -> Result<FileContent<Diff>, CheckoutError> {
    let root = files::root(workspace)?;
    let (old, new) = match scope {
        Scope::Uncommitted => (head(&root, path)?, working(&root, path)),
        Scope::Staged => (head(&root, path)?, staged(&root, path)?.blob(&root)?),
        Scope::Unstaged => {
            let old = match staged(&root, path)? {
                // Unresolved, the index has no one version of it.
                Indexed::Conflicted => head(&root, path)?,
                indexed @ (Indexed::Entry(_) | Indexed::Missing) => indexed.blob(&root)?,
            };
            (old, working(&root, path))
        }
    };
    Ok(FileContent {
        path: path.to_string(),
        content: compare(Language::from_path(Path::new(path)), old, new, extent),
    })
}

type Side = Result<Vec<u8>, Unavailable>;

fn compare(language: Option<Language>, old: Side, new: Side, extent: Extent) -> Content<Diff> {
    if let (Err(Unavailable::Missing), Err(Unavailable::Missing)) = (&old, &new) {
        return Content::Unavailable {
            reason: Unavailable::Missing,
        };
    }
    // A side that isn't there is empty: an added or a deleted file.
    let text = |side: Side| match side {
        Ok(bytes) => files::text(bytes),
        Err(Unavailable::Missing) => Ok(String::new()),
        Err(reason) => Err(reason),
    };
    let (old, new) = match (text(old), text(new)) {
        (Ok(old), Ok(new)) => (old, new),
        (Err(reason), _) | (_, Err(reason)) => return Content::Unavailable { reason },
    };
    // Whole, it has every unchanged line: the client folds them, and shows more without asking again.
    let context = match extent {
        Extent::Whole => usize::MAX,
        Extent::Preview => code::CONTEXT_LINES,
    };
    let mut shown = code::diff(
        &code::highlight(language, &old),
        &code::highlight(language, &new),
        context,
    );
    let rows = shown.row_sizes();
    let kept = match extent {
        Extent::Whole => rows.len(),
        Extent::Preview => files::previewed(rows.iter().copied()),
    };
    if kept == 0 && !rows.is_empty() {
        return Content::Unavailable {
            reason: Unavailable::TooLarge,
        };
    }
    shown.truncate(kept);
    files::bounded(language, rows.len() - kept, shown, || {
        let mut plain = code::diff(&Highlighted::plain(&old), &Highlighted::plain(&new), context);
        plain.truncate(kept);
        plain
    })
}

/// A version Git keeps: its mode and object.
struct Entry {
    mode: String,
    object: String,
}

impl Entry {
    fn blob(&self, root: &Path) -> Result<Side, CheckoutError> {
        // A submodule: a commit of another repository.
        if self.mode == "160000" {
            return Ok(Err(Unavailable::Unreadable));
        }
        let size = git::read(root, &["cat-file", "-s", &self.object]).map_err(CheckoutError::Git)?;
        if size.parse::<usize>().map_or(true, |size| size > code::MAX_INPUT) {
            return Ok(Err(Unavailable::TooLarge));
        }
        git::bytes(root, &["cat-file", "blob", &self.object])
            .map(Ok)
            .map_err(CheckoutError::Git)
    }
}

/// What the index has for a file.
enum Indexed {
    Entry(Entry),
    /// Only a conflict's versions.
    Conflicted,
    Missing,
}

impl Indexed {
    fn blob(&self, root: &Path) -> Result<Side, CheckoutError> {
        match self {
            Indexed::Entry(entry) => entry.blob(root),
            Indexed::Conflicted | Indexed::Missing => Ok(Err(Unavailable::Missing)),
        }
    }
}

/// The index's version of `path`.
fn staged(root: &Path, path: &str) -> Result<Indexed, CheckoutError> {
    // `<mode> <object> <stage>\t<path>`; stages above 0 are a conflict's.
    let entries = listed(root, &["ls-files", "--stage", "-z", "--", path], path)?;
    let mut conflicted = false;
    for fields in &entries {
        match fields.as_slice() {
            [mode, object, stage] if stage == "0" => {
                return Ok(Indexed::Entry(Entry {
                    mode: mode.clone(),
                    object: object.clone(),
                }));
            }
            _ => conflicted = true,
        }
    }
    Ok(match conflicted {
        true => Indexed::Conflicted,
        false => Indexed::Missing,
    })
}

/// `HEAD`'s version of `path`; missing before the first commit.
fn head(root: &Path, path: &str) -> Result<Side, CheckoutError> {
    if git::read(root, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_err() {
        return Ok(Err(Unavailable::Missing));
    }
    // `<mode> <type> <object>\t<path>`
    let entries = listed(root, &["ls-tree", "-z", "HEAD", "--", path], path)?;
    match entries.first().map(Vec::as_slice) {
        Some([mode, _, object]) => Entry {
            mode: mode.clone(),
            object: object.clone(),
        }
        .blob(root),
        _ => Ok(Err(Unavailable::Missing)),
    }
}

/// The fields before each tab of the entries for exactly `path`: a pathspec may match others.
fn listed(root: &Path, args: &[&str], path: &str) -> Result<Vec<Vec<String>>, CheckoutError> {
    // The path is a name, never a pattern (`*`, `:(glob)`).
    let args: Vec<&str> = std::iter::once("--literal-pathspecs")
        .chain(args.iter().copied())
        .collect();
    let output = git::bytes(root, &args).map_err(CheckoutError::Git)?;
    Ok(files::entries(&output)
        .filter_map(|entry| {
            let (fields, name) = entry.split_once('\t')?;
            (name == path).then(|| fields.split(' ').map(str::to_string).collect())
        })
        .collect())
}

/// The working tree's version of `path`: a symlink's is its target's path, as Git stores it.
fn working(root: &Path, path: &str) -> Side {
    let full = root.join(path);
    let inside = || {
        let (root, parent) = (root.canonicalize().ok()?, full.parent()?.canonicalize().ok()?);
        Some(parent.starts_with(root))
    };
    match std::fs::read_link(&full) {
        Ok(target) if inside() == Some(true) => Ok(target.into_os_string().into_encoded_bytes()),
        Ok(_) => Err(Unavailable::Outside),
        // Not a symlink, or nothing there. A deleted folder's files are missing, not outside.
        Err(_) => match files::read_inside(root, Path::new(path)) {
            Err(Unavailable::Outside) if inside().is_none() => Err(Unavailable::Missing),
            read => read,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) -> Result<String, String> {
        let identity = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ];
        git::read(dir, &[&identity[..], args].concat())
    }

    fn write(dir: &Path, name: &str, text: &str) {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A checkout with one commit of `files`.
    fn committed(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        run(dir.path(), &["init", "-q", "-b", "main"]).unwrap();
        for (name, text) in files {
            write(dir.path(), name, text);
        }
        run(dir.path(), &["add", "."]).unwrap();
        run(dir.path(), &["commit", "-qm", "first"]).unwrap();
        dir
    }

    fn names(changes: &[Change]) -> Vec<(&str, Status)> {
        changes.iter().map(|c| (c.path.as_str(), c.status)).collect()
    }

    /// The changed lines, as a patch writes them.
    fn patch(dir: &Path, path: &str, scope: Scope) -> Vec<String> {
        match diff(dir, path, scope, Extent::Whole).unwrap().content {
            Content::Text { shown, .. } => {
                let mut rows = shown.patch();
                rows.retain(|row| row.starts_with(['-', '+']));
                rows
            }
            Content::Unavailable { reason } => vec![format!("{reason:?}")],
        }
    }

    #[test]
    fn a_file_staged_then_edited_has_a_diff_in_each_section() {
        let dir = committed(&[("a.txt", "one\n")]);
        write(dir.path(), "a.txt", "two\n");
        run(dir.path(), &["add", "."]).unwrap();
        write(dir.path(), "a.txt", "three\n");
        let changes = list(dir.path()).unwrap();
        assert_eq!(names(&changes.staged), [("a.txt", Status::Modified)]);
        assert_eq!(names(&changes.unstaged), [("a.txt", Status::Modified)]);
        assert_eq!(patch(dir.path(), "a.txt", Scope::Staged), ["-one", "+two"]);
        assert_eq!(patch(dir.path(), "a.txt", Scope::Unstaged), ["-two", "+three"]);
        assert_eq!(patch(dir.path(), "a.txt", Scope::Uncommitted), ["-one", "+three"]);
        write(dir.path(), "a.txt", "one\n");
        assert!(
            patch(dir.path(), "a.txt", Scope::Uncommitted).is_empty(),
            "as committed"
        );
    }

    #[test]
    fn a_listing_stops_at_its_most_and_says_so() {
        let output = b"?? a\0 M b\0?? c\0";
        let (unstaged, staged, truncated) = parse(output, 2);
        assert_eq!(names(&unstaged), [("a", Status::Untracked), ("b", Status::Modified)]);
        assert!(staged.is_empty() && truncated);
        assert!(!parse(output, 3).2, "all of them");
    }

    #[test]
    fn untracked_added_deleted_and_oddly_named_files() {
        let dir = committed(&[("gone/a.txt", "bye\n"), ("removed.txt", "r\n"), ("*.txt", "star\n")]);
        std::fs::remove_dir_all(dir.path().join("gone")).unwrap();
        run(dir.path(), &["rm", "-q", "removed.txt"]).unwrap();
        write(dir.path(), "*.txt", "moon\n");
        write(dir.path(), "déjà vu/a b.txt", "new\n");
        write(dir.path(), "added.txt", "add\n");
        run(dir.path(), &["add", "added.txt"]).unwrap();
        let changes = list(dir.path()).unwrap();
        assert_eq!(
            names(&changes.staged),
            [("added.txt", Status::Added), ("removed.txt", Status::Deleted)]
        );
        assert_eq!(
            names(&changes.unstaged),
            [
                ("*.txt", Status::Modified),
                ("gone/a.txt", Status::Deleted),
                ("déjà vu/a b.txt", Status::Untracked)
            ]
        );
        assert_eq!(patch(dir.path(), "*.txt", Scope::Unstaged), ["-star", "+moon"]);
        assert_eq!(patch(dir.path(), "gone/a.txt", Scope::Unstaged), ["-bye"]);
        assert_eq!(patch(dir.path(), "déjà vu/a b.txt", Scope::Unstaged), ["+new"]);
        assert_eq!(patch(dir.path(), "added.txt", Scope::Staged), ["+add"]);
        assert_eq!(patch(dir.path(), "removed.txt", Scope::Staged), ["-r"]);
        assert_eq!(patch(dir.path(), "nothing", Scope::Unstaged), ["Missing"]);
    }

    #[test]
    fn staged_files_show_before_the_first_commit() {
        let dir = tempfile::tempdir().unwrap();
        run(dir.path(), &["init", "-q"]).unwrap();
        write(dir.path(), "a.txt", "a\n");
        run(dir.path(), &["add", "."]).unwrap();
        assert_eq!(names(&list(dir.path()).unwrap().staged), [("a.txt", Status::Added)]);
        assert_eq!(patch(dir.path(), "a.txt", Scope::Staged), ["+a"]);
    }

    #[test]
    fn a_conflict_is_listed_once_against_head() {
        let dir = committed(&[("a.txt", "base\n")]);
        run(dir.path(), &["checkout", "-qb", "other"]).unwrap();
        write(dir.path(), "a.txt", "theirs\n");
        run(dir.path(), &["commit", "-qam", "theirs"]).unwrap();
        run(dir.path(), &["checkout", "-q", "main"]).unwrap();
        write(dir.path(), "a.txt", "ours\n");
        run(dir.path(), &["commit", "-qam", "ours"]).unwrap();
        assert!(run(dir.path(), &["merge", "other"]).is_err());
        let changes = list(dir.path()).unwrap();
        assert_eq!(names(&changes.unstaged), [("a.txt", Status::Conflicted)]);
        assert!(changes.staged.is_empty());
        let shown = patch(dir.path(), "a.txt", Scope::Unstaged);
        assert!(shown.contains(&"+theirs".to_string()) && !shown.contains(&"-base".to_string()));
    }

    #[test]
    fn a_whole_diff_has_every_line_and_a_preview_only_those_near_a_change() {
        let text: String = (1..=20).map(|i| format!("{i}\n")).collect();
        let dir = committed(&[("a.txt", &text)]);
        write(dir.path(), "a.txt", &text.replace("10\n", "ten\n"));
        let rows = |extent| match diff(dir.path(), "a.txt", Scope::Unstaged, extent).unwrap().content {
            Content::Text { shown, .. } => shown.patch(),
            Content::Unavailable { reason } => panic!("{reason:?}"),
        };
        let whole = rows(Extent::Whole);
        assert_eq!(whole.len(), 21);
        assert!(whole.iter().all(|row| !row.starts_with('~')), "{whole:?}");
        let preview = rows(Extent::Preview);
        assert_eq!((preview[0].as_str(), preview.len()), ("~6", 10));
    }

    #[test]
    fn a_symlink_shows_its_target_and_never_what_it_points_to() {
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "secret", "secret\n");
        let dir = committed(&[("a.txt", "a\n")]);
        let target = outside.path().join("secret");
        std::os::unix::fs::symlink(&target, dir.path().join("link")).unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("folder")).unwrap();
        assert_eq!(
            patch(dir.path(), "link", Scope::Unstaged),
            [format!("+{}", target.display())]
        );
        assert_ne!(patch(dir.path(), "folder/secret", Scope::Unstaged), ["+secret"]);
    }

    #[test]
    fn a_large_diff_stays_within_what_a_client_takes() {
        let numbers = |n: usize| format!("[{}{n}]\n", format!("{n},").repeat(20)).repeat(20_000);
        let dir = committed(&[("a.json", &numbers(1))]);
        write(dir.path(), "a.json", &numbers(2));
        let whole = diff(dir.path(), "a.json", Scope::Unstaged, Extent::Whole).unwrap();
        assert!(serde_json::to_vec(&whole).unwrap().len() < 9 * 1024 * 1024);
        let preview = diff(dir.path(), "a.json", Scope::Unstaged, Extent::Preview).unwrap();
        let Content::Text { shown, more, .. } = preview.content else {
            panic!("no text");
        };
        assert_eq!((shown.patch().len(), more), (1_000, 39_000));
    }
}
