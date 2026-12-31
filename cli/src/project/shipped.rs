//! What a checkout's branch would ship ([`ShippedContent`]): its change to each file against the merge base with the
//! remote's base branch, committed or not. Two of them tell whether the work changed in between
//! ([`ShippedContent::compared_to`]): committing it, or merging the target in cleanly, doesn't count. Read with the
//! daemon's read-only Git ([`super::git`]).

use std::{collections::BTreeMap, io, path::Path};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    diff::{DiffError, branch, merge_base},
    git, submodules,
};

/// The work a branch would ship, as hashes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShippedContent {
    /// The branch it was read on; none on a detached `HEAD` (the user reviewing the branch's diff).
    branch: Option<String>,
    merge_base: String,
    /// By path, relative to the checkout.
    files: BTreeMap<String, FileHashes>,
}

/// One file the branch changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileHashes {
    /// The file as it is: its bytes and whether it's executable, or that it's gone.
    exact: String,
    /// The branch's change to it, wherever in the file it is: a changed text file's removed and added lines. Any other
    /// file's is `exact`.
    change: String,
}

/// How the work a checkout would ship compares with what it would ship before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    Same,
    Changed,
    /// Another branch is checked out, so it says nothing about the work.
    OtherBranch,
}

/// What the branch would ship when the work was reported as ready, to tell a later change from a question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReadyContent {
    Recorded {
        shipped: ShippedContent,
    },
    /// Not known: a checkout that couldn't be read, or one with the work's branch not checked out. Read when the session next launches or its next run settles.
    Unread,
}

/// When a checkout is compared with what was reported as ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compared {
    /// Its session launched.
    Launched,
    /// A run of its session settled.
    Settled,
}

/// What a comparison says of ready work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StillReady {
    /// It's ready, with this content from now on.
    Yes(ReadyContent),
    /// The run changed it.
    Changed,
}

impl ReadyContent {
    /// Whether the work is still what was reported, when its branch would ship `now`.
    pub fn compared(self, when: Compared, now: ShippedContent) -> StillReady {
        match (self, when) {
            (ReadyContent::Unread, Compared::Launched | Compared::Settled) => {
                StillReady::Yes(ReadyContent::Recorded { shipped: now })
            }
            // A change made while no session ran is told when the next run settles.
            (recorded @ ReadyContent::Recorded { .. }, Compared::Launched) => StillReady::Yes(recorded),
            (ReadyContent::Recorded { shipped }, Compared::Settled) => match shipped.compared_to(&now) {
                // Taken as it is now: a clean merge of the target moved the merge base.
                Comparison::Same => StillReady::Yes(ReadyContent::Recorded { shipped: now }),
                Comparison::Changed => StillReady::Changed,
                Comparison::OtherBranch => StillReady::Yes(ReadyContent::Recorded { shipped }),
            },
        }
    }
}

/// Why the content couldn't be read.
#[derive(Debug, thiserror::Error)]
pub enum ShippedError {
    #[error(transparent)]
    Git(#[from] DiffError),
    #[error("{path}: {source}")]
    File { path: String, source: io::Error },
}

impl ShippedContent {
    /// What `checkout`'s branch would ship into `origin/<base>` now.
    pub fn read(checkout: &Path, base: &str) -> Result<Self, ShippedError> {
        let merge_base = merge_base(checkout, base)?;
        let hidden = submodules::hidden(checkout);
        let names = |args: &[&str]| -> Result<Vec<String>, DiffError> {
            let out = git::bytes(checkout, args).map_err(DiffError::Git)?;
            Ok(out
                .split(|byte| *byte == 0)
                .filter(|name| !name.is_empty())
                .map(|name| String::from_utf8_lossy(name).into_owned())
                .filter(|name| !hidden.contains(name))
                .collect())
        };
        // Modified files (`M`, and `U` while a merge is unresolved) have a change of their own; the rest are whole.
        let modified = names(&[
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "--diff-filter=MU",
            &merge_base,
        ])?;
        let whole = names(&[
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "--diff-filter=ADT",
            &merge_base,
        ])?;
        let untracked = names(&["ls-files", "--others", "--exclude-standard", "-z"])?;
        let mut files = BTreeMap::new();
        for path in whole.into_iter().chain(untracked) {
            let exact = exact(checkout, &path)?;
            files.insert(
                path,
                FileHashes {
                    change: exact.clone(),
                    exact,
                },
            );
        }
        for path in modified {
            let exact = exact(checkout, &path)?;
            let change = change(checkout, &merge_base, &path)?.unwrap_or_else(|| exact.clone());
            files.insert(path, FileHashes { exact, change });
        }
        Ok(Self {
            branch: branch(checkout),
            merge_base,
            files,
        })
    }

    /// The branch it was read on; none on a detached `HEAD`.
    pub fn branch(&self) -> Option<&str> {
        self.branch.as_deref()
    }

    /// How `later` compares with this. On the same merge base every edit counts, a line moved within its file too.
    /// Once the merge base moved, the target's own edits are in the files, so only the branch's changes are compared.
    pub fn compared_to(&self, later: &ShippedContent) -> Comparison {
        if self.branch != later.branch {
            return Comparison::OtherBranch;
        }
        let same = match self.merge_base == later.merge_base {
            true => self.files == later.files,
            false => self.changes().eq(later.changes()),
        };
        match same {
            true => Comparison::Same,
            false => Comparison::Changed,
        }
    }

    fn changes(&self) -> impl Iterator<Item = (&String, &String)> {
        self.files.iter().map(|(path, hashes)| (path, &hashes.change))
    }

    #[cfg(test)]
    pub fn for_test(branch: &str, files: &[(&str, &str)]) -> Self {
        Self {
            branch: Some(branch.to_string()),
            merge_base: "base".to_string(),
            files: files
                .iter()
                .map(|(path, content)| {
                    let hash = content.to_string();
                    (
                        path.to_string(),
                        FileHashes {
                            exact: hash.clone(),
                            change: hash,
                        },
                    )
                })
                .collect(),
        }
    }
}

fn hash(kind: &str, content: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(kind.as_bytes());
    hasher.update([0]);
    hasher.update(content);
    hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The hash of the file at `path` as it is in `checkout`.
fn exact(checkout: &Path, path: &str) -> Result<String, ShippedError> {
    let file = checkout.join(path);
    let failed = |source| ShippedError::File {
        path: path.to_string(),
        source,
    };
    let metadata = match std::fs::symlink_metadata(&file) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok("gone".to_string()),
        Err(e) => return Err(failed(e)),
    };
    // A symlink is its target's path, as Git stores it; a folder is a submodule or a nested repository, whose files
    // aren't this branch's.
    if metadata.is_symlink() {
        let target = std::fs::read_link(&file).map_err(failed)?;
        return Ok(hash("symlink", target.as_os_str().as_encoded_bytes()));
    }
    if metadata.is_dir() {
        return Ok("folder".to_string());
    }
    let bytes = std::fs::read(&file).map_err(failed)?;
    Ok(hash(mode(&metadata), &bytes))
}

fn mode(metadata: &std::fs::Metadata) -> &'static str {
    use std::os::unix::fs::PermissionsExt;
    match metadata.permissions().mode() & 0o100 {
        0 => "file",
        _ => "executable",
    }
}

/// The hash of the branch's change to the text file at `path`: its removed and added lines, without where they are.
/// None for a file Git doesn't diff by line, or one whose mode alone changed.
fn change(checkout: &Path, merge_base: &str, path: &str) -> Result<Option<String>, ShippedError> {
    let patch = git::bytes(
        checkout,
        &[
            "diff",
            "-U0",
            "--no-color",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            merge_base,
            "--",
            &format!(":(literal){path}"),
        ],
    )
    .map_err(DiffError::Git)?;
    // The header's lines (`---`, `+++`, modes) come before the first hunk.
    let lines: Vec<&[u8]> = patch
        .split(|byte| *byte == b'\n')
        .skip_while(|line| !line.starts_with(b"@@"))
        .filter(|line| line.starts_with(b"+") || line.starts_with(b"-"))
        .collect();
    if lines.is_empty() {
        return Ok(None);
    }
    let mode = std::fs::symlink_metadata(checkout.join(path)).map_or("gone", |metadata| mode(&metadata));
    Ok(Some(hash(mode, &lines.join(&b'\n'))))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    struct Repo(tempfile::TempDir);

    impl Repo {
        /// `main` with a ten-line file, and a branch that changed its second line and added a file, not committed.
        fn with_work() -> Self {
            let repo = Repo(tempfile::tempdir().unwrap());
            repo.git(&["init", "-q", "-b", "main"]);
            repo.write("both.txt", &(1..=10).map(|n| format!("{n}\n")).collect::<String>());
            repo.write("other.txt", "other\n");
            repo.commit("seed");
            repo.git(&["update-ref", "refs/remotes/origin/main", "main"]);
            repo.git(&["checkout", "-qb", "feature"]);
            repo.edit("both.txt", "2\n", "two\n");
            repo.write("new.txt", "new\n");
            repo
        }

        fn git(&self, args: &[&str]) {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(self.0.path())
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }

        fn write(&self, file: &str, text: &str) {
            std::fs::write(self.0.path().join(file), text).unwrap();
        }

        fn edit(&self, file: &str, from: &str, to: &str) {
            let text = std::fs::read_to_string(self.0.path().join(file)).unwrap();
            assert!(text.contains(from));
            self.write(file, &text.replacen(from, to, 1));
        }

        fn commit(&self, message: &str) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-qm", message]);
        }

        fn shipped(&self) -> ShippedContent {
            ShippedContent::read(self.0.path(), "main").unwrap()
        }

        fn since(&self, before: &ShippedContent) -> Comparison {
            before.compared_to(&self.shipped())
        }

        /// Commits `change` on `main` and merges it into the branch.
        fn merge_main(&self, change: impl Fn(&Repo)) {
            self.git(&["checkout", "-q", "main"]);
            change(self);
            self.commit("main moves");
            self.git(&["update-ref", "refs/remotes/origin/main", "main"]);
            self.git(&["checkout", "-q", "feature"]);
            self.git(&["merge", "-q", "--no-edit", "origin/main"]);
        }
    }

    #[test]
    fn committing_and_cleanly_merging_the_target_keep_the_work() {
        let repo = Repo::with_work();
        let before = repo.shipped();
        repo.commit("work");
        assert_eq!(repo.since(&before), Comparison::Same, "committed");
        repo.merge_main(|repo| repo.write("theirs.txt", "theirs\n"));
        assert_eq!(repo.since(&before), Comparison::Same, "another file");
        // The same file: its bytes and its lines' places change, the branch's change doesn't.
        repo.merge_main(|repo| repo.edit("both.txt", "9\n", "nine\nand more\n"));
        repo.merge_main(|repo| repo.edit("both.txt", "10\n", "ten\n"));
        let merged = repo.shipped();
        assert_ne!(before, merged);
        assert_eq!(
            before.compared_to(&merged),
            Comparison::Same,
            "another part of the file"
        );
    }

    #[test]
    fn another_branch_says_nothing_about_the_work() {
        let repo = Repo::with_work();
        repo.commit("work");
        let before = repo.shipped();
        for args in [["checkout", "-q", "--detach"], ["checkout", "-q", "main"]] {
            repo.git(&args);
            assert_eq!(repo.since(&before), Comparison::OtherBranch, "{args:?}");
        }
    }

    #[test]
    fn every_edit_changes_the_work() {
        type Edit = fn(&Repo);
        let edits: [(&str, Edit); 7] = [
            ("an edit", |repo| repo.edit("both.txt", "5\n", "five\n")),
            ("a line moved within its file", |repo| {
                repo.edit("both.txt", "two\n3\n", "3\ntwo\n")
            }),
            ("a new file edited", |repo| repo.write("new.txt", "newer\n")),
            ("an untracked file", |repo| repo.write("untracked.txt", "u\n")),
            ("a deleted file", |repo| {
                std::fs::remove_file(repo.0.path().join("other.txt")).unwrap()
            }),
            ("a mode", |repo| {
                let file = repo.0.path().join("both.txt");
                std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap()
            }),
            ("the work undone", |repo| repo.edit("both.txt", "two\n", "2\n")),
        ];
        for (what, edit) in edits {
            let repo = Repo::with_work();
            repo.commit("work");
            let before = repo.shipped();
            edit(&repo);
            let edited = repo.shipped();
            assert_eq!(before.compared_to(&edited), Comparison::Changed, "{what}");
            repo.commit("again");
            assert_eq!(repo.since(&edited), Comparison::Same, "{what}, committed");
        }
    }

    #[test]
    fn a_merge_that_alters_the_work_changes_it() {
        let repo = Repo::with_work();
        repo.commit("work");
        let before = repo.shipped();
        repo.merge_main(|repo| repo.write("theirs.txt", "theirs\n"));
        repo.edit("both.txt", "two\n", "zwei\n");
        assert_eq!(repo.since(&before), Comparison::Changed);
    }

    #[test]
    fn a_checkout_without_the_base_is_typed() {
        let repo = Repo::with_work();
        assert!(matches!(
            ShippedContent::read(repo.0.path(), "missing"),
            Err(ShippedError::Git(DiffError::NoBase { .. }))
        ));
    }
}
