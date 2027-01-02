//! An item's work folder as the daemon writes it: made ready when work on the item starts ([`open_work_folder`]), and several
//! files written at once ([`write_work_files`]). Git is asked about all of them together, before anything is written and
//! again once every content is on disk, as for a single private file.

use std::{
    ffi::OsString,
    os::fd::{AsFd, OwnedFd},
    path::Path,
};

use nix::{
    errno::Errno,
    fcntl::{OFlag, openat, renameat},
    sys::stat::{Mode, mkdirat},
    unistd::symlinkat,
};

use super::{Exposure, Kind, MissingRule, NewMode, Over, PrivateFile, RuleAdded, Unseen, WriteFailed, cant_tell};
use crate::{
    agent::{Walk, can_put, regular_file, walk},
    project::{Relation, SHARED_PATH, place::CheckoutPlace},
};

/// How many files are written with one question to Git: each holds a few open folders until then.
const TOGETHER: usize = 50;

/// One file of a work folder to write.
#[derive(Debug, Clone, Copy)]
pub struct WorkFileWrite<'a> {
    /// Below `.piton/.local/`.
    pub path: &'a str,
    pub content: &'a [u8],
    pub over: Over<'a>,
}

/// Makes the folder `folder` (below `.piton/.local/`) ready for an agent in `place`, which writes there by itself from then on:
/// Git ignores it, and a worker's link leads to it. What's missing for that is added, in the source and the worker: the
/// line in the repository's own exclude file, which is answered, and the link, unless something else is in its place. Whatever
/// can refuse is looked at in both before the first change; a failure after that says which lines were added.
pub fn open_work_folder(place: &CheckoutPlace, folder: &str) -> Result<Vec<RuleAdded>, WriteFailed> {
    let source = CheckoutPlace::kept_source(place.source()).map_err(Exposure::from)?;
    let opening = |place: &CheckoutPlace| {
        let mut file = PrivateFile::work_file(place, folder)?;
        file.kind = Kind::WorkFile {
            place: Some(Box::new(place.clone())),
            missing_rule: MissingRule::Added,
        };
        Ok::<_, Exposure>(file)
    };
    let in_source = opening(&source)?;
    let in_worker = match place.relation() {
        Relation::Source => None,
        Relation::Worker { .. } => Some((opening(place)?, PrivateFile::link_of(place, MissingRule::Added))),
    };
    in_source.needs_rule()?;
    free_for_folder(&in_source.target)?;
    can_put(&in_source.target)?;
    if let Some((_, link)) = &in_worker {
        link.needs_rule()?;
        free_for_link(place, &link.target)?;
        can_put(&link.target)?;
    }

    let mut added = Vec::new();
    let mut open = || -> Result<(), WriteFailed> {
        added.extend(in_source.prepare()?);
        make_folder(&source, folder)?;
        if let Some((file, link)) = &in_worker {
            added.extend(link.prepare()?);
            make_link(place)?;
            file.check()?;
        }
        Ok(())
    };
    match open() {
        Ok(()) => Ok(added),
        Err(failed) => Err(added
            .into_iter()
            .rev()
            .fold(failed, |failed, added| failed.after(Some(added)))),
    }
}

/// Refuses the name `relative` (below `.piton/.local/`) for something that gets it by a rename, when Git could pick it up
/// there.
pub fn check_work_name(place: &CheckoutPlace, relative: &str) -> Result<(), Exposure> {
    PrivateFile::work_file(place, relative)?.check()
}

/// Refuses when something else than a folder is at `path`.
fn free_for_folder(path: &Path) -> Result<(), Exposure> {
    match std::fs::symlink_metadata(path) {
        Ok(there) if there.is_dir() => Ok(()),
        Ok(_) => Err(Exposure::Redirected { path: path.into() }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(cant_tell(path, e)),
    }
}

/// Refuses when something else than the link to the source's work files is at `link`, in the worker `place`. The link may lead
/// to a folder that isn't made yet.
fn free_for_link(place: &CheckoutPlace, link: &Path) -> Result<(), Exposure> {
    let shared = place.source().join(SHARED_PATH);
    match std::fs::symlink_metadata(link) {
        Ok(there) => {
            let leads = there.is_symlink()
                && (std::fs::read_link(link).is_ok_and(|to| to == shared)
                    || std::fs::canonicalize(link).is_ok_and(|to| to == shared));
            match leads {
                true => Ok(()),
                false => Err(Exposure::NotLinked {
                    path: link.into(),
                    shared,
                }),
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(cant_tell(link, e)),
    }
}

fn make_folder(source: &CheckoutPlace, folder: &str) -> Result<(), WriteFailed> {
    let path = source.source().join(SHARED_PATH).join(folder);
    let gone = || cant_tell(&path, "a folder on the way is gone");
    let (name, dirs) = walk(source.source(), &path, Walk::Create)?.ok_or_else(gone)?;
    let dir = dirs.last().ok_or_else(gone)?;
    match mkdirat(dir.as_fd(), name.as_os_str(), Mode::from_bits_truncate(0o755)) {
        Ok(()) | Err(Errno::EEXIST) => {}
        Err(e) => return Err(e.into()),
    }
    // What was there already has to be a folder.
    let directory = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    match openat(dir.as_fd(), name.as_os_str(), directory, Mode::empty()) {
        Ok(_) => Ok(()),
        Err(_) => Err(Exposure::Redirected { path }.into()),
    }
}

/// Makes the worker's link to the source's work files when nothing is in its place. Whether what's there leads to them is
/// the check's to say.
fn make_link(worker: &CheckoutPlace) -> Result<(), WriteFailed> {
    let path = worker.checkout().join(SHARED_PATH);
    let gone = || cant_tell(&path, "a folder on the way is gone");
    let (name, dirs) = walk(worker.checkout(), &path, Walk::Create)?.ok_or_else(gone)?;
    let dir = dirs.last().ok_or_else(gone)?;
    match symlinkat(&worker.source().join(SHARED_PATH), dir.as_fd(), name.as_os_str()) {
        Ok(()) | Err(Errno::EEXIST) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Writes `files`, each atomically. Git is asked about [`TOGETHER`] of them at once; when it could pick up any, none of those is
/// written. What became of each, in their order: one that isn't what its [`Over::Exactly`] says stays, and the others are
/// written.
pub fn write_work_files(
    place: &CheckoutPlace,
    files: &[WorkFileWrite<'_>],
) -> Result<Vec<Result<(), WriteFailed>>, WriteFailed> {
    let mut outcomes = Vec::new();
    for files in files.chunks(TOGETHER) {
        outcomes.extend(write_together(place, files, &mut || {})?);
    }
    Ok(outcomes)
}

/// Where a file goes: its folder, open, and what it's called there.
struct Spot {
    name: OsString,
    dirs: Vec<OwnedFd>,
    /// Its permissions, when it's there.
    mode: Option<Mode>,
}

impl Spot {
    fn of(file: &PrivateFile, over: Over<'_>) -> Result<Spot, WriteFailed> {
        let changed = || Exposure::Changed {
            path: file.target.clone(),
        };
        file.still(over, &file.root())?;
        let (name, dirs) = walk(&file.root(), &file.target, Walk::Create)?.ok_or_else(changed)?;
        let mode = regular_file(dirs.last().ok_or_else(changed)?, &name, &file.target)?;
        Ok(Spot { name, dirs, mode })
    }

    fn dir(&self) -> &OwnedFd {
        self.dirs.last().expect("the walk starts at the root")
    }
}

/// `meanwhile` runs once every content is on disk, before the last look.
pub(super) fn write_together(
    place: &CheckoutPlace,
    files: &[WorkFileWrite<'_>],
    meanwhile: &mut dyn FnMut(),
) -> Result<Vec<Result<(), WriteFailed>>, WriteFailed> {
    let private = files
        .iter()
        .map(|file| PrivateFile::work_file(place, file.path))
        .collect::<Result<Vec<_>, _>>()?;
    let Some((first, others)) = private.split_first() else {
        return Ok(Vec::new());
    };
    let check = || match first.lacks_rule_with(others)? {
        None => Ok(()),
        Some(not_ignored) => Err(not_ignored),
    };
    check()?;
    let spots: Vec<Result<Spot, WriteFailed>> = (files.iter().zip(&private))
        .map(|(file, private)| Spot::of(private, file.over))
        .collect();
    let contents: Vec<Option<std::io::Result<Unseen<'_>>>> = (files.iter().zip(&spots))
        .map(|(file, spot)| {
            let spot = spot.as_ref().ok()?;
            let mode = spot.mode.ok_or(NewMode::Readable);
            Some(Unseen::create(spot.dir(), &spot.name, file.content, mode))
        })
        .collect();
    meanwhile();
    check()?;
    let put: Vec<Option<Result<(), WriteFailed>>> = (files.iter().zip(&private).zip(contents))
        .map(|((file, private), content)| Some(put(file, private, content?)))
        .collect();
    let outcomes = spots.into_iter().zip(put).map(|(spot, put)| match (spot, put) {
        (Err(failed), _) => Err(failed),
        (Ok(_), Some(put)) => put,
        (Ok(spot), None) => unreachable!("{:?} had a place and no content", spot.name),
    });
    Ok(outcomes.collect())
}

/// Gives a content that Git can't pick up its name.
fn put(
    file: &WorkFileWrite<'_>,
    private: &PrivateFile,
    content: std::io::Result<Unseen<'_>>,
) -> Result<(), WriteFailed> {
    let content = content?;
    if !private.leads_to(content.dir) || !content.holds(file.content) {
        return Err(Exposure::Changed {
            path: private.target.clone(),
        }
        .into());
    }
    // Last: Git took a while to answer.
    private.still(file.over, &private.root())?;
    renameat(content.git.as_fd(), content.name, content.dir.as_fd(), content.name)?;
    Ok(())
}
