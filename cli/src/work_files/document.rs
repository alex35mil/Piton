//! What's kept of a work folder: Markdown files as documents, with a revision for every text Piton read or was given, and the
//! newest version of other files. Here is which file is which, where an attempt's folder is, and how a changed text fits
//! with the one a document shows. `state/documents.rs` keeps documents and is the only writer.

use serde::{Deserialize, Serialize};

use super::{ContentId, WorkPath};
use crate::{
    sync::merge,
    work::{AttemptId, ItemNumber, WrittenWith},
};

/// Experiments, at the top of an attempt's folder: never saved.
pub const SCRATCH: &str = "scratch";

/// The work folders, in a project's shared folder.
pub const WORK: &str = "work";

/// A document's number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DocumentId(pub u64);

/// A conflict's number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ConflictId(pub u64);

/// A revision in its document, from 1.
pub type RevisionNumber = u32;

/// A Markdown file of an attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub id: DocumentId,
    pub attempt: AttemptId,
    pub path: WorkPath,
    /// The revision it shows.
    pub shown: RevisionNumber,
    /// The one its file in the source has, as far as Piton knows. None: it was never written there.
    pub in_folder: Option<RevisionNumber>,
    /// The open ones, the oldest first.
    pub conflicts: Vec<DocumentConflict>,
    /// Since when its file is deleted.
    pub removed_at: Option<u64>,
}

impl Document {
    /// The conflict with what its file has.
    pub fn folder_conflict(&self) -> Option<&DocumentConflict> {
        self.conflicts.iter().find(|conflict| match conflict.found {
            FoundIn::Folder => true,
            FoundIn::Edit => false,
        })
    }

    /// Whether its file is to get the text it shows.
    pub fn owes_file(&self) -> bool {
        self.removed_at.is_none() && self.folder_conflict().is_none() && self.in_folder != Some(self.shown)
    }
}

/// A version that changes the same lines as the one that's shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocumentConflict {
    pub id: ConflictId,
    /// The revision both started from.
    pub base: Option<RevisionNumber>,
    pub theirs: RevisionNumber,
    pub found: FoundIn,
    pub found_at: u64,
}

/// A conflict as the user saw it when they chose: both sides can go on meanwhile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenConflict {
    pub id: ConflictId,
    pub shown: RevisionNumber,
    pub theirs: RevisionNumber,
}

/// Where the version that isn't shown came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FoundIn {
    /// The file, which still has it.
    Folder,
    /// An edit in an app or with a tool.
    Edit,
}

/// Who wrote a revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RevisionBy {
    User,
    Agent(WrittenWith),
    /// It was found in the file: an agent's, or the user's in an editor. Nobody can tell which.
    Folder,
    /// Two versions, merged.
    Piton,
}

/// A revision without its text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocumentRevision {
    pub number: RevisionNumber,
    pub by: RevisionBy,
    pub at: u64,
}

/// What became of an edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edited {
    /// The document shows it, merged with what changed meanwhile.
    Shown,
    /// It clashes with what changed meanwhile. It's kept, and the document shows what it showed.
    Clashes,
}

/// A file that isn't Markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemFile {
    pub path: WorkPath,
    pub content: ContentId,
    pub size: u64,
    pub at: u64,
    /// Since when it's deleted. Its content stays.
    pub removed_at: Option<u64>,
}

/// How a text goes together with the one that's shown, when both started from the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fit {
    /// What's shown has all of it.
    Shown,
    /// It has all of what's shown.
    Theirs,
    /// Both, line by line.
    Merged(String),
    Clash,
}

/// `base` is empty when they have none in common.
pub fn fit(base: &str, shown: &str, theirs: &str) -> Fit {
    if theirs == shown || theirs == base {
        return Fit::Shown;
    }
    if shown == base {
        return Fit::Theirs;
    }
    match merge(base, shown, theirs) {
        None => Fit::Clash,
        Some(both) if both == shown => Fit::Shown,
        Some(both) if both == theirs => Fit::Theirs,
        Some(both) => Fit::Merged(both),
    }
}

/// What a file of an attempt's folder is kept as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeptAs {
    Document,
    File,
    /// It isn't: experiments, another attempt's folder, and names that start with a dot, which are programs' own.
    Nothing,
}

impl KeptAs {
    /// By its path in the attempt's folder alone.
    pub fn of(path: &str) -> KeptAs {
        let top = path.split('/').next().unwrap_or(path);
        let hidden = path.split('/').any(|name| name.starts_with('.'));
        if hidden || top.eq_ignore_ascii_case(SCRATCH) || attempt_named(top).is_some() {
            return KeptAs::Nothing;
        }
        let markdown = path
            .rsplit_once('.')
            .is_some_and(|(_, ending)| ending.eq_ignore_ascii_case("md"));
        match markdown {
            true => KeptAs::Document,
            false => KeptAs::File,
        }
    }
}

/// Which work folder it is: an item's number in its project, and the attempt's in the item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AttemptFolder {
    pub item: ItemNumber,
    pub attempt: u32,
}

impl AttemptFolder {
    /// Below the shared folder: `work/P-12`, or `work/P-12/attempt-2`.
    pub fn path(self) -> WorkPath {
        WorkPath(match self.attempt {
            0 | 1 => format!("{WORK}/{}", self.item),
            later => format!("{WORK}/{}/{}", self.item, attempt_name(later)),
        })
    }

    /// The folder `path`, below the work folders, is in, and its path there, which is empty for the folder itself. None
    /// when it's in no item's.
    pub fn containing(path: &str) -> Option<(AttemptFolder, &str)> {
        let (top, rest) = path.split_once('/').unwrap_or((path, ""));
        let item = ItemNumber::parse(top).filter(|item| item.to_string() == top)?;
        let (next, below) = rest.split_once('/').unwrap_or((rest, ""));
        Some(match attempt_named(next) {
            Some(attempt) => (AttemptFolder { item, attempt }, below),
            None => (AttemptFolder { item, attempt: 1 }, rest),
        })
    }
}

/// The folder of a later attempt, in the first one's.
pub fn attempt_name(attempt: u32) -> String {
    format!("attempt-{attempt}")
}

fn attempt_named(name: &str) -> Option<u32> {
    let attempt = name.strip_prefix("attempt-")?.parse().ok()?;
    (attempt > 1 && attempt_name(attempt) == name).then_some(attempt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_kept_by_its_name() {
        for (path, kept) in [
            ("plan.md", KeptAs::Document),
            ("designs/Board.MD", KeptAs::Document),
            ("designs/a.html", KeptAs::File),
            ("md", KeptAs::File),
            ("scratch/plan.md", KeptAs::Nothing),
            ("Scratch/x", KeptAs::Nothing),
            ("designs/scratch/x.md", KeptAs::Document),
            ("attempt-2/plan.md", KeptAs::Nothing),
            ("attempt-1/plan.md", KeptAs::Document),
            (".plan.md.swp", KeptAs::Nothing),
            ("designs/.DS_Store", KeptAs::Nothing),
            (".git/config", KeptAs::Nothing),
        ] {
            assert_eq!(KeptAs::of(path), kept, "{path}");
        }
    }

    #[test]
    fn a_path_says_whose_folder_it_is_in() {
        let of = |item, attempt| AttemptFolder {
            item: ItemNumber(item),
            attempt,
        };
        for (path, found) in [
            ("P-12", Some((of(12, 1), ""))),
            ("P-12/plan.md", Some((of(12, 1), "plan.md"))),
            ("P-12/designs/a.html", Some((of(12, 1), "designs/a.html"))),
            ("P-12/attempt-2", Some((of(12, 2), ""))),
            ("P-12/attempt-2/designs/a.md", Some((of(12, 2), "designs/a.md"))),
            ("p-12/plan.md", None),
            ("P12/plan.md", None),
            ("notes", None),
            ("", None),
        ] {
            assert_eq!(AttemptFolder::containing(path), found, "{path}");
        }
        assert_eq!(of(12, 1).path().as_str(), "work/P-12");
        assert_eq!(of(12, 3).path().as_str(), "work/P-12/attempt-3");
    }

    #[test]
    fn a_text_fits_or_clashes() {
        let base = "one\n\ntwo\n";
        assert_eq!(fit(base, base, "ONE\n\ntwo\n"), Fit::Theirs);
        assert_eq!(fit(base, "ONE\n\ntwo\n", base), Fit::Shown);
        let merged = Fit::Merged("ONE\n\nTWO\n".into());
        assert_eq!(fit(base, "ONE\n\ntwo\n", "one\n\nTWO\n"), merged);
        assert_eq!(fit(base, "ONE\n\ntwo\n", "ONE\n\nTWO\n"), Fit::Theirs);
        assert_eq!(fit(base, "ONE\n\nTWO\n", "ONE\n\ntwo\n"), Fit::Shown);
        assert_eq!(fit(base, "1\n\ntwo\n", "one!\n\ntwo\n"), Fit::Clash);
        // Nothing in common: two texts that were both new.
        assert_eq!(fit("", "mine\n", "theirs\n"), Fit::Clash);
        assert_eq!(fit("", "", "theirs\n"), Fit::Theirs);
    }
}
