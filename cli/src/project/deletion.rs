//! Deleting a worker's clone: its state while that goes on, and what's done to its files.
//!
//! ```text
//!   Deleting ──moved aside──▶ Clearing ──files removed──▶ (gone)
//!      │                      │   ▲
//!      │                   failed retried
//!      │                      ▼   │
//!      ├──moved, not saved──▶ NotCleared
//!      └──failed──▶ Failed ──kept, or deleted again──▶ (gone)
//! ```
//!
//! The clone is moved aside in one rename ([`move_aside`]) before any of its files is removed ([`clear`]), so a deletion
//! that fails before it leaves the whole worker, and one that fails after it has only files left to remove. The deletion
//! is over once they're gone: until then the worker's sessions are listed as being deleted, and its name is taken. The
//! daemon keeps each state (`state/worker_deletions.rs`), so a restart goes on where it was, and no file is removed before
//! the move is kept. See "Workers" in docs/design.md.
//!
//! A deletion is for one folder on disk ([`FolderOnDisk`]) and for what the user was shown ([`DeleteSeen`]). When Piton
//! can't tell that it's still that, it refuses.

use std::{
    collections::BTreeSet,
    fs::{File, Metadata},
    hash::{DefaultHasher, Hash, Hasher},
    io,
    os::{fd::AsFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use super::{SHARED_PATH, identity::FolderId, leftovers::Leftovers, worker::Mise};
use crate::{
    chat::ChatId,
    session::{Draft, SessionKey},
};

/// The folder in `<repo>.workers` that clones are moved to before their files are removed.
const ASIDE: &str = ".deleted";

/// Held while a clone moves into its folder and while an empty one is removed, so one deletion's end never takes the
/// folder another is about to use.
static ASIDE_FOLDER: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// What happens to a worker's sessions when it's deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerSessions {
    /// Conversations are archived, the rest removed.
    Archive,
    /// The sessions the confirmation listed (`WorkerDeletion::listed`) are deleted, with their pi files. Any other is
    /// archived.
    Delete,
}

/// Which folder is at a path, by its inode and when it was made: a move keeps it, and another folder put there, a copy, or
/// a link has its own. Not by its volume's device number, which may be another after the Mac restarted. Written as text,
/// since a client may read numbers as floating point ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct FolderOnDisk {
    inode: u64,
    /// Nanoseconds since 1970.
    made: u128,
}

impl FolderOnDisk {
    /// The one at `path` itself: a link isn't followed. An error on a volume that doesn't say when a folder was made.
    pub fn of(path: &Path) -> io::Result<Self> {
        Self::from_metadata(&path.symlink_metadata()?)
    }

    /// The open folder `folder`, wherever it is by now.
    pub fn of_open(folder: &impl AsFd) -> io::Result<Self> {
        Self::from_metadata(&File::from(folder.as_fd().try_clone_to_owned()?).metadata()?)
    }

    fn from_metadata(meta: &Metadata) -> io::Result<Self> {
        let made = meta.created()?.duration_since(UNIX_EPOCH).map_err(io::Error::other)?;
        Ok(FolderOnDisk {
            inode: meta.ino(),
            made: made.as_nanos(),
        })
    }

    #[cfg(test)]
    pub fn made_up(inode: u64, made: u128) -> Self {
        FolderOnDisk { inode, made }
    }
}

impl From<FolderOnDisk> for String {
    fn from(folder: FolderOnDisk) -> Self {
        format!("{}-{}", folder.inode, folder.made)
    }
}

impl TryFrom<String> for FolderOnDisk {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let read = |text: &str| {
            let (inode, made) = text.split_once('-')?;
            Some(FolderOnDisk {
                inode: inode.parse().ok()?,
                made: made.parse().ok()?,
            })
        };
        read(&text).ok_or_else(|| format!("{text:?} names no folder"))
    }
}

/// What a deletion's confirmation or question showed: the worker's contents, then each child worker's. A deletion whose
/// workers differ from it is refused, so the user never deletes what they didn't see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteSeen {
    #[serde(flatten)]
    pub contents: SeenContents,
    pub children: Vec<SeenWorker>,
}

/// One child worker as its deletion's confirmation showed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenWorker {
    pub path: PathBuf,
    #[serde(flatten)]
    pub contents: SeenContents,
}

/// A session a confirmation listed, and the conversation it was on: pi's file, none before its first one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SeenSession {
    pub key: SessionKey,
    pub conversation: Option<PathBuf>,
    /// When its newest message came (Unix ms).
    pub newest: Option<u64>,
}

/// A prompt in a session's box that was never sent, as a confirmation named it. By its content's hash: what was typed is
/// neither sent around with the confirmation nor logged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenPrompt {
    pub session: SessionKey,
    pub content: String,
}

impl SeenPrompt {
    /// `draft`, in `session`'s box: its text and its images.
    pub fn of(session: SessionKey, draft: &Draft) -> Self {
        let mut hasher = DefaultHasher::new();
        // Plain data, which always has a JSON form.
        serde_json::to_string(&(&draft.text, &draft.images))
            .unwrap_or_default()
            .hash(&mut hasher);
        Self {
            session,
            content: format!("{:016x}", hasher.finish()),
        }
    }
}

/// What a confirmation showed in one worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenContents {
    /// The worker's folder: another one at its path is a change.
    pub folder: FolderOnDisk,
    pub sessions: Vec<SeenSession>,
    /// The parent's chat that goes to History with the worker.
    pub chat: Option<SeenChat>,
    /// The sessions shown doing something, a parent's chat's included: one that began since is a change.
    pub busy: Vec<SessionKey>,
    /// The flagged ones, a parent's chat's included.
    pub flagged: Vec<SessionKey>,
    /// The prompts that were never sent, which are lost.
    pub unsent: Vec<SeenPrompt>,
    #[serde(flatten)]
    pub work: SeenWork,
}

/// A parent's chat, and the session it runs, when it has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenChat {
    pub chat: ChatId,
    pub session: Option<SessionKey>,
}

/// The work a confirmation showed in one worker, which the deletion loses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenWork {
    /// `Leftovers::fingerprint`.
    pub leftovers: String,
    /// `Leftovers::edits`.
    pub edits: String,
    /// It was shown with an agent at work in it, whose further edits to the listed files go too.
    pub working: bool,
}

/// How much of a worker the user was shown when they answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    /// The worker and its sessions. Its children's workers and the work it would lose weren't.
    Worker,
    /// Its children's workers too.
    Children,
    /// Everything that's lost, and the sessions the user flagged.
    Everything,
}

impl SeenWork {
    /// Whether the user saw the work `now` has. More edits to what was listed count, unless an agent was shown at work.
    fn covers(&self, now: &SeenWork) -> bool {
        self.leftovers == now.leftovers && (self.working || self.edits == now.edits)
    }
}

impl SeenContents {
    /// Whether the user saw the folder and the sessions `now` has, and no session is busy that wasn't. One that finished
    /// since is no surprise.
    fn covers_sessions(&self, now: &SeenContents) -> bool {
        let sorted = |sessions: &[SeenSession]| sessions.iter().map(|s| s.key).collect::<BTreeSet<_>>();
        self.folder == now.folder
            && sorted(&self.sessions) == sorted(&now.sessions)
            && self.chat == now.chat
            && now.busy.iter().all(|key| self.busy.contains(key))
    }

    /// Whether they also saw the work it has, and which sessions are flagged, and each unsent prompt.
    fn covers_work(&self, now: &SeenContents) -> bool {
        self.work.covers(&now.work)
            && now.flagged.iter().all(|key| self.flagged.contains(key))
            && now.unsent.iter().all(|prompt| self.unsent.contains(prompt))
    }

    /// Whether each session is still on the conversation it was shown with, and that hasn't gone on. One that was shown doing
    /// something goes on by itself.
    fn covers_conversations(&self, now: &SeenContents) -> bool {
        now.sessions.iter().all(|now| {
            self.sessions.iter().any(|seen| {
                seen.key == now.key
                    && seen.conversation == now.conversation
                    && (seen.newest == now.newest || self.busy.contains(&seen.key))
            })
        })
    }
}

impl DeleteSeen {
    /// As a refusal carries it, for whoever asks to send back.
    pub fn encode(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn decode(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|e| format!("not what a refused deletion showed: {e}"))
    }

    /// The same with `contents` as what's in the worker at `path`.
    pub fn with(mut self, path: &Path, contents: SeenContents) -> Self {
        match self.children.iter_mut().find(|child| child.path == path) {
            Some(child) => child.contents = contents,
            None => self.contents = contents,
        }
        self
    }

    /// What it showed of the worker at `path`: a child's, or the one the deletion was asked for.
    pub fn contents_of(&self, path: &Path) -> &SeenContents {
        let child = self.children.iter().find(|child| child.path == path);
        child.map_or(&self.contents, |child| &child.contents)
    }

    /// Whether what the user was `shown` is still all there is to it in `now`. The conversations count when they're deleted.
    pub fn covers(&self, now: &DeleteSeen, shown: Shown, sessions: WorkerSessions) -> bool {
        let same = |check: fn(&SeenContents, &SeenContents) -> bool| {
            self.children.len() == now.children.len()
                && now.children.iter().all(|child| {
                    let seen = self.children.iter().find(|seen| seen.path == child.path);
                    seen.is_some_and(|seen| check(&seen.contents, &child.contents))
                })
        };
        let worker = self.contents.covers_sessions(&now.contents);
        let children = || same(SeenContents::covers_sessions);
        let work = || self.contents.covers_work(&now.contents) && same(SeenContents::covers_work);
        let conversations = match sessions {
            WorkerSessions::Archive => true,
            WorkerSessions::Delete => {
                self.contents.covers_conversations(&now.contents) && same(SeenContents::covers_conversations)
            }
        };
        let covered = match shown {
            Shown::Worker => worker,
            Shown::Children => worker && children(),
            Shown::Everything => worker && children() && work(),
        };
        covered && conversations
    }
}

/// The work a deletion may lose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "loses", rename_all = "snake_case")]
pub enum Agreed {
    /// None: nobody was shown any.
    Nothing,
    /// What the user was shown.
    Shown(SeenWork),
    /// Whatever is there (`piton worker delete --force`).
    Whatever,
}

impl Agreed {
    /// Whether it covers `found`, the worker's work once its sessions ended.
    pub fn covers(&self, found: &Leftovers) -> bool {
        match self {
            Agreed::Nothing => found.is_empty(),
            Agreed::Shown(seen) => seen.covers(&found.seen(false)),
            Agreed::Whatever => true,
        }
    }
}

/// One worker's deletion: the one the user asked for, or a child's that goes with its parent's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerDeletion {
    /// Its folder's number, which the deletion is kept under.
    pub folder: FolderId,
    /// Which folder on disk that was when the deletion was agreed to: only that one is moved, and its files removed.
    pub clone: FolderOnDisk,
    /// Where its folder is, or was before it was moved.
    pub worker: PathBuf,
    pub source: PathBuf,
    /// Its folder's name: its name in its sessions.
    pub name: String,
    /// The stable ID of its work item.
    pub item: Option<String>,
    /// Where its folder is moved, decided before anything changes: after a restart, a clone that's there was moved.
    pub aside: PathBuf,
    /// The folder of the worker the user asked to delete: this one, or its parent's.
    pub asked: FolderId,
    /// Its place among the workers deleted with `asked`, which comes last.
    pub position: usize,
    /// The work it may lose.
    pub agreed: Agreed,
    pub sessions: WorkerSessions,
    /// The sessions its confirmation listed, with their conversations: the only ones it deletes.
    pub listed: Vec<SeenSession>,
    pub state: DeletionState,
}

impl WorkerDeletion {
    /// What becomes of session `key`, which is on `conversation` now: one that wasn't listed with it isn't deleted.
    pub fn sessions_end(&self, key: SessionKey, conversation: Option<&PathBuf>) -> WorkerSessions {
        let listed = |s: &SeenSession| s.key == key && s.conversation.as_ref() == conversation;
        match self.listed.iter().any(listed) {
            true => self.sessions,
            false => WorkerSessions::Archive,
        }
    }

    /// Whether the worker's name, and the sessions in it, are this deletion's. Once its folder is moved aside, a folder at
    /// its place again (put there by hand) is another worker: only the files moved aside are this deletion's then.
    pub fn holds_worker(&self) -> bool {
        match self.state {
            DeletionState::Deleting | DeletionState::Failed { .. } => true,
            DeletionState::Clearing | DeletionState::NotCleared { .. } => !self.worker.is_dir(),
        }
    }
}

/// Where a worker's deletion is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DeletionState {
    /// Accepted: its sessions stop, then its folder is moved aside. Nothing launches in it.
    Deleting,
    /// It didn't happen: the worker is whole, until the user keeps it or deletes it again.
    Failed { message: String },
    /// Its folder is moved aside; its files are being removed.
    Clearing,
    /// Its folder is moved aside, and files are left: some couldn't be removed, or the move couldn't be kept. There's no
    /// worker any more, so all that's left is to try again.
    NotCleared { message: String },
}

/// What happens to a deletion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeletionEvent {
    Failed {
        message: String,
    },
    MovedAside,
    NotCleared {
        message: String,
    },
    /// Someone, or a daemon start, tries to remove what's left again.
    Retried,
}

/// An event the deletion's state doesn't take.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a worker's deletion that is {state:?} can't take {event:?}")]
pub struct DeletionEventError {
    pub state: DeletionState,
    pub event: DeletionEvent,
}

impl DeletionState {
    pub fn next(&self, event: DeletionEvent) -> Result<DeletionState, DeletionEventError> {
        match (self, event) {
            (DeletionState::Deleting, DeletionEvent::Failed { message }) => Ok(DeletionState::Failed { message }),
            (DeletionState::Deleting, DeletionEvent::MovedAside)
            | (DeletionState::NotCleared { .. }, DeletionEvent::Retried) => Ok(DeletionState::Clearing),
            (DeletionState::Deleting | DeletionState::Clearing, DeletionEvent::NotCleared { message }) => {
                Ok(DeletionState::NotCleared { message })
            }
            (
                state @ (DeletionState::Deleting
                | DeletionState::Failed { .. }
                | DeletionState::Clearing
                | DeletionState::NotCleared { .. }),
                event,
            ) => Err(DeletionEventError {
                state: state.clone(),
                event,
            }),
        }
    }
}

/// Where the worker at `path` is moved when its deletion was accepted `at` (Unix ms). `None` for a path with no parent.
pub fn aside_of(path: &Path, at: u64) -> Option<PathBuf> {
    let name = path.file_name()?.to_string_lossy();
    Some(path.parent()?.join(ASIDE).join(format!("{name}-{at}")))
}

/// Moves a worker's folder to `aside`, in one step: on a failure it's whole, where it was. Only `clone`, the folder the
/// deletion is for, is moved. With `mise`, mise's trust in the folder is dropped, so a later one at its path starts
/// untrusted. `unchanged` looks at its work a last time, with nothing slow after it: an error keeps the worker. One that's
/// aside already is done.
pub fn move_aside(
    worker: &Path,
    clone: FolderOnDisk,
    aside: &Path,
    mise: Option<&Mise>,
    unchanged: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    match find_clone(worker, clone, aside)? {
        CloneAt::ItsPlace => {}
        CloneAt::Aside => return Ok(()),
    }
    // Before the move: mise resolves the path, so it must still exist. Trust that stays behind is harmless, so failing to
    // read or drop it is only logged.
    let trusted = mise.filter(|mise| {
        mise.trusts(worker).unwrap_or_else(|e| {
            crate::log!("warning: can't read mise's trust in {}: {e}", worker.display());
            false
        })
    });
    if let Some(mise) = trusted
        && let Err(e) = mise.untrust(worker)
    {
        crate::log!("warning: can't drop mise's trust in {}: {e}", worker.display());
    }
    // Dropping the trust took a while: looked at again.
    let moved = unchanged()
        .and_then(|()| find_clone(worker, clone, aside))
        .and_then(|at| match at {
            CloneAt::ItsPlace => put_aside(worker, clone, aside),
            CloneAt::Aside => Ok(()),
        });
    // mise trusts a path, so only the folder that had the trust gets it back.
    if moved.is_err()
        && let Ok(CloneAt::ItsPlace) = find_clone(worker, clone, aside)
        && let Some(mise) = trusted
        && let Err(e) = mise.trust(worker)
    {
        crate::log!("warning: can't give mise's trust in {} back: {e}", worker.display());
    }
    moved
}

/// Where a deletion's clone is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloneAt {
    /// At its worker's path.
    ItsPlace,
    /// Moved already, as by a daemon that stopped right after.
    Aside,
}

/// Looks for `clone` at the two places it can be. Anywhere else, or when it can't be told, is an error: nobody knows what
/// would be deleted.
pub fn find_clone(worker: &Path, clone: FolderOnDisk, aside: &Path) -> Result<CloneAt, String> {
    let at = |path: &Path| match FolderOnDisk::of(path) {
        Ok(there) => Ok(Some(there)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("can't read {}: {e}", path.display())),
    };
    if at(aside)? == Some(clone) {
        return Ok(CloneAt::Aside);
    }
    match at(worker)? {
        Some(there) if there == clone => Ok(CloneAt::ItsPlace),
        Some(_) => Err(format!(
            "{} is another folder now, not the worker to delete",
            worker.display()
        )),
        None => Err(format!(
            "the worker isn't at {} any more, and Piton didn't move it",
            worker.display()
        )),
    }
}

/// Renames what's at `worker` to `aside`, and looks at what was moved: another folder, put there since it was looked at,
/// goes back.
fn put_aside(worker: &Path, clone: FolderOnDisk, aside: &Path) -> Result<(), String> {
    let container = aside
        .parent()
        .ok_or_else(|| format!("{} has no parent", aside.display()))?;
    let _held = crate::session::lock(&ASIDE_FOLDER);
    make_aside_folder(container)?;
    rename_new(worker, aside).map_err(|e| format!("can't move {} aside: {e}", worker.display()))?;
    if FolderOnDisk::of(aside).is_ok_and(|moved| moved == clone) {
        return Ok(());
    }
    let (path, moved) = (worker.display(), aside.display());
    Err(match rename_new(aside, worker) {
        Ok(()) => format!("{path} is another folder now, not the worker to delete"),
        Err(e) => format!(
            "{path} was another folder, not the worker to delete. It's in {moved} now, and couldn't be moved back: {e}"
        ),
    })
}

/// Renames `from` to `to`, where nothing may be.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let path = |path: &Path| std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other);
    let (from, to) = (path(from)?, path(to)?);
    // SAFETY: both are valid, NUL-terminated strings that outlive the call.
    match unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(not(target_os = "macos"))]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    match to.symlink_metadata() {
        Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => std::fs::rename(from, to),
        Err(e) => Err(e),
    }
}

/// The folder clones are moved to, made when it isn't there. Never a link: files are removed under it.
fn make_aside_folder(folder: &Path) -> Result<(), String> {
    match std::fs::create_dir(folder) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => match folder.symlink_metadata() {
            Ok(meta) if meta.is_dir() => Ok(()),
            Ok(_) => Err(format!("{} isn't a folder: move it away", folder.display())),
            Err(e) => Err(format!("can't read {}: {e}", folder.display())),
        },
        Err(e) => Err(format!("can't make {}: {e}", folder.display())),
    }
}

/// Removes the files of a clone moved to `aside`. What it shares with its source is unlinked first, as a link; no
/// symlink is followed. One that's gone already is done. Another folder there than `clone` stays.
pub fn clear(aside: &Path, clone: FolderOnDisk) -> io::Result<()> {
    let there = match FolderOnDisk::of(aside) {
        Ok(there) => there,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if there != clone {
        return Err(io::Error::other("another folder is there now"));
    }
    unlink_shared(aside)?;
    until_empty(|| std::fs::remove_dir_all(aside), PASS_PAUSE)
}

/// Unlinks what the clone at `aside` shares with its source, when it's a link in the clone's own folder. A link on the way
/// leads to a folder that isn't the clone's: it's removed as the link it is, with the rest.
fn unlink_shared(aside: &Path) -> io::Result<()> {
    use nix::{
        dir::Dir,
        errno::Errno,
        fcntl::{AtFlags, OFlag},
        sys::stat::{Mode, SFlag, fstatat},
        unistd::{UnlinkatFlags, unlinkat},
    };
    let (Some(folder), Some(name)) = (Path::new(SHARED_PATH).parent(), Path::new(SHARED_PATH).file_name()) else {
        return Ok(());
    };
    let flags = OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let folder = match Dir::open(&aside.join(folder), flags, Mode::empty()) {
        Ok(folder) => folder,
        Err(Errno::ENOENT | Errno::ENOTDIR | Errno::ELOOP) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    match fstatat(&folder, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(meta) if SFlag::from_bits_truncate(meta.st_mode) & SFlag::S_IFMT == SFlag::S_IFLNK => {
            Ok(unlinkat(&folder, name, UnlinkatFlags::NoRemoveDir)?)
        }
        Ok(_) | Err(Errno::ENOENT) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// How often a clone is gone over before what's left in it is an error.
const PASSES: usize = 50;
/// Between two passes, so one that meets a folder something still writes to doesn't spin.
const PASS_PAUSE: Duration = Duration::from_millis(20);

/// Runs `remove` again while it finds a folder that isn't empty: macOS's listing of a folder was seen to skip a run of
/// its entries while others were being deleted from it, so `remove_dir_all` takes the folder for empty and fails. Each
/// pass goes on from what the last one left.
fn until_empty(mut remove: impl FnMut() -> io::Result<()>, pause: Duration) -> io::Result<()> {
    let mut pass = 1;
    loop {
        match remove() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty && pass < PASSES => {
                pass += 1;
                std::thread::sleep(pause);
            }
            done => return done,
        }
    }
}

/// Removes the folders deletions leave empty: the one `aside` is in, then `<repo>.workers` when no worker is left. A
/// creation in the same source must not run meanwhile: it may just have made the folder.
pub fn tidy(aside: &Path) {
    let Some(folder) = aside.parent() else { return };
    let _held = crate::session::lock(&ASIDE_FOLDER);
    // Fails while another clone is in it.
    if std::fs::remove_dir(folder).is_ok()
        && let Some(container) = folder.parent()
    {
        super::worker::remove_if_empty(container);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deletion_ends_once() {
        let failed = DeletionEvent::Failed { message: "x".into() };
        let deleting = DeletionState::Deleting;
        assert_eq!(
            deleting.next(failed.clone()),
            Ok(DeletionState::Failed { message: "x".into() })
        );
        assert_eq!(deleting.next(DeletionEvent::MovedAside), Ok(DeletionState::Clearing));
        for state in [
            DeletionState::Failed { message: "y".into() },
            DeletionState::Clearing,
            DeletionState::NotCleared { message: "z".into() },
        ] {
            assert!(state.next(failed.clone()).is_err());
            assert!(state.next(DeletionEvent::MovedAside).is_err());
        }
    }

    fn on(key: SessionKey, conversation: &str) -> SeenSession {
        SeenSession {
            key,
            conversation: Some(format!("/s/{conversation}.jsonl").into()),
            newest: Some(5),
        }
    }

    /// Deleting its sessions too takes the conversations that were shown, no other the same session is on by then.
    #[test]
    fn a_conversation_that_was_not_shown_is_not_deleted() {
        let shown = seen(&[1, 2], &[], "a", "x");
        let mut now = shown.clone();
        now.contents.sessions[1] = on(2, "another");
        assert!(
            shown.covers(&now, Shown::Everything, WorkerSessions::Archive),
            "both stay"
        );
        assert!(!shown.covers(&now, Shown::Everything, WorkerSessions::Delete));
        assert!(shown.covers(&shown, Shown::Everything, WorkerSessions::Delete));
        let in_child = |contents: &DeleteSeen| DeleteSeen {
            children: vec![SeenWorker {
                path: "/p/child".into(),
                contents: contents.contents.clone(),
            }],
            ..shown.clone()
        };
        assert!(!in_child(&shown).covers(&in_child(&now), Shown::Everything, WorkerSessions::Delete));
        // The same one, which went on: on its own, as it was shown to, or not.
        let mut went_on = shown.clone();
        went_on.contents.sessions[1].newest = Some(6);
        assert!(!shown.covers(&went_on, Shown::Everything, WorkerSessions::Delete));
        assert!(seen(&[1, 2], &[2], "a", "x").covers(&went_on, Shown::Everything, WorkerSessions::Delete));
        // One that had none yet.
        now.contents.sessions[1].conversation = None;
        assert!(!now.covers(&shown, Shown::Everything, WorkerSessions::Delete));
        // An unsent prompt nobody was shown.
        let with = |text: &str, images: &[&str]| {
            let image = |id: &&str| serde_json::json!({"id": id, "mime_type": "image/png", "size": 1});
            let draft = serde_json::from_value::<Draft>(serde_json::json!({
                "key": "box",
                "text": crate::session::message_text::MessageText::plain(text),
                "images": images.iter().map(image).collect::<Vec<_>>(),
                "target": {"kind": "session", "session": 1},
                "updated_at": 1,
            }));
            let mut typed = shown.clone();
            typed.contents.unsent.push(SeenPrompt::of(1, &draft.unwrap()));
            typed
        };
        let typed = with("a secret plan", &["a"]);
        assert!(!typed.encode().contains("secret"), "{}", typed.encode());
        let covers = |seen: &DeleteSeen, now: &DeleteSeen| seen.covers(now, Shown::Everything, WorkerSessions::Archive);
        assert!(!covers(&shown, &typed));
        assert!(covers(&typed, &shown), "it was sent, or emptied");
        assert!(covers(&typed, &with("a secret plan", &["a"])));
        assert!(!covers(&typed, &with("another plan", &["a"])), "other text");
        assert!(!covers(&typed, &with("a secret plan", &["a", "b"])), "another image");
    }

    fn seen(sessions: &[SessionKey], busy: &[SessionKey], leftovers: &str, edits: &str) -> DeleteSeen {
        DeleteSeen {
            contents: SeenContents {
                folder: FolderOnDisk::made_up(7, 1),
                sessions: sessions.iter().map(|key| on(*key, "one")).collect(),
                unsent: Vec::new(),
                chat: None,
                busy: busy.to_vec(),
                flagged: Vec::new(),
                work: SeenWork {
                    leftovers: leftovers.into(),
                    edits: edits.into(),
                    working: false,
                },
            },
            children: Vec::new(),
        }
    }

    /// A confirmation holds while nothing the user didn't see is there: a session that began working is a change, one
    /// that finished isn't.
    #[test]
    fn a_confirmation_covers_what_it_showed() {
        let shown = seen(&[1, 2], &[2], "a", "x");
        let covers = |now: &DeleteSeen| shown.covers(now, Shown::Everything, WorkerSessions::Archive);
        assert!(covers(&seen(&[2, 1], &[2], "a", "x")));
        assert!(covers(&seen(&[1, 2], &[], "a", "x")), "it finished");
        assert!(!covers(&seen(&[1, 2], &[1, 2], "a", "x")), "another began");
        assert!(!covers(&seen(&[1, 2, 3], &[2], "a", "x")), "a new session");
        assert!(!covers(&seen(&[1], &[], "a", "x")), "one left");
        assert!(!covers(&seen(&[1, 2], &[2], "b", "x")), "other work");
        assert!(!covers(&seen(&[1, 2], &[2], "a", "y")), "an edit to what was listed");
        let mut now = shown.clone();
        let chat = |session| Some(SeenChat { chat: 3, session });
        now.contents.chat = chat(None);
        assert!(!covers(&now), "a parent's chat");
        let with_chat = now.clone();
        now.contents.chat = chat(Some(9));
        assert!(
            !with_chat.covers(&now, Shown::Worker, WorkerSessions::Archive),
            "the chat started a session"
        );
        let mut now = shown.clone();
        now.contents.flagged = vec![1];
        assert!(!covers(&now), "flagged since");
        let mut now = shown.clone();
        now.contents.folder = FolderOnDisk::made_up(7, 2);
        assert!(!covers(&now), "another folder, with the same inode");
        assert_eq!(DeleteSeen::decode(&shown.encode()), Ok(shown.clone()));
    }

    /// Shown with an agent at work, its further edits to the listed files go too, and nothing else.
    #[test]
    fn a_working_agents_edits_are_covered_when_it_was_shown() {
        let mut shown = seen(&[1], &[1], "a", "x");
        shown.contents.work.working = true;
        assert!(shown.covers(&seen(&[1], &[1], "a", "y"), Shown::Everything, WorkerSessions::Archive));
        assert!(
            !shown.covers(&seen(&[1], &[1], "b", "y"), Shown::Everything, WorkerSessions::Archive),
            "a new file"
        );
        // What's true by now doesn't count, only what was shown.
        let mut now = seen(&[1], &[1], "a", "y");
        now.contents.work.working = true;
        assert!(!seen(&[1], &[1], "a", "x").covers(&now, Shown::Everything, WorkerSessions::Archive));
    }

    /// An answer is held to what its question showed, no more and no less.
    #[test]
    fn an_answer_covers_as_much_as_was_shown() {
        let child = |path: &str, now: DeleteSeen| SeenWorker {
            path: path.into(),
            contents: now.contents,
        };
        let mut shown = seen(&[1], &[], "", "");
        shown.children = vec![child("/c", seen(&[5], &[], "", ""))];
        let mut work = shown.clone();
        work.children[0].contents.work.leftovers = "a".into();
        let mut children = shown.clone();
        children.children.push(child("/d", seen(&[], &[], "", "")));
        let mut session = shown.clone();
        session.contents.sessions.push(on(2, "one"));
        for (now, worker, with_children, everything) in [
            (&shown, true, true, true),
            (&work, true, true, false),
            (&children, true, false, false),
            (&session, false, false, false),
        ] {
            assert_eq!(shown.covers(now, Shown::Worker, WorkerSessions::Archive), worker);
            assert_eq!(
                shown.covers(now, Shown::Children, WorkerSessions::Archive),
                with_children
            );
            assert_eq!(
                shown.covers(now, Shown::Everything, WorkerSessions::Archive),
                everything
            );
        }
    }

    #[test]
    fn whats_left_is_tried_again() {
        let not_cleared = DeletionEvent::NotCleared { message: "x".into() };
        let left = DeletionState::NotCleared { message: "x".into() };
        assert_eq!(DeletionState::Clearing.next(not_cleared.clone()), Ok(left.clone()));
        assert_eq!(left.next(DeletionEvent::Retried), Ok(DeletionState::Clearing));
        let failed = DeletionState::Failed { message: "y".into() };
        // Moved, and it couldn't be kept.
        assert_eq!(DeletionState::Deleting.next(not_cleared.clone()), Ok(left.clone()));
        for state in [failed, left] {
            assert!(state.next(not_cleared.clone()).is_err());
        }
        for state in [DeletionState::Deleting, DeletionState::Clearing] {
            assert!(state.next(DeletionEvent::Retried).is_err());
        }
    }

    /// What a removal that fails with `results`, then succeeds, comes to, and how many passes it took.
    fn passes(results: impl IntoIterator<Item = io::ErrorKind>) -> (Result<(), io::ErrorKind>, usize) {
        let (mut results, mut count) = (results.into_iter(), 0);
        let done = until_empty(
            || {
                count += 1;
                results.next().map_or(Ok(()), |kind| Err(kind.into()))
            },
            Duration::ZERO,
        );
        (done.map_err(|e| e.kind()), count)
    }

    #[test]
    fn a_folder_that_isnt_empty_is_gone_over_again() {
        use io::ErrorKind::{DirectoryNotEmpty, NotFound, PermissionDenied};
        assert_eq!(passes([]), (Ok(()), 1));
        assert_eq!(passes([DirectoryNotEmpty; 3]), (Ok(()), 4));
        assert_eq!(passes([DirectoryNotEmpty, NotFound]), (Ok(()), 2));
        // Anything else won't go away by itself, and a folder that never empties isn't tried for ever.
        let denied = passes([DirectoryNotEmpty, PermissionDenied]);
        assert_eq!(denied, (Err(PermissionDenied), 2));
        let never = passes(std::iter::repeat(DirectoryNotEmpty));
        assert_eq!(never, (Err(DirectoryNotEmpty), PASSES));
    }

    /// A worker's folder with a file and the link to what it shares.
    fn worker() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("repo/.piton/.local");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::write(shared.join("plan.md"), "kept").unwrap();
        let worker = dir.path().join("repo.workers/fix");
        std::fs::create_dir_all(worker.join(".piton")).unwrap();
        std::fs::write(worker.join("README"), "x").unwrap();
        std::os::unix::fs::symlink(&shared, worker.join(SHARED_PATH)).unwrap();
        (dir, worker, shared)
    }

    /// The last look comes right before the move: what it finds keeps the worker whole.
    #[test]
    fn a_worker_with_other_work_at_the_last_look_stays() {
        let (_dir, worker, shared) = worker();
        let aside = aside_of(&worker, 7).unwrap();
        let clone = FolderOnDisk::of(&worker).unwrap();
        let moved = move_aside(&worker, clone, &aside, None, || {
            assert!(worker.is_dir() && !aside.exists());
            Err("more work".into())
        });
        assert_eq!(moved, Err("more work".into()));
        assert!(!aside.exists());
        assert_eq!(std::fs::read_link(worker.join(SHARED_PATH)).unwrap(), shared);
    }

    /// A clone whose `.piton` is a link to another worker's: that one keeps its own link to the shared files.
    #[test]
    fn only_the_clones_own_link_is_removed() {
        let (dir, other, shared) = worker();
        let fix = dir.path().join("repo.workers/linked");
        std::fs::create_dir(&fix).unwrap();
        std::os::unix::fs::symlink(other.join(".piton"), fix.join(".piton")).unwrap();
        let aside = aside_of(&fix, 7).unwrap();
        let clone = FolderOnDisk::of(&fix).unwrap();
        move_aside(&fix, clone, &aside, None, || Ok(())).unwrap();
        clear(&aside, clone).unwrap();
        assert!(!aside.exists() && !fix.exists());
        assert_eq!(std::fs::read_link(other.join(SHARED_PATH)).unwrap(), shared);
        assert!(shared.join("plan.md").is_file());
    }

    #[test]
    fn a_worker_is_moved_then_cleared() {
        let (_dir, worker, shared) = worker();
        let container = worker.parent().unwrap().to_path_buf();
        let aside = aside_of(&worker, 7).unwrap();
        assert_eq!(aside, container.join(".deleted/fix-7"));
        let clone = FolderOnDisk::of(&worker).unwrap();
        move_aside(&worker, clone, &aside, None, || Ok(())).unwrap();
        assert!(!worker.exists() && aside.join("README").is_file());
        // After a restart: moved already, also when something is at its path again.
        move_aside(&worker, clone, &aside, None, || Ok(())).unwrap();
        std::fs::create_dir(&worker).unwrap();
        move_aside(&worker, clone, &aside, None, || Ok(())).unwrap();
        std::fs::remove_dir(&worker).unwrap();
        // Another folder in its place stays.
        assert!(clear(&aside, FolderOnDisk::made_up(1, 1)).is_err());
        assert!(aside.join("README").is_file());
        clear(&aside, clone).unwrap();
        clear(&aside, clone).unwrap();
        // Gone from both places without Piton: nobody can say what became of it.
        assert!(move_aside(&worker, clone, &aside, None, || Ok(())).is_err());
        tidy(&aside);
        assert!(!container.exists(), "no worker is left");
        assert!(shared.join("plan.md").is_file(), "what it shared stays");
    }

    #[test]
    fn a_worker_that_cant_be_moved_stays_whole() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, worker, shared) = worker();
        let container = worker.parent().unwrap().to_path_buf();
        let mode = |mode| std::fs::set_permissions(&container, std::fs::Permissions::from_mode(mode)).unwrap();
        let aside = aside_of(&worker, 7).unwrap();
        std::fs::create_dir(aside.parent().unwrap()).unwrap();
        mode(0o555);
        let clone = FolderOnDisk::of(&worker).unwrap();
        let failed = move_aside(&worker, clone, &aside, None, || Ok(()));
        mode(0o755);
        assert!(failed.unwrap_err().contains("fix"));
        assert!(worker.join("README").is_file());
        assert_eq!(std::fs::read_link(worker.join(SHARED_PATH)).unwrap(), shared);

        // A link where the folder belongs is never followed.
        std::fs::remove_dir(aside.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&shared, aside.parent().unwrap()).unwrap();
        assert!(move_aside(&worker, clone, &aside, None, || Ok(())).is_err());
        assert!(worker.join("README").is_file());
    }

    #[test]
    fn only_the_folder_agreed_to_is_moved() {
        let (dir, worker, _shared) = worker();
        let aside = aside_of(&worker, 7).unwrap();
        let clone = FolderOnDisk::of(&worker).unwrap();
        let stays = |clone| {
            assert!(move_aside(&worker, clone, &aside, None, || Ok(())).is_err());
            assert!(worker.symlink_metadata().is_ok() && !aside.exists());
            // Put there after it was looked at: it's moved, seen, and moved back.
            assert!(put_aside(&worker, clone, &aside).is_err());
            assert!(worker.symlink_metadata().is_ok() && !aside.exists());
        };
        // The same inode, used again by a folder made later.
        stays(FolderOnDisk::made_up(clone.inode, clone.made + 1));
        // Another folder at its path, then a link: even one to the worker itself.
        let elsewhere = dir.path().join("elsewhere");
        std::fs::rename(&worker, &elsewhere).unwrap();
        std::fs::create_dir(&worker).unwrap();
        stays(clone);
        std::fs::remove_dir(&worker).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &worker).unwrap();
        stays(clone);
        // Back at its place, it's the one.
        std::fs::remove_file(&worker).unwrap();
        std::fs::rename(&elsewhere, &worker).unwrap();
        move_aside(&worker, clone, &aside, None, || Ok(())).unwrap();
        assert!(aside.join("README").is_file());
    }

    /// Nothing is ever moved over something else, also an empty folder, which a plain rename replaces.
    #[test]
    fn a_move_never_replaces() {
        let (_dir, worker, _shared) = worker();
        let aside = aside_of(&worker, 7).unwrap();
        std::fs::create_dir_all(&aside).unwrap();
        let clone = FolderOnDisk::of(&worker).unwrap();
        assert!(move_aside(&worker, clone, &aside, None, || Ok(())).is_err());
        assert!(worker.join("README").is_file() && aside.is_dir());
    }

    /// Another clone still being removed keeps the folders.
    #[test]
    fn folders_in_use_stay() {
        let (_dir, worker, _shared) = worker();
        let aside = aside_of(&worker, 7).unwrap();
        let clone = FolderOnDisk::of(&worker).unwrap();
        move_aside(&worker, clone, &aside, None, || Ok(())).unwrap();
        std::fs::create_dir(aside.with_file_name("other-8")).unwrap();
        clear(&aside, clone).unwrap();
        tidy(&aside);
        assert!(aside.with_file_name("other-8").is_dir());
    }
}
