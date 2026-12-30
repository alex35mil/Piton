//! The pages of previews, as files in the daemon's state folder: `previews/<folder>/<n>.html`, one folder per revision,
//! its variants numbered in their order. A folder is written whole before the state database names it, so a row never
//! points at half a revision; the pictures of the comments on it join it, each under its comment's key. One no row names (the daemon stopped in between) goes at start ([`Files::keep_only`]).

use std::{
    collections::HashSet,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use base64::Engine;

use super::comments::CommentKey;

/// A revision's folder: a random name, made here only and read back from the state database.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Folder(String);

impl Folder {
    /// A kept folder's name, when it's one this module makes: it becomes part of a path.
    pub fn kept(name: String) -> Option<Self> {
        let valid = !name.is_empty() && name.chars().all(|c| c.is_ascii_hexdigit());
        valid.then_some(Folder(name))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

pub struct Files {
    root: PathBuf,
}

impl Files {
    pub fn new(state_dir: &Path) -> Self {
        Files {
            root: state_dir.join("previews"),
        }
    }

    fn page(&self, folder: &Folder, variant: usize) -> PathBuf {
        self.root.join(folder.as_str()).join(format!("{variant}.html"))
    }

    /// Writes a revision's pages, only the user's to read. Nothing is left of one that fails.
    pub fn write<'a>(&self, pages: impl Iterator<Item = &'a str>) -> std::io::Result<Folder> {
        let folder = Folder(crate::agent::random_hex(16));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(self.root.join(folder.as_str()))?;
        for (variant, html) in pages.enumerate() {
            let written = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(self.page(&folder, variant))
                .and_then(|mut file| file.write_all(html.as_bytes()));
            if let Err(e) = written {
                self.remove(&folder);
                return Err(e);
            }
        }
        Ok(folder)
    }

    /// One variant's page; `None` when there's no such file.
    pub fn read(&self, folder: &Folder, variant: usize) -> std::io::Result<Option<Vec<u8>>> {
        match std::fs::read(self.page(folder, variant)) {
            Ok(page) => Ok(Some(page)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Whether a revision has a page for `variant`.
    pub fn has_page(&self, folder: &Folder, variant: usize) -> bool {
        self.page(folder, variant).is_file()
    }

    fn picture(&self, folder: &Folder, comment: &CommentKey) -> PathBuf {
        self.root
            .join(folder.as_str())
            .join(format!("comment-{}.png", comment.as_str()))
    }

    /// Writes the picture of a comment on a revision, only the user's to read.
    pub fn write_picture(&self, folder: &Folder, comment: &CommentKey, png: &[u8]) -> std::io::Result<()> {
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(self.picture(folder, comment))
            .and_then(|mut file| file.write_all(png))
    }

    /// A comment's picture, in base64 as pi takes it.
    pub fn read_picture(&self, folder: &Folder, comment: &CommentKey) -> std::io::Result<String> {
        std::fs::read(self.picture(folder, comment)).map(|png| base64::engine::general_purpose::STANDARD.encode(png))
    }

    pub fn remove_picture(&self, folder: &Folder, comment: &CommentKey) {
        let _ = std::fs::remove_file(self.picture(folder, comment));
    }

    pub fn remove(&self, folder: &Folder) {
        let _ = std::fs::remove_dir_all(self.root.join(folder.as_str()));
    }

    /// Removes every folder but `kept`.
    pub fn keep_only(&self, kept: &HashSet<Folder>) {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !kept.iter().any(|folder| folder.as_str() == name) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn pages_are_kept_apart_until_removed() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::new(dir.path());
        let first = files.write(["<p>a", "<p>b"].into_iter()).unwrap();
        let second = files.write(["<p>c"].into_iter()).unwrap();
        assert_eq!(files.read(&first, 1).unwrap().as_deref(), Some(b"<p>b".as_slice()));
        assert_eq!(files.read(&second, 0).unwrap().as_deref(), Some(b"<p>c".as_slice()));
        assert_eq!(files.read(&second, 1).unwrap(), None);
        let mode = std::fs::metadata(files.page(&first, 0)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let key = CommentKey::parse("k1").unwrap();
        files.write_picture(&second, &key, b"png").unwrap();
        assert_eq!(files.read_picture(&second, &key).unwrap(), "cG5n");
        assert!(files.has_page(&second, 0) && !files.has_page(&second, 1));
        files.remove_picture(&second, &key);
        assert!(files.read_picture(&second, &key).is_err());
        files.keep_only(&HashSet::from([second.clone()]));
        assert_eq!(files.read(&first, 0).unwrap(), None);
        files.remove(&second);
        assert_eq!(files.read(&second, 0).unwrap(), None);
    }

    #[test]
    fn a_kept_name_is_never_a_path() {
        assert!(Folder::kept("0af3".into()).is_some());
        for bad in ["", "..", "a/b", "zz"] {
            assert!(Folder::kept(bad.into()).is_none(), "{bad:?}");
        }
    }
}
