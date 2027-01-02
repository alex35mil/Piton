//! The kept contents of files that aren't Markdown, in the daemon's state folder: `work-files/<sha256>`, each once, however
//! many files have it. A content is there before a row names it (`state/item_files.rs`), and goes after the last one does.

use std::{
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

/// A content's name: its SHA-256, in hex.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContentId(String);

impl ContentId {
    pub fn of(content: &[u8]) -> Self {
        let digest = Sha256::digest(content);
        Self(digest.iter().map(|byte| format!("{byte:02x}")).collect())
    }

    /// A kept name, when it's one this module makes: it becomes part of a path.
    pub fn kept(name: String) -> Option<Self> {
        let valid = name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit());
        valid.then_some(Self(name))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

pub struct Contents {
    root: PathBuf,
}

impl Contents {
    pub fn new(state_dir: &Path) -> Self {
        Self {
            root: state_dir.join("work-files"),
        }
    }

    fn path(&self, content: &ContentId) -> PathBuf {
        self.root.join(content.as_str())
    }

    /// Keeps `content`, whose name is `id`, whole or not at all, only the user's to read.
    pub fn put(&self, id: &ContentId, content: &[u8]) -> std::io::Result<()> {
        if self.path(id).is_file() {
            return Ok(());
        }
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.root)?;
        let unfinished = self.root.join(format!("{}.new", id.as_str()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&unfinished)?;
        file.write_all(content)?;
        file.sync_all()?;
        std::fs::rename(&unfinished, self.path(id))
    }

    pub fn read(&self, content: &ContentId) -> std::io::Result<Vec<u8>> {
        std::fs::read(self.path(content))
    }

    pub fn remove(&self, content: &ContentId) {
        let _ = std::fs::remove_file(self.path(content));
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn a_content_is_kept_once_until_it_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let contents = Contents::new(dir.path());
        let id = ContentId::of(b"\x00image");
        contents.put(&id, b"\x00image").unwrap();
        contents.put(&id, b"\x00image").unwrap();
        assert_eq!(contents.read(&id).unwrap(), b"\x00image");
        assert_eq!(std::fs::read_dir(dir.path().join("work-files")).unwrap().count(), 1);
        let mode = std::fs::metadata(contents.path(&id)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        contents.remove(&id);
        assert!(contents.read(&id).is_err());
        assert_eq!(ContentId::kept(id.as_str().into()), Some(id));
        for bad in ["", "../x", "abc"] {
            assert_eq!(ContentId::kept(bad.into()), None);
        }
    }
}
