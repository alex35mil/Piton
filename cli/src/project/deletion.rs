//! Deleting a worker's clone: its state while that goes on, and what's done to its files.
//!
//! ```text
//!   Deleting ──moved aside──▶ Clearing ──files removed──▶ (gone)
//!      │                      │   ▲
//!      │                   failed retried
//!      │                      ▼   │
//!      │                     NotCleared
//!      └──failed──▶ Failed ──kept, or deleted again──▶ (gone)
//! ```
//!
//! The clone is moved aside in one rename ([`move_aside`]) before any of its files is removed ([`clear`]), so a deletion
//! that fails before it leaves the whole worker, and one that fails after it has only files left to remove. The deletion
//! is over once they're gone: until then the worker's sessions are listed as being deleted, and its name is taken. The
//! daemon keeps each state (`state/worker_deletions.rs`), so a restart goes on where it was. See "Workers" in
//! docs/design.md.

use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use super::{SHARED_PATH, worker::Mise};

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
    /// Every session is deleted, with its pi file.
    Delete,
}

/// One worker's deletion: the one the user asked for, or a child's that goes with its parent's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerDeletion {
    /// Its folder.
    pub worker: PathBuf,
    pub source: PathBuf,
    /// Its folder's name: its name in its sessions.
    pub name: String,
    /// The stable ID of its work item.
    pub item: Option<String>,
    /// Where its folder is moved, decided before anything changes: after a restart, a clone that's there was moved.
    pub aside: PathBuf,
    /// The worker the user asked to delete: this one, or its parent's.
    pub asked: PathBuf,
    /// Its place among the workers deleted with `asked`, which comes last.
    pub position: usize,
    /// Delete it despite uncommitted changes and unpushed commits.
    pub force: bool,
    pub sessions: WorkerSessions,
    pub state: DeletionState,
}

impl WorkerDeletion {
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
    /// Some of its files couldn't be removed: the worker isn't whole any more, so all that's left is to try again.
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
            (DeletionState::Clearing, DeletionEvent::NotCleared { message }) => {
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

/// Moves a worker's folder to `aside`, in one step: on a failure it's whole, where it was. With `mise`, mise's trust in
/// the folder is dropped, so a later one at its path starts untrusted. One that's already gone from its place is done.
pub fn move_aside(worker: &Path, aside: &Path, mise: Option<&Mise>) -> Result<(), String> {
    match worker.symlink_metadata() {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("can't read {}: {e}", worker.display())),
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
    let moved = rename_into(worker, aside);
    if moved.is_err()
        && let Some(mise) = trusted
        && let Err(e) = mise.trust(worker)
    {
        crate::log!("warning: can't give mise's trust in {} back: {e}", worker.display());
    }
    moved
}

fn rename_into(worker: &Path, aside: &Path) -> Result<(), String> {
    let folder = aside
        .parent()
        .ok_or_else(|| format!("{} has no parent", aside.display()))?;
    let _held = crate::session::lock(&ASIDE_FOLDER);
    make_aside_folder(folder)?;
    std::fs::rename(worker, aside).map_err(|e| format!("can't move {} aside: {e}", worker.display()))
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
/// symlink is followed. One that's gone already is done.
pub fn clear(aside: &Path) -> io::Result<()> {
    let link = aside.join(SHARED_PATH);
    if link.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
        std::fs::remove_file(&link)?;
    }
    until_empty(|| std::fs::remove_dir_all(aside), PASS_PAUSE)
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

    #[test]
    fn whats_left_is_tried_again() {
        let not_cleared = DeletionEvent::NotCleared { message: "x".into() };
        let left = DeletionState::NotCleared { message: "x".into() };
        assert_eq!(DeletionState::Clearing.next(not_cleared.clone()), Ok(left.clone()));
        assert_eq!(left.next(DeletionEvent::Retried), Ok(DeletionState::Clearing));
        let failed = DeletionState::Failed { message: "y".into() };
        for state in [DeletionState::Deleting, failed, left] {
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

    #[test]
    fn a_worker_is_moved_then_cleared() {
        let (_dir, worker, shared) = worker();
        let container = worker.parent().unwrap().to_path_buf();
        let aside = aside_of(&worker, 7).unwrap();
        assert_eq!(aside, container.join(".deleted/fix-7"));
        move_aside(&worker, &aside, None).unwrap();
        assert!(!worker.exists() && aside.join("README").is_file());
        // After a restart: moved already.
        move_aside(&worker, &aside, None).unwrap();
        clear(&aside).unwrap();
        clear(&aside).unwrap();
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
        let failed = move_aside(&worker, &aside, None);
        mode(0o755);
        assert!(failed.unwrap_err().contains("fix"));
        assert!(worker.join("README").is_file());
        assert_eq!(std::fs::read_link(worker.join(SHARED_PATH)).unwrap(), shared);

        // A link where the folder belongs is never followed.
        std::fs::remove_dir(aside.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&shared, aside.parent().unwrap()).unwrap();
        assert!(move_aside(&worker, &aside, None).is_err());
        assert!(worker.join("README").is_file());
    }

    /// Another clone still being removed keeps the folders.
    #[test]
    fn folders_in_use_stay() {
        let (_dir, worker, _shared) = worker();
        let aside = aside_of(&worker, 7).unwrap();
        move_aside(&worker, &aside, None).unwrap();
        std::fs::create_dir(aside.with_file_name("other-8")).unwrap();
        clear(&aside).unwrap();
        tidy(&aside);
        assert!(aside.with_file_name("other-8").is_dir());
    }
}
