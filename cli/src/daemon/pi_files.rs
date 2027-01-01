//! Removing pi's session files. A session, a chat, and a project's History can each be deleted with its file, and a file can
//! be on more than one of them: an extension may switch a session onto another's. So every removal asks here who else has
//! the file, and it stays while anyone does.
//!
//! Files are compared, not their paths: pi's folder may be reached through a link, and then one file has two names.

use std::{
    io::ErrorKind,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use super::{Daemon, route::RouteError};
use crate::{
    chat::ChatId,
    session::{Owner, SessionKey, lock},
    state::StateError,
};

/// What a file is deleted with, which doesn't count as having it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Deleting {
    Session(SessionKey),
    /// With its sessions and its whole chain of files.
    Chat(ChatId),
    /// The file alone, from a project's History.
    File,
}

/// Who has a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Holder {
    Session(SessionKey),
    Chat(ChatId),
}

impl Daemon {
    /// Who else has pi's `file`, or may have it: one that can't be looked at may be any.
    pub(super) fn pi_file_holder(&self, file: &Path, deleting: Deleting) -> Result<Option<Holder>, StateError> {
        let chats = lock(&self.state).chats_files()?;
        let chat = chats.iter().find(|(chat, other)| {
            let own = match deleting {
                Deleting::Chat(id) => *chat == id,
                Deleting::Session(_) | Deleting::File => false,
            };
            !own && may_be_same_file(other, file)
        });
        if let Some((chat, _)) = chat {
            return Ok(Some(Holder::Chat(*chat)));
        }
        let session = self.records.all().into_iter().find(|record| {
            let own = match (deleting, record.owner) {
                (Deleting::Session(key), _) => record.key == key,
                (Deleting::Chat(id), Owner::Chat { chat }) => chat == id,
                (Deleting::Chat(_), Owner::Standalone) | (Deleting::File, _) => false,
            };
            // The one its pi is on, when that isn't in its record yet.
            let live = self.session(record.key).and_then(|handle| handle.snapshot().file);
            let files = record
                .placement
                .file()
                .cloned()
                .into_iter()
                .chain(live.map(PathBuf::from));
            !own && files.into_iter().any(|other| may_be_same_file(&other, file))
        });
        Ok(session.map(|record| Holder::Session(record.key)))
    }

    /// Removes pi's `file` with what's being deleted, unless someone else has it. One that's gone already is fine.
    pub(super) fn remove_pi_file(&self, file: &Path, deleting: Deleting) -> Result<(), RouteError> {
        if let Some(holder) = self.pi_file_holder(file, deleting)? {
            crate::log!("{} stays: {holder:?} has it too", file.display());
            return Ok(());
        }
        match std::fs::remove_file(file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(RouteError::State {
                message: format!("can't delete {}: {e}", file.display()),
            }),
        }
    }
}

/// Whether two paths are one file, also through a link, and both are there.
pub(super) fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        (Ok(_) | Err(_), Ok(_) | Err(_)) => false,
    }
}

/// Whether two paths are one file, also through a link, or may be: one of them can't be looked at.
fn may_be_same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        (Err(e), _) | (_, Err(e)) if e.kind() == ErrorKind::NotFound => false,
        (Err(_), _) | (_, Err(_)) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_file_by_two_paths() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let at = |path: &str| dir.path().join(path);
        std::fs::create_dir(at("sessions")).unwrap();
        std::os::unix::fs::symlink(at("sessions"), at("link")).unwrap();
        for file in ["sessions/a.jsonl", "sessions/b.jsonl"] {
            std::fs::write(at(file), "{}").unwrap();
        }
        assert!(may_be_same_file(&at("sessions/a.jsonl"), &at("link/a.jsonl")));
        assert!(!may_be_same_file(&at("sessions/a.jsonl"), &at("link/b.jsonl")));
        assert!(!may_be_same_file(&at("sessions/a.jsonl"), &at("link/gone")));
        // One that can't be looked at may be any.
        std::fs::create_dir(at("closed")).unwrap();
        std::fs::write(at("closed/c.jsonl"), "{}").unwrap();
        let mode = |mode| std::fs::set_permissions(at("closed"), std::fs::Permissions::from_mode(mode)).unwrap();
        mode(0o000);
        let unknown = may_be_same_file(&at("closed/c.jsonl"), &at("sessions/a.jsonl"));
        mode(0o755);
        assert!(unknown);
    }
}
