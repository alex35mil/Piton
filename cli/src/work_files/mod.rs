//! The files of an item's work folder (`.piton/.local/work/P-12` in a project's source), which agents write and the
//! daemon reads. Any sandboxed session of the project can change that folder at any moment, and the daemon runs outside
//! their sandbox. So a [`WorkFolder`] is the only way the daemon reads one: it takes only regular files that are really
//! in the folder, within [`Limits`], and says why it refused anything else. It reads nothing in a project whose shared
//! folder the user closed anything in. How, and why
//! each step is needed: `read` and "Reading work folders" in docs/design.md.
//!
//! What's kept of what it finds is `document` (Markdown, with its revisions) and `contents` (other files). `scratch` is the one
//! thing it removes.
//!
//! Reading blocks: call it from a blocking task.

mod contents;
mod document;
mod read;
mod scratch;
#[cfg(test)]
mod tests;

use std::{fmt, path::PathBuf};

pub use self::{
    contents::{ContentId, Contents},
    document::{
        AttemptFolder, ConflictId, Document, DocumentConflict, DocumentId, DocumentRevision, Edited, Fit, FoundIn,
        ItemFile, KeptAs, RevisionBy, RevisionNumber, SCRATCH, SeenConflict, WORK, attempt_name, fit,
    },
    read::WorkFolder,
    scratch::{REMOVED_SCRATCH, Scratch, ScratchRefusal},
};
use crate::project::place::PlaceRefusal;

/// How much one pass over a folder takes: the life of one [`WorkFolder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Bytes of one file.
    pub file: u64,
    /// Bytes of all files.
    pub total: u64,
    /// Files.
    pub files: usize,
    /// Entries a listing looks at, whatever they are.
    pub entries: usize,
    /// Folders on the way to a file, inside the work folder.
    pub depth: usize,
}

impl Limits {
    pub const WORK_FOLDER: Limits = Limits {
        file: 20 * 1024 * 1024,
        total: 200 * 1024 * 1024,
        files: 1_000,
        entries: 10_000,
        depth: 16,
    };
}

/// A name inside a folder: `designs/a.html`. Never absolute, and no part leads elsewhere.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WorkPath(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{name:?} isn't a name inside the folder")]
pub struct BadName {
    pub name: String,
}

impl WorkPath {
    pub fn parse(name: &str) -> Result<WorkPath, BadName> {
        let plain = |part: &str| !part.is_empty() && part != "." && part != ".." && !part.contains('\0');
        match name.split('/').all(plain) {
            true => Ok(WorkPath(name.into())),
            false => Err(BadName { name: name.into() }),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for WorkPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A file's content, as it was at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkFile {
    pub path: WorkPath,
    pub content: Vec<u8>,
}

/// What a folder has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub files: Vec<ListedFile>,
    /// What's there and isn't in `files`. A folder here stands for everything in it.
    pub refused: Vec<Refused>,
    pub extent: Extent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedFile {
    pub path: WorkPath,
    pub size: u64,
    /// When it was last changed in any way, as the file system says: seconds and nanoseconds.
    pub changed: (i64, i64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// As text to show, since it may not be a [`WorkPath`].
    pub name: String,
    pub why: Refusal,
}

/// Whether a listing names everything there was at one moment. Only then is a file that's in neither list, nor in a refused
/// folder, a file that's gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extent {
    Whole,
    /// It stopped after `looked_at` entries. There are more, which it doesn't name.
    Cut {
        looked_at: usize,
    },
}

/// Why a file or folder isn't taken.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("it's a link")]
    Link,
    #[error("the file has {names} names (hard links), so it may belong elsewhere")]
    HardLinked { names: u64 },
    #[error("it's {0}, not a file")]
    NotAFile(Special),
    #[error("it isn't a folder")]
    NotAFolder,
    #[error("it's on another volume")]
    OtherVolume,
    /// Moved while it was read, or asked for in another spelling.
    #[error("on disk it's at {}", found.display())]
    Elsewhere { found: PathBuf },
    #[error("its name isn't text")]
    NotText,
    #[error("it's larger than {} MB", limit / (1024 * 1024))]
    TooLarge { limit: u64 },
    #[error("the folder's files are larger than {} MB together", limit / (1024 * 1024))]
    FolderTooLarge { limit: u64 },
    #[error("the folder has more than {limit} files")]
    TooManyFiles { limit: usize },
    #[error("it's more than {limit} folders deep")]
    TooDeep { limit: usize },
    #[error("it's being changed")]
    Changing,
    #[error("it's gone")]
    Gone,
    #[error("it can't be read: {message}")]
    Unreadable { message: String },
}

/// What's there instead of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Special {
    Folder,
    Pipe,
    Socket,
    Device,
}

impl fmt::Display for Special {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Special::Folder => "a folder",
            Special::Pipe => "a pipe",
            Special::Socket => "a socket",
            Special::Device => "a device",
        })
    }
}

/// Why a work folder isn't read at all.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FolderRefusal {
    /// There's no such folder: nothing was written yet, or it's gone.
    #[error("{} isn't there", path.display())]
    Missing { path: PathBuf },
    #[error(transparent)]
    Place(#[from] PlaceRefusal),
    /// The user closed something in the project's shared folder, or nobody can tell. The message is for them and for the
    /// session: it names the line and what to do.
    #[error("{message}")]
    Closed { message: String },
    /// Files' times can't be relied on there, and with them the check for hard links.
    #[error("{} is on a disk with the file system {kind}; work files are read only from APFS", checkout.display())]
    FileSystem { checkout: PathBuf, kind: String },
    #[error("{}: {why}", path.display())]
    Refused { path: PathBuf, why: Refusal },
}
