//! Copies of the daemon's state, one a day: the database, and the folders beside it that hold the user's work ([`KEPT`]).
//! What Piton makes again by itself (the search index, its Git repositories, the browser) isn't copied.
//!
//! They're in `<folder>/piton-backups/<host id>/<day>/`, whichever folder the user chose. Every sandbox closes a folder of
//! that name, wherever it is ([`NAME_REGEX`]), so a changed setting leaves neither the old copies nor the new ones open.
//! A copy has its day's name only once it's whole. `daemon/backups.rs` says when one is made.

use std::{
    collections::BTreeSet,
    io::ErrorKind,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

use jiff::civil::Date;

use crate::state::{self, NamedFiles, StateError};

/// The folder of every copy, in the folder the user chose.
pub const NAME: &str = "piton-backups";

/// [`NAME`] anywhere in a path, and everything below it, as a Seatbelt regex, in any case (APFS compares names without).
pub const NAME_REGEX: &str = "/[pP][iI][tT][oO][nN]-[bB][aA][cC][kK][uU][pP][sS](/|$)";

/// A copy that isn't whole yet.
const UNFINISHED: &str = "unfinished";

/// The contents of items' files, whose names say what's in them: they never change.
const CONTENTS: &str = "work-files";

/// The images of unsent prompts, in a folder for each.
const IMAGES: &str = "attachments";

/// The folders beside the database that are copied with it: items' files, chats' memory, what agents showed, and the images
/// of unsent prompts. Each is in every copy, also when it's empty, so restoring one is always the same.
const KEPT: [&str; 4] = [CONTENTS, "chats", "previews", IMAGES];

/// How many days' copies stay, and the newest of how many weeks.
const DAYS: usize = 7;
const WEEKS: usize = 5;

/// Whether `path` is a folder of copies, or in one.
pub fn holds(path: &Path) -> bool {
    path.components()
        .any(|part| part.as_os_str().eq_ignore_ascii_case(NAME))
}

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("its path has to start with / or ~/")]
    NotAbsolute,
    #[error("the folder isn't there")]
    NoFolder,
    #[error("{} is a link, or no folder", path.display())]
    NotAFolder { path: PathBuf },
    #[error("macOS or the folder's permissions don't let Piton write to {}", path.display())]
    NotAllowed { path: PathBuf },
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: std::io::Error },
    #[error(transparent)]
    State(#[from] StateError),
}

type Result<T> = std::result::Result<T, BackupError>;

fn io(path: &Path, source: std::io::Error) -> BackupError {
    let path = path.to_path_buf();
    match source.kind() == ErrorKind::PermissionDenied {
        true => BackupError::NotAllowed { path },
        false => BackupError::Io { path, source },
    }
}

/// A copy that was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Made {
    /// How many files it lacks that its database names, since they're gone from the state folder itself.
    pub lost: usize,
}

/// One host's copies.
#[derive(Debug, Clone)]
pub struct Backups {
    state_dir: PathBuf,
    host: String,
}

impl Backups {
    pub fn new(state_dir: &Path, host: &str) -> Self {
        Self {
            state_dir: state_dir.to_path_buf(),
            host: host.to_string(),
        }
    }

    fn own(&self, folder: &Path) -> PathBuf {
        folder.join(NAME).join(&self.host)
    }

    /// The days that have a copy in `folder`, the oldest first. Nothing else in there is Piton's. An error when nobody can tell,
    /// as while its disk isn't connected.
    pub fn days(&self, folder: &Path) -> Result<Vec<Date>> {
        let own = self.own(folder);
        let entries = match std::fs::read_dir(&own) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound && folder.is_dir() => return Ok(Vec::new()),
            Err(e) if e.kind() == ErrorKind::NotFound => return Err(BackupError::NoFolder),
            Err(e) => return Err(io(&own, e)),
        };
        let mut days: Vec<Date> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let day: Date = name.parse().ok()?;
                (day.to_string() == name).then_some(day)
            })
            .collect();
        days.sort();
        Ok(days)
    }

    /// Makes `day`'s copy in `folder`, then removes those it makes superfluous ([`staying`]). When it fails, every earlier
    /// copy stays.
    pub fn make(&self, folder: &Path, day: Date) -> Result<Made> {
        if !folder.is_absolute() {
            return Err(BackupError::NotAbsolute);
        }
        // Never made here: a disk that isn't connected would get a folder in its place.
        match std::fs::metadata(folder) {
            Ok(found) if found.is_dir() => {}
            Ok(_) => return Err(BackupError::NotAFolder { path: folder.into() }),
            Err(e) if e.kind() == ErrorKind::NotFound => return Err(BackupError::NoFolder),
            Err(e) => return Err(io(folder, e)),
        }
        let (named, own) = (folder.join(NAME), self.own(folder));
        for made in [&named, &own] {
            make_folder(made)?;
            // What a link leads to has another name, which no sandbox closes.
            let found = std::fs::symlink_metadata(made).map_err(|e| io(made, e))?;
            if !found.is_dir() {
                return Err(BackupError::NotAFolder { path: made.clone() });
            }
        }
        let unfinished = own.join(UNFINISHED);
        clear(&unfinished)?;
        let last = self.days(folder)?.last().map(|day| own.join(day.to_string()));
        let whole = own.join(day.to_string());
        let made = self
            .fill(&unfinished, last.as_deref(), || {})
            .and_then(|made| {
                std::fs::rename(&unfinished, &whole).map_err(|e| io(&whole, e))?;
                flush(&own)?;
                Ok(made)
            })
            .inspect_err(|_| {
                let _ = clear(&unfinished);
            })?;
        let days = self.days(folder)?;
        let staying = staying(&days);
        for day in days.iter().filter(|day| !staying.contains(day)) {
            let old = own.join(day.to_string());
            if let Err(e) = std::fs::remove_dir_all(&old) {
                crate::log!("backup: can't remove {}: {e}", old.display());
            }
        }
        Ok(made)
    }

    /// Copies everything into `to`. `last`: the newest whole copy. `between` runs after each copy of the database, before the
    /// files': a test changes them there.
    fn fill(&self, to: &Path, last: Option<&Path>, mut between: impl FnMut()) -> Result<Made> {
        // The files are copied after the database, and one may have been replaced in between: its content is missing then, and
        // both are copied once more. What's missing again is gone from the state folder.
        let missing = match self.copy_once(to, last, &mut between)? {
            missing if missing.is_empty() => missing,
            _ => {
                clear(to)?;
                self.copy_once(to, last, &mut between)?
            }
        };
        for file in &missing {
            crate::log!("backup: {} is gone from the state folder", file.display());
        }
        Ok(Made { lost: missing.len() })
    }

    /// Copies the database, then the files. Those that the copied database names and aren't there.
    fn copy_once(&self, to: &Path, last: Option<&Path>, between: &mut impl FnMut()) -> Result<Vec<PathBuf>> {
        make_folder(to)?;
        let database = to.join(state::FILE);
        state::export(&self.state_dir.join(state::FILE), &database)?;
        flush(&database)?;
        let NamedFiles { contents, images } = state::check_copy(&database)?;
        between();
        for name in KEPT {
            let last = last.map(|last| last.join(name));
            copy_folder(&self.state_dir.join(name), &to.join(name), last.as_deref())?;
        }
        let contents = contents
            .iter()
            .map(|content| Path::new(CONTENTS).join(content.as_str()));
        let images = images
            .iter()
            .map(|(draft, image)| Path::new(IMAGES).join(draft).join(image));
        Ok(contents.chain(images).filter(|file| !to.join(file).is_file()).collect())
    }
}

/// Which of `days`, the oldest first, stay: the newest [`DAYS`], and the newest of each of the newest [`WEEKS`]. Counted in
/// copies, so after a time without any, the old ones are still there.
fn staying(days: &[Date]) -> BTreeSet<Date> {
    let mut staying: BTreeSet<Date> = days.iter().rev().take(DAYS).copied().collect();
    let mut weeks = BTreeSet::new();
    for day in days.iter().rev() {
        if weeks.len() == WEEKS {
            break;
        }
        let week = day.iso_week_date();
        if weeks.insert((week.year(), week.week())) {
            staying.insert(*day);
        }
    }
    staying
}

/// Makes `folder` in one that's there, only the user's to open.
fn make_folder(folder: &Path) -> Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(folder) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => Err(io(folder, e)),
        Ok(()) | Err(_) => Ok(()),
    }
}

fn clear(folder: &Path) -> Result<()> {
    match std::fs::remove_dir_all(folder) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(io(folder, e)),
        Ok(()) | Err(_) => Ok(()),
    }
}

/// Copies what's in `from`, if it's there, to the new folder `to`, which is made either way. Contents that never change are
/// linked from `last`, the same folder of the last copy. What goes away meanwhile is left out, and so is a file still being
/// written (`.new`).
fn copy_folder(from: &Path, to: &Path, last: Option<&Path>) -> Result<()> {
    make_folder(to)?;
    let entries = match std::fs::read_dir(from) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io(from, e)),
    };
    for entry in entries {
        let entry = entry.map_err(|e| io(from, e))?;
        let (source, target) = (entry.path(), to.join(entry.file_name()));
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(io(&source, e)),
        };
        if kind.is_dir() {
            copy_folder(&source, &target, None)?;
        } else if kind.is_file() && source.extension().is_none_or(|ending| ending != "new") {
            // A disk that can't have two names for a file gets a copy.
            let linked = to.ends_with(CONTENTS)
                && last.is_some_and(|last| std::fs::hard_link(last.join(entry.file_name()), &target).is_ok());
            if !linked {
                copy(&source, &target)?;
            }
        }
    }
    Ok(())
}

/// On one disk, macOS has both files share their blocks.
fn copy(from: &Path, to: &Path) -> Result<()> {
    match std::fs::copy(from, to) {
        Ok(_) => flush(to),
        Err(e) if e.kind() == ErrorKind::NotFound && !from.exists() => Ok(()),
        Err(e) => Err(io(to, e)),
    }
}

/// Has the disk write a file or folder out: a copy gets its name only after that, and a later one links to its files.
fn flush(path: &Path) -> Result<()> {
    // A network disk doesn't know macOS's full flush, and writes out by its own rules.
    const UNKNOWN: [i32; 3] = [libc::ENOTSUP, libc::ENOTTY, libc::EINVAL];
    match std::fs::File::open(path).and_then(|file| file.sync_all()) {
        Err(e) if !e.raw_os_error().is_some_and(|code| UNKNOWN.contains(&code)) => Err(io(path, e)),
        Ok(()) | Err(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests;
