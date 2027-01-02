//! An attempt's `scratch/`: how much is in it, and removing it. Nothing else has these files, so only what the user saw goes,
//! and an agent may change the folder at every step:
//!
//! 1. It's moved aside in one rename ([`WorkFolder::set_scratch_aside`]), and counted there. When it isn't what the user saw, it
//!    goes back.
//! 2. All of it is removed ([`Aside::remove`]).
//!
//! Every folder is opened from the one it's in, never by a path and never through a link, and a link is removed as one. What's
//! left of a removal that stopped is offered next.

use std::{
    collections::HashSet,
    ffi::{OsStr, OsString},
    os::{
        fd::{AsFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Path, PathBuf},
    time::Duration,
};

use nix::{
    dir::Dir,
    errno::Errno,
    fcntl::AtFlags,
    sys::stat::{FileStat, Mode, fchmod, fstat, fstatat},
    unistd::{UnlinkatFlags, unlinkat},
};
use serde::{Deserialize, Serialize};

use super::{
    Refusal, SCRATCH, WorkFolder,
    read::{FOLDER, Kind, enter, identity, kind, size},
};
use crate::{
    agent::{RenameFailed, rename_exclusive},
    project::{
        deletion::FolderOnDisk,
        place::CheckoutPlace,
        private_files::{Exposure, check_work_name},
    },
};

/// Where `scratch/` is while it's removed, beside it. It has a dot, so nothing in it is saved.
pub const REMOVED_SCRATCH: &str = ".removed-scratch";

/// How many folders deep it may be: each one is open while what's in it is removed.
const DEPTH: usize = 100;

/// How often a folder is gone over before it's one that something still writes to: macOS's listing of a folder can skip
/// names while others are removed (`project::deletion`).
const PASSES: usize = 50;
const PASS_PAUSE: Duration = Duration::from_millis(20);

/// What there is to remove, as the user is shown it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scratch {
    pub folder: FolderOnDisk,
    /// Everything that isn't a folder. One with several names in there counts once.
    pub files: u64,
    pub bytes: u64,
}

/// Why nothing is removed, or not all of it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScratchRefusal {
    #[error("the scratch files changed since you looked, so nothing was removed: look again")]
    Changed,
    #[error("{}: {why}", path.display())]
    Refused { path: PathBuf, why: Refusal },
    #[error("nothing was removed: {0}")]
    Exposed(#[from] Exposure),
    #[error("the scratch files can't be moved aside, so nothing was removed: {message}")]
    NotMoved { message: String },
    #[error("the scratch files are in {} now, and couldn't be moved back: {message}", rest.display())]
    NotBack { rest: PathBuf, message: String },
    #[error("not everything was removed, and the rest is in {}: {}: {why}", rest.display(), path.display())]
    Stopped { rest: PathBuf, path: PathBuf, why: Refusal },
}

/// An entry, and what's wrong with it.
type Failed = (PathBuf, Refusal);

type Result<T> = std::result::Result<T, ScratchRefusal>;

/// The moments between two steps, for tests to act in as an agent could.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step<'a> {
    /// The folder the user saw is there, and not moved yet.
    Found,
    Moved,
    /// What's moved is what they saw.
    Counted,
    /// Before the folder `name` is opened to remove what's in it.
    Entering {
        name: &'a OsStr,
    },
}

type Watch<'w> = &'w mut dyn FnMut(Step<'_>);

/// `scratch/`, moved to where it's removed, with what the user saw in it.
pub struct Aside {
    /// The attempt's folder.
    parent: OwnedFd,
    folder: OwnedFd,
    device: libc::dev_t,
    from: Origin,
    path: PathBuf,
}

/// How what's aside came there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// It was moved just now.
    Scratch,
    /// An earlier removal left it.
    Earlier,
}

impl WorkFolder {
    /// What there is to remove: the rest of an earlier removal first. None without any file.
    pub fn scratch(&self) -> Result<Option<Scratch>> {
        let parent = self.itself().map_err(|why| self.refusal("", why))?;
        if let Some(rest) = self.inside_of(&parent, REMOVED_SCRATCH)? {
            return Ok(Some(self.counted(&rest, REMOVED_SCRATCH)?));
        }
        let Some(folder) = self.inside_of(&parent, SCRATCH)? else {
            return Ok(None);
        };
        let found = self.counted(&folder, SCRATCH)?;
        Ok((found.files > 0).then_some(found))
    }

    /// Moves what the user saw aside. None when nothing is there any more. `place` is the project's source.
    pub fn set_scratch_aside(&self, place: &CheckoutPlace, seen: &Scratch) -> Result<Option<Aside>> {
        self.set_scratch_aside_watched(place, seen, &mut |_| {})
    }

    pub(super) fn set_scratch_aside_watched(
        &self,
        place: &CheckoutPlace,
        seen: &Scratch,
        watch: Watch<'_>,
    ) -> Result<Option<Aside>> {
        let parent = self.itself().map_err(|why| self.refusal("", why))?;
        let (folder, from) = match self.inside_of(&parent, REMOVED_SCRATCH)? {
            Some(rest) => (rest, Origin::Earlier),
            None => {
                let Some(there) = self.inside_of(&parent, SCRATCH)? else {
                    return Ok(None);
                };
                if self.on_disk(&there, SCRATCH)? != seen.folder {
                    return Err(ScratchRefusal::Changed);
                }
                check_work_name(place, &self.shared_name(REMOVED_SCRATCH))?;
                watch(Step::Found);
                rename(&parent, SCRATCH, REMOVED_SCRATCH).map_err(|message| ScratchRefusal::NotMoved { message })?;
                watch(Step::Moved);
                match self.inside_of(&parent, REMOVED_SCRATCH) {
                    Ok(Some(moved)) => (moved, Origin::Scratch),
                    // It was exchanged right before the move, for a link or a file, or taken away since.
                    Ok(None) => return Err(ScratchRefusal::Changed),
                    Err(why) => {
                        self.back(&parent)?;
                        return Err(why);
                    }
                }
            }
        };
        let counted = self.counted(&folder, REMOVED_SCRATCH);
        let device = identity(&folder)
            .map_err(|why| self.refusal(REMOVED_SCRATCH, why))?
            .device;
        let aside = Aside {
            parent,
            folder,
            device,
            from,
            path: self.path_of(REMOVED_SCRATCH),
        };
        match counted {
            Ok(counted) if counted == *seen => Ok(Some(aside)),
            Ok(_) => {
                aside.put_back()?;
                Err(ScratchRefusal::Changed)
            }
            Err(why) => {
                aside.put_back()?;
                Err(why)
            }
        }
    }

    fn back(&self, parent: &OwnedFd) -> Result<()> {
        rename(parent, REMOVED_SCRATCH, SCRATCH).map_err(|message| ScratchRefusal::NotBack {
            rest: self.path_of(REMOVED_SCRATCH),
            message,
        })
    }

    /// The folder `name` at the top of the open work folder.
    fn inside_of(&self, parent: &OwnedFd, name: &str) -> Result<Option<OwnedFd>> {
        let device = identity(parent).map_err(|why| self.refusal("", why))?.device;
        match enter(parent, OsStr::new(name), Some(device)) {
            Ok(folder) => Ok(Some(folder)),
            Err(Refusal::Gone) => Ok(None),
            Err(why) => Err(self.refusal(name, why)),
        }
    }

    fn on_disk(&self, folder: &OwnedFd, name: &str) -> Result<FolderOnDisk> {
        let unreadable = |e: std::io::Error| Refusal::Unreadable { message: e.to_string() };
        FolderOnDisk::of_open(folder).map_err(|e| self.refusal(name, unreadable(e)))
    }

    fn counted(&self, folder: &OwnedFd, name: &str) -> Result<Scratch> {
        let mut counted = Scratch {
            folder: self.on_disk(folder, name)?,
            files: 0,
            bytes: 0,
        };
        count(folder, &self.path_of(name), 0, &mut counted, &mut HashSet::new())
            .map_err(|(path, why)| ScratchRefusal::Refused { path, why })?;
        Ok(counted)
    }

    fn refusal(&self, name: &str, why: Refusal) -> ScratchRefusal {
        ScratchRefusal::Refused {
            path: self.path_of(name),
            why,
        }
    }
}

impl Aside {
    /// Gives it its name again, unless it's the rest of an earlier removal.
    pub fn put_back(self) -> Result<()> {
        match self.from {
            Origin::Earlier => Ok(()),
            Origin::Scratch => {
                rename(&self.parent, REMOVED_SCRATCH, SCRATCH).map_err(|message| ScratchRefusal::NotBack {
                    rest: self.path,
                    message,
                })
            }
        }
    }

    /// Removes it.
    pub fn remove(self) -> Result<()> {
        self.remove_watched(&mut |_| {})
    }

    pub(super) fn remove_watched(self, watch: Watch<'_>) -> Result<()> {
        watch(Step::Counted);
        let removed = self.empty(&self.folder, &self.path, 0, watch).and_then(|()| {
            match unlinkat(&self.parent, REMOVED_SCRATCH, UnlinkatFlags::RemoveDir) {
                Ok(()) | Err(Errno::ENOENT) => Ok(()),
                Err(Errno::ENOTEMPTY | Errno::EEXIST) => Err((self.path.clone(), Refusal::Changing)),
                Err(e) => Err((self.path.clone(), e.into())),
            }
        });
        removed.map_err(|(path, why)| ScratchRefusal::Stopped {
            rest: self.path.clone(),
            path,
            why,
        })
    }

    /// Removes all that's in the open folder `dir`, which is at `path`.
    fn empty(&self, dir: &OwnedFd, path: &Path, depth: usize, watch: Watch<'_>) -> std::result::Result<(), Failed> {
        let here = |why| (path.to_path_buf(), why);
        if depth > DEPTH {
            return Err(here(Refusal::TooDeep { limit: DEPTH }));
        }
        writable(dir).map_err(here)?;
        for pass in 0..PASSES {
            // The second look is the ordinary one, which finds it empty.
            if pass > 1 {
                std::thread::sleep(PASS_PAUSE);
            }
            // All of them before the first is removed.
            let names = names(dir).map_err(here)?;
            if names.is_empty() {
                return Ok(());
            }
            for name in names {
                self.remove_one(dir, path, &name, depth, watch)?;
            }
        }
        Err(here(Refusal::Changing))
    }

    /// Removes the entry `name`, with all that's in it.
    fn remove_one(
        &self,
        dir: &OwnedFd,
        path: &Path,
        name: &OsStr,
        depth: usize,
        watch: Watch<'_>,
    ) -> std::result::Result<(), Failed> {
        let at = path.join(name);
        let here = |why| (at.clone(), why);
        let Some(stat) = look(dir, name).map_err(here)? else {
            return Ok(());
        };
        let removed = match is_folder(&stat) {
            false => unlinkat(dir, name, UnlinkatFlags::NoRemoveDir),
            true => {
                watch(Step::Entering { name });
                let inside = enter(dir, name, Some(self.device)).map_err(here)?;
                self.empty(&inside, &at, depth + 1, watch)?;
                unlinkat(dir, name, UnlinkatFlags::RemoveDir)
            }
        };
        match removed {
            // One that isn't empty again is gone over with the next pass.
            Ok(()) | Err(Errno::ENOENT | Errno::ENOTEMPTY | Errno::EEXIST) => Ok(()),
            Err(e) => Err(here(e.into())),
        }
    }
}

/// Renames `from` to `to` in the open folder `dir`, never over something.
fn rename(dir: &OwnedFd, from: &str, to: &str) -> std::result::Result<(), String> {
    rename_exclusive(dir, OsStr::new(from), dir, OsStr::new(to)).map_err(|failed| match failed {
        RenameFailed::Exists => format!("there's a {to} already"),
        RenameFailed::OtherVolume => Errno::EXDEV.desc().into(),
        RenameFailed::Os(e) => e.desc().into(),
    })
}

/// Adds what's in the open folder `dir`, which is at `path`. What goes away meanwhile isn't counted. `seen` has the inodes of files
/// with several names, which count once.
fn count(
    dir: &OwnedFd,
    path: &Path,
    depth: usize,
    counted: &mut Scratch,
    seen: &mut HashSet<libc::ino_t>,
) -> std::result::Result<(), Failed> {
    let at_folder = |why| (path.to_path_buf(), why);
    if depth > DEPTH {
        return Err(at_folder(Refusal::TooDeep { limit: DEPTH }));
    }
    let device = identity(dir).map_err(at_folder)?.device;
    for name in names(dir).map_err(at_folder)? {
        let at = path.join(&name);
        let here = |why| (at.clone(), why);
        let Some(stat) = look(dir, &name).map_err(here)? else {
            continue;
        };
        if stat.st_dev != device {
            return Err(here(Refusal::OtherVolume));
        }
        if is_folder(&stat) {
            match enter(dir, &name, Some(device)) {
                Ok(inside) => count(&inside, &at, depth + 1, counted, seen)?,
                Err(Refusal::Gone) => {}
                Err(why) => return Err(here(why)),
            }
        } else if stat.st_nlink == 1 || seen.insert(stat.st_ino) {
            counted.files += 1;
            counted.bytes = counted.bytes.saturating_add(size(&stat));
        }
    }
    Ok(())
}

/// The names in the open folder `dir`.
fn names(dir: &OwnedFd) -> std::result::Result<Vec<OsString>, Refusal> {
    // Opened anew: a copy of `dir` would go on where the last listing ended.
    let mut listing = Dir::openat(dir, ".", FOLDER, Mode::empty())?;
    let mut names = Vec::new();
    for entry in listing.iter() {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if name != b"." && name != b".." {
            names.push(OsStr::from_bytes(name).to_os_string());
        }
    }
    Ok(names)
}

/// What's at `name` itself; none when it's gone.
fn look(dir: &OwnedFd, name: &OsStr) -> std::result::Result<Option<FileStat>, Refusal> {
    match fstatat(dir, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(stat)),
        Err(Errno::ENOENT) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn is_folder(stat: &FileStat) -> bool {
    match kind(stat) {
        Ok(Kind::Folder) => true,
        // A link is refused where a file is read. Here it's one more name to remove.
        Ok(Kind::File | Kind::Other(_)) | Err(_) => false,
    }
}

/// Lets its entries be removed: some tools make their folders read-only, such as Go's module cache.
fn writable(dir: &impl AsFd) -> std::result::Result<(), Refusal> {
    let mode = Mode::from_bits_truncate(fstat(dir)?.st_mode);
    match mode.contains(Mode::S_IRWXU) {
        true => Ok(()),
        false => Ok(fchmod(dir, mode | Mode::S_IRWXU)?),
    }
}

#[cfg(test)]
mod tests;
