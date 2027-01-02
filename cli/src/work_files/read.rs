//! Opening, listing, and reading a work folder while an agent may change it at every step.
//!
//! - **No path is handed to the system to follow.** [`walk`] opens each folder by itself, from `/`, and refuses a link.
//! - **What counts is the open file,** not what was seen before it was opened: its kind, volume, names, size, and the
//!   path the kernel gives for it ([`WorkFolder::look`]).
//! - **A second name** (a hard link) could be a login's. An agent can remove its own name right after the open, so that
//!   the file seems to have one. For the second walk to find the file again, the name has to be made again, which changes
//!   the file's change time. Two changes get two times because a file is only read once its last change is [`SETTLED`]
//!   ago, on APFS, which keeps nanoseconds.

use std::{
    ffi::OsStr,
    fs::File,
    io::Read,
    os::{
        fd::{AsFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Component, Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use nix::{
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, open, openat},
    sys::stat::{FileStat, Mode, fstat, fstatat},
};

use super::{Extent, FolderRefusal, Limits, ListedFile, Listing, Refusal, Refused, Special, WorkFile, WorkPath};
use crate::{
    config::{LOCAL_DIR, PITON_DIR, Paths},
    launch::{Env, sandbox::shared_folder_is_open},
    project::place::CheckoutPlace,
};

/// How long ago a file's last change has to be: far above what separates two times on APFS (a nanosecond).
const SETTLED: Duration = Duration::from_millis(10);

/// How often the settings are read again when a folder on their way changed meanwhile, as one does when anything is made in it.
const SETTINGS_TRIES: usize = 10;

type Result<T> = std::result::Result<T, Refusal>;

/// A project's work folder, for one pass.
#[derive(Debug)]
pub struct WorkFolder {
    source: PathBuf,
    source_id: Identity,
    /// `.piton/.local/work/P-12`, below the source.
    below: PathBuf,
    folder_id: Identity,
    limits: Limits,
    /// What this pass has read so far.
    read_bytes: u64,
    read_files: usize,
}

/// Which file or folder it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Identity {
    pub device: libc::dev_t,
    inode: libc::ino_t,
}

/// An open file as it is at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Look {
    id: Identity,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

/// The moments between two steps, for tests to act in as an agent could.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Moment<'a> {
    /// The source is open, and its place isn't confirmed yet.
    SourceOpened,
    /// Before the project's settings are read.
    ReadingSettings,
    /// They are read, and nobody has looked yet whether the folders on their way stayed.
    SettingsRead,
    /// Before the folder `name` is opened, on the first or the second walk to a file.
    Entering { walk: Walk, name: &'a str },
    /// Before the file is opened.
    Opening,
    /// The file is open.
    Opened,
    /// The open file passed its checks.
    Checked,
    /// Its content is read.
    Read,
    /// The second walk found the same file.
    FoundAgain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Walk {
    First,
    Second,
}

type Watch<'w> = &'w mut dyn FnMut(Moment<'_>);

fn unwatched(_: Moment<'_>) {}

impl WorkFolder {
    /// The folder `name` (`work/P-12`) in the shared folder of `place`'s project, which is in its source also when
    /// `place` is a worker. Refused when the user closed anything in that shared folder, as the project's configuration says:
    /// it's read with `paths` and the daemon's environment `env`.
    pub fn open(
        place: &CheckoutPlace,
        name: &WorkPath,
        paths: &Paths,
        env: &Env,
        limits: Limits,
    ) -> std::result::Result<WorkFolder, FolderRefusal> {
        Self::open_watched(place, name, paths, env, limits, &mut unwatched)
    }

    pub(super) fn open_watched(
        place: &CheckoutPlace,
        name: &WorkPath,
        paths: &Paths,
        env: &Env,
        limits: Limits,
        watch: Watch<'_>,
    ) -> std::result::Result<WorkFolder, FolderRefusal> {
        let source = place.source();
        let below = Path::new(LOCAL_DIR).join(name.as_str());
        let path = source.join(&below);
        let at_source = |why| refused(source, why);
        let at_folder = |why| refused(&path, why);
        // Without the source or its `.piton`, the work folder isn't there either, and that's the one asked for.
        let on_the_way = |why| match why == Refusal::Gone {
            true => at_folder(why),
            false => at_source(why),
        };
        let on_apfs = |opened: &OwnedFd| match file_system(opened).map_err(at_source)? {
            kind if kind == "apfs" => Ok(()),
            kind => Err(FolderRefusal::FileSystem {
                checkout: source.into(),
                kind,
            }),
        };
        on_apfs(&walk(None, source, &mut |_| {}).map_err(at_source)?)?;
        let (_, first) = way_to_settings(source).map_err(on_the_way)?;
        watch(Moment::SourceOpened);
        place.confirm()?;
        // What was confirmed is at the path now, so it's what was opened only if that's there too.
        let (mut opened, mut way) = way_to_settings(source).map_err(on_the_way)?;
        if !way
            .iter()
            .map(|folder| folder.id)
            .eq(first.iter().map(|folder| folder.id))
        {
            return Err(at_source(Refusal::Changing));
        }
        let mut tries = 0;
        loop {
            watch(Moment::ReadingSettings);
            shared_folder_is_open(place, paths, env).map_err(|why| FolderRefusal::Closed {
                message: why.to_string(),
            })?;
            watch(Moment::SettingsRead);
            // They were read by their path. With a folder on it away for a moment, or another in its place, the project's own
            // lines would be missing. Moving a folder changes it, so what's unchanged was there all the time.
            let (again, after) = way_to_settings(source).map_err(on_the_way)?;
            if after == way {
                break;
            }
            tries += 1;
            if tries == SETTINGS_TRIES {
                return Err(at_source(Refusal::Changing));
            }
            (opened, way) = (again, after);
        }
        let source_id = identity(&opened).map_err(at_source)?;
        if first.last_chunk::<2>().is_none_or(|[source, _]| source.id != source_id) {
            return Err(at_source(Refusal::Changing));
        }
        // It may have been another one before.
        on_apfs(&opened)?;
        let folder = walk(Some((opened, source_id.device)), &below, &mut |_| {}).map_err(at_folder)?;
        is_at(&folder, &path).map_err(at_folder)?;
        let folder_id = identity(&folder).map_err(at_folder)?;
        Ok(WorkFolder {
            source: source.into(),
            source_id,
            below,
            folder_id,
            limits,
            read_bytes: 0,
            read_files: 0,
        })
    }

    /// The folder's files. `skipped` are folders at its top that aren't entered, in any case. In each folder the files
    /// come first, both by name, so a folder over the limits still gives the documents at its top.
    ///
    /// Everything it names was there at one moment: once all is scanned, each folder is looked at again. None of what's in one
    /// that moved or changed since its scan is kept, and the folder is refused. A file moved between two folders can't be
    /// missing from both either.
    pub fn list(&self, skipped: &[&str]) -> Result<Listing> {
        self.list_watched(skipped, &mut |_| {})
    }

    /// `scanning` hears each folder right before its names are read: empty for the work folder.
    pub(super) fn list_watched(&self, skipped: &[&str], scanning: &mut dyn FnMut(&str)) -> Result<Listing> {
        let mut pass = Pass {
            skipped,
            scanning,
            looked_at: 0,
            bytes: 0,
            scanned: Vec::new(),
            listing: Listing {
                files: Vec::new(),
                refused: Vec::new(),
                extent: Extent::Whole,
            },
        };
        self.scan("", &self.folder(Walk::First, &mut unwatched)?, 0, &mut pass)?;
        let Pass {
            scanned, mut listing, ..
        } = pass;
        for Scanned { path, state } in scanned {
            // One in a folder that's refused by now went with it.
            if listing
                .refused
                .iter()
                .any(|refused| path == refused.name || is_in(&path, &refused.name))
            {
                continue;
            }
            let now = self
                .inside(Path::new(&path), Walk::Second, &mut unwatched)
                .and_then(|dir| self.folder_state(&dir, &path));
            let why = match now {
                Ok(now) if now == state => continue,
                Ok(_) => Refusal::Changing,
                Err(why) => why,
            };
            if path.is_empty() {
                return Err(why);
            }
            listing.refuse_folder(path, why);
        }
        Ok(listing)
    }

    /// Lists the open folder `dir`, whose path in the work folder is `path`: empty for that itself.
    fn scan(&self, path: &str, dir: &OwnedFd, depth: usize, pass: &mut Pass) -> Result<()> {
        pass.scanned.push(Scanned {
            path: path.to_string(),
            state: self.folder_state(dir, path)?,
        });
        (pass.scanning)(path);
        let mut names = Vec::new();
        for entry in Dir::from_fd(dir.try_clone().map_err(unreadable)?)?.iter() {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if name == b"." || name == b".." {
                continue;
            }
            if pass.looked_at == self.limits.entries {
                pass.listing.extent = Extent::Cut {
                    looked_at: pass.looked_at,
                };
                break;
            }
            pass.looked_at += 1;
            names.push(OsStr::from_bytes(name).to_os_string());
        }
        names.sort();
        let mut folders = Vec::new();
        for name in names {
            let Some(text) = name.to_str() else {
                pass.listing
                    .refuse(joined(path, &name.to_string_lossy()), Refusal::NotText);
                continue;
            };
            let inside = joined(path, text);
            match self.entry(dir, text) {
                Ok(Entry::Folder) => folders.push((text.to_string(), inside)),
                Ok(Entry::File { size, changed }) => match self.fits(size, pass.bytes, pass.listing.files.len()) {
                    Ok(()) => {
                        pass.bytes += size;
                        pass.listing.files.push(ListedFile {
                            path: WorkPath(inside),
                            size,
                            changed,
                        });
                    }
                    Err(why) => pass.listing.refuse(inside, why),
                },
                Err(why) => pass.listing.refuse(inside, why),
            }
        }
        for (name, inside) in folders {
            if depth == 0 && pass.skipped.iter().any(|skipped| skipped.eq_ignore_ascii_case(&name)) {
                continue;
            }
            let opened = match depth == self.limits.depth {
                true => Err(Refusal::TooDeep {
                    limit: self.limits.depth,
                }),
                false => enter(dir, OsStr::new(&name), Some(self.source_id.device)),
            };
            if let Err(why) = opened.and_then(|opened| self.scan(&inside, &opened, depth + 1, pass)) {
                pass.listing.refuse_folder(inside, why);
            }
        }
        Ok(())
    }

    /// The open folder `dir` as it is now. It has to be at `path` in the work folder.
    fn folder_state(&self, dir: &OwnedFd, path: &str) -> Result<FolderState> {
        let at = match path.is_empty() {
            true => self.source.join(&self.below),
            false => self.path_of(path),
        };
        is_at(dir, &at)?;
        state(dir)
    }

    /// What's at `name` in the open folder `dir`, without opening it.
    fn entry(&self, dir: &OwnedFd, name: &str) -> Result<Entry> {
        let stat = fstatat(dir, name, AtFlags::AT_SYMLINK_NOFOLLOW)?;
        if stat.st_dev != self.source_id.device {
            return Err(Refusal::OtherVolume);
        }
        match kind(&stat)? {
            Kind::Folder => Ok(Entry::Folder),
            Kind::File => {
                one_name(&stat)?;
                Ok(Entry::File {
                    size: size(&stat),
                    changed: (stat.st_ctime, stat.st_ctime_nsec),
                })
            }
            Kind::Other(special) => Err(Refusal::NotAFile(special)),
        }
    }

    /// The file `path`, whether or not a listing named it, with everything checked anew.
    pub fn read(&mut self, path: &WorkPath) -> Result<WorkFile> {
        self.read_watched(path, &mut unwatched)
    }

    pub(super) fn read_watched(&mut self, path: &WorkPath, watch: Watch<'_>) -> Result<WorkFile> {
        let at = self.path_of(path.as_str());
        let (folders, name) = match path.as_str().rsplit_once('/') {
            Some((folders, name)) => (Path::new(folders), name),
            None => (Path::new(""), path.as_str()),
        };
        if folders.components().count() > self.limits.depth {
            return Err(Refusal::TooDeep {
                limit: self.limits.depth,
            });
        }
        let dir = self.inside(folders, Walk::First, watch)?;
        match self.entry(&dir, name)? {
            Entry::Folder => return Err(Refusal::NotAFile(Special::Folder)),
            Entry::File { .. } => {}
        }
        watch(Moment::Opening);
        // Neither follows a link nor waits, should something else have taken the file's place.
        let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_NOCTTY | OFlag::O_CLOEXEC;
        let mut file = match openat(&dir, name, flags, Mode::empty()) {
            Ok(file) => File::from(file),
            Err(Errno::ELOOP) => return Err(Refusal::Link),
            Err(e) => return Err(e.into()),
        };
        watch(Moment::Opened);
        let first = self.look_settled(&file, &at)?;
        watch(Moment::Checked);

        let allowed = self.limits.file.min(self.limits.total - self.read_bytes);
        let mut content = Vec::new();
        let read = (&mut file).take(allowed + 1).read_to_end(&mut content);
        self.read_bytes = (self.read_bytes + content.len() as u64).min(self.limits.total);
        self.read_files += 1;
        read.map_err(unreadable)?;
        watch(Moment::Read);

        let dir = self.inside(folders, Walk::Second, watch)?;
        if stat_identity(&fstatat(&dir, name, AtFlags::AT_SYMLINK_NOFOLLOW)?) != first.id {
            return Err(Refusal::Changing);
        }
        watch(Moment::FoundAgain);
        if self.look(&file, &at)? != first || content.len() as u64 != first.size {
            return Err(Refusal::Changing);
        }
        Ok(WorkFile {
            path: path.clone(),
            content,
        })
    }

    /// The open file, which has to be a regular one with one name, at `at`.
    fn look(&self, file: &File, at: &Path) -> Result<Look> {
        let stat = fstat(file)?;
        match kind(&stat)? {
            Kind::File => {}
            Kind::Folder => return Err(Refusal::NotAFile(Special::Folder)),
            Kind::Other(special) => return Err(Refusal::NotAFile(special)),
        }
        let id = stat_identity(&stat);
        if id.device != self.source_id.device {
            return Err(Refusal::OtherVolume);
        }
        one_name(&stat)?;
        is_at(file, at)?;
        Ok(Look {
            id,
            size: size(&stat),
            modified: (stat.st_mtime, stat.st_mtime_nsec),
            changed: (stat.st_ctime, stat.st_ctime_nsec),
        })
    }

    /// [`WorkFolder::look`] at a file about to be read, whose last change is [`SETTLED`] ago. One changed just now is
    /// waited for once.
    fn look_settled(&self, file: &File, at: &Path) -> Result<Look> {
        let mut look = self.look(file, at)?;
        if let Age::Fresh { wait } = age(look.changed)? {
            std::thread::sleep(wait);
            look = self.look(file, at)?;
            match age(look.changed)? {
                Age::Settled => {}
                Age::Fresh { .. } => return Err(Refusal::Changing),
            }
        }
        self.fits(look.size, self.read_bytes, self.read_files)?;
        Ok(look)
    }

    /// Whether a file of `size` still fits after `files` files of `bytes` bytes.
    fn fits(&self, size: u64, bytes: u64, files: usize) -> Result<()> {
        let limits = &self.limits;
        if size > limits.file {
            Err(Refusal::TooLarge { limit: limits.file })
        } else if files >= limits.files {
            Err(Refusal::TooManyFiles { limit: limits.files })
        } else if size > limits.total.saturating_sub(bytes) {
            Err(Refusal::FolderTooLarge { limit: limits.total })
        } else {
            Ok(())
        }
    }

    /// The work folder, walked to from `/`: the same one as when it was opened.
    fn folder(&self, nth: Walk, watch: Watch<'_>) -> Result<OwnedFd> {
        let mut entering = |name: &str| watch(Moment::Entering { walk: nth, name });
        let source = walk(None, &self.source, &mut entering)?;
        if identity(&source)? != self.source_id {
            return Err(Refusal::Changing);
        }
        let folder = walk(Some((source, self.source_id.device)), &self.below, &mut entering)?;
        match identity(&folder)? == self.folder_id {
            true => Ok(folder),
            false => Err(Refusal::Changing),
        }
    }

    /// The work folder itself, walked to anew.
    pub(super) fn itself(&self) -> Result<OwnedFd> {
        self.folder(Walk::First, &mut unwatched)
    }

    /// `folders` in the work folder; the folder itself when that's empty.
    fn inside(&self, folders: &Path, nth: Walk, watch: Watch<'_>) -> Result<OwnedFd> {
        let folder = self.folder(nth, watch)?;
        walk(Some((folder, self.source_id.device)), folders, &mut |name| {
            watch(Moment::Entering { walk: nth, name })
        })
    }

    /// `name` in the work folder, below the project's shared folder: `work/P-12/plan.md`.
    pub(super) fn shared_name(&self, name: &str) -> String {
        let below = self.below.strip_prefix(LOCAL_DIR).unwrap_or(&self.below);
        below.join(name).to_string_lossy().into_owned()
    }

    pub(super) fn path_of(&self, path: &str) -> PathBuf {
        self.source.join(&self.below).join(path)
    }
}

/// A listing being made.
struct Pass<'s> {
    skipped: &'s [&'s str],
    scanning: &'s mut dyn FnMut(&str),
    looked_at: usize,
    bytes: u64,
    /// Outer folders first.
    scanned: Vec<Scanned>,
    listing: Listing,
}

/// A folder as it was right before its names were read.
struct Scanned {
    path: String,
    state: FolderState,
}

/// Any entry added, removed, or renamed in a folder changes its times, and so does moving the folder.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FolderState {
    id: Identity,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Listing {
    fn refuse(&mut self, name: String, why: Refusal) {
        self.refused.push(Refused { name, why });
    }

    /// Refuses the folder `path` with all that's in it.
    fn refuse_folder(&mut self, path: String, why: Refusal) {
        self.files.retain(|file| !is_in(file.path.as_str(), &path));
        self.refused.retain(|refused| !is_in(&refused.name, &path));
        self.refuse(path, why);
    }
}

/// Whether `path` is somewhere in the folder `folder`.
fn is_in(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'))
}

/// What a folder's entry is, when it can be taken.
enum Entry {
    Folder,
    File { size: u64, changed: (i64, i64) },
}

pub(super) enum Kind {
    File,
    Folder,
    Other(Special),
}

/// Whether a file's last change is long enough ago.
enum Age {
    Settled,
    Fresh { wait: Duration },
}

fn age((seconds, nanos): (i64, i64)) -> Result<Age> {
    let changed = u64::try_from(seconds)
        .ok()
        .zip(u32::try_from(nanos).ok())
        .map(|(seconds, nanos)| UNIX_EPOCH + Duration::new(seconds, nanos));
    // A time ahead of the clock says that the clock was set back: nobody can tell then.
    let ago = changed.and_then(|changed| SystemTime::now().duration_since(changed).ok());
    Ok(match ago.ok_or(Refusal::Changing)? {
        ago if ago >= SETTLED => Age::Settled,
        ago => Age::Fresh { wait: SETTLED - ago },
    })
}

pub(super) const FOLDER: OFlag = OFlag::O_RDONLY
    .union(OFlag::O_DIRECTORY)
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_CLOEXEC);

/// Opens `path` one folder at a time, never through a link: from `/`, or below the open folder `from` and on its volume.
/// `entering` hears each name before it's opened.
fn walk(from: Option<(OwnedFd, libc::dev_t)>, path: &Path, entering: &mut dyn FnMut(&str)) -> Result<OwnedFd> {
    let (mut dir, device) = match from {
        Some((dir, device)) => (dir, Some(device)),
        None => (open("/", FOLDER, Mode::empty())?, None),
    };
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => {
                entering(&name.to_string_lossy());
                dir = enter(&dir, name, device)?;
            }
            Component::Prefix(_) | Component::CurDir | Component::ParentDir => return Err(Refusal::NotAFolder),
        }
    }
    Ok(dir)
}

/// `source`, open, and every folder from `/` to its `.piton`, as they are now: the source is the last but one.
fn way_to_settings(source: &Path) -> Result<(OwnedFd, Vec<FolderState>)> {
    let mut way = Vec::new();
    let mut dir = open("/", FOLDER, Mode::empty())?;
    way.push(state(&dir)?);
    for name in source.iter().skip(1) {
        dir = enter(&dir, name, None)?;
        way.push(state(&dir)?);
    }
    way.push(state(&enter(&dir, OsStr::new(PITON_DIR), None)?)?);
    Ok((dir, way))
}

fn state(dir: &OwnedFd) -> Result<FolderState> {
    let stat = fstat(dir)?;
    Ok(FolderState {
        id: stat_identity(&stat),
        modified: (stat.st_mtime, stat.st_mtime_nsec),
        changed: (stat.st_ctime, stat.st_ctime_nsec),
    })
}

/// The folder `name` in the open folder `dir`, on `device` when that's given.
pub(super) fn enter(dir: &OwnedFd, name: &OsStr, device: Option<libc::dev_t>) -> Result<OwnedFd> {
    let inside = match openat(dir, name, FOLDER, Mode::empty()) {
        Ok(inside) => inside,
        Err(Errno::ELOOP | Errno::ENOTDIR) => {
            kind(&fstatat(dir, name, AtFlags::AT_SYMLINK_NOFOLLOW)?)?;
            return Err(Refusal::NotAFolder);
        }
        Err(e) => return Err(e.into()),
    };
    let found = identity(&inside)?.device;
    match device.is_none_or(|device| device == found) {
        true => Ok(inside),
        false => Err(Refusal::OtherVolume),
    }
}

/// What it is; a link is refused.
pub(super) fn kind(stat: &FileStat) -> Result<Kind> {
    match stat.st_mode & libc::S_IFMT {
        libc::S_IFREG => Ok(Kind::File),
        libc::S_IFDIR => Ok(Kind::Folder),
        libc::S_IFLNK => Err(Refusal::Link),
        libc::S_IFIFO => Ok(Kind::Other(Special::Pipe)),
        libc::S_IFSOCK => Ok(Kind::Other(Special::Socket)),
        _ => Ok(Kind::Other(Special::Device)),
    }
}

fn one_name(stat: &FileStat) -> Result<()> {
    match stat.st_nlink {
        1 => Ok(()),
        // The name it was opened by is gone.
        0 => Err(Refusal::Changing),
        names => Err(Refusal::HardLinked { names: names.into() }),
    }
}

pub(super) fn size(stat: &FileStat) -> u64 {
    u64::try_from(stat.st_size).unwrap_or(u64::MAX)
}

fn stat_identity(stat: &FileStat) -> Identity {
    Identity {
        device: stat.st_dev,
        inode: stat.st_ino,
    }
}

pub(super) fn identity(open: &impl AsFd) -> Result<Identity> {
    Ok(stat_identity(&fstat(open)?))
}

/// Refuses an open file or folder that the kernel finds anywhere but at `expected`, spelled as it is on disk.
fn is_at(open: &impl AsFd, expected: &Path) -> Result<()> {
    let found = kernel_path(open)?;
    match found == expected {
        true => Ok(()),
        false => Err(Refusal::Elsewhere { found }),
    }
}

#[cfg(target_os = "macos")]
fn kernel_path(open: &impl AsFd) -> Result<PathBuf> {
    let mut path = PathBuf::new();
    nix::fcntl::fcntl(open, nix::fcntl::FcntlArg::F_GETPATH(&mut path))?;
    Ok(path)
}

#[cfg(target_os = "macos")]
fn file_system(open: &impl AsFd) -> Result<String> {
    Ok(nix::sys::statfs::fstatfs(open)?.filesystem_type_name().to_string())
}

/// Reading rests on what macOS and APFS promise. Another system needs a proof of its own first, so there it refuses.
#[cfg(not(target_os = "macos"))]
fn kernel_path(_: &impl AsFd) -> Result<PathBuf> {
    Err(Errno::ENOTSUP.into())
}

#[cfg(not(target_os = "macos"))]
fn file_system(_: &impl AsFd) -> Result<String> {
    Ok("unknown".into())
}

fn refused(path: &Path, why: Refusal) -> FolderRefusal {
    let path = path.to_path_buf();
    match why == Refusal::Gone {
        true => FolderRefusal::Missing { path },
        false => FolderRefusal::Refused { path, why },
    }
}

fn joined(folder: &str, name: &str) -> String {
    match folder.is_empty() {
        true => name.to_string(),
        false => format!("{folder}/{name}"),
    }
}

fn unreadable(e: std::io::Error) -> Refusal {
    Refusal::Unreadable { message: e.to_string() }
}

impl From<Errno> for Refusal {
    fn from(e: Errno) -> Self {
        match e == Errno::ENOENT {
            true => Refusal::Gone,
            false => unreadable(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_on_another_volume_is_refused() {
        let root = open("/", FOLDER, Mode::empty()).unwrap();
        let device = identity(&root).unwrap().device;
        assert!(enter(&root, OsStr::new("dev"), None).is_ok());
        assert_eq!(
            enter(&root, OsStr::new("dev"), Some(device)).unwrap_err(),
            Refusal::OtherVolume
        );
    }

    #[test]
    fn only_a_settled_file_is_read() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let at = |time: Duration| age((time.as_secs() as i64, i64::from(time.subsec_nanos())));
        assert!(matches!(at(now - SETTLED), Ok(Age::Settled)));
        assert!(matches!(at(now), Ok(Age::Fresh { wait }) if wait <= SETTLED));
        assert!(matches!(at(now + Duration::from_secs(60)), Err(Refusal::Changing)));
    }
}
