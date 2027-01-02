//! The conversations of a project that the user moves to another folder (`crate::project::relocation`). pi goes on with one
//! only while the folder in its file's header is there, and finds it by the folder its file is in. So each file is written
//! anew, under its own name, with the new folder in its header, and the old one goes once the project is at its new place.
//!
//! Besides deleting a conversation, this is the only change Piton makes to pi's files, and only when the user moves a project.
//! An old file is removed only when all that's in it is in the new one. Doing it again goes on with what's left.

use std::{
    collections::HashMap,
    fs::File,
    io::{self, BufRead, BufReader, ErrorKind, Read, Seek, Write},
    path::{Path, PathBuf},
};

use serde_json::Value;

use super::sessions::{NamedFolder, default_folder, named_folder, same_file};
use crate::project::relocation::Relocation;

/// What a file is called while it's written, beside where it goes: pi and Piton list only `.jsonl` files.
const UNFINISHED: &str = "moving";

/// A conversation that goes along.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Moving {
    /// Where it is, and where it's kept as being: they differ for one inside the project's own folders.
    file: PathBuf,
    kept: PathBuf,
    /// Where it goes.
    to: PathBuf,
    /// That's the file itself: in a folder that's for every project, or where a disk takes big and small letters for the same
    /// and only those differ. It's replaced then, once the project is moved.
    in_place: bool,
    folder: PathBuf,
}

/// The conversations that go along, each file once.
#[derive(Debug, Default)]
pub struct Conversations(Vec<Moving>);

/// Where the file `file` of a conversation in `cwd` goes once that's `folder`: into pi's own folder for it, or, from any other
/// one, nowhere.
fn place(file: &Path, cwd: &Path, folder: &Path) -> Option<PathBuf> {
    let named = |folder: &Path| default_folder(Path::new(""), folder).file_name().map(ToOwned::to_owned);
    let (parent, name) = (file.parent()?, file.file_name()?);
    Some(match parent.file_name().map(ToOwned::to_owned) == named(cwd) {
        true => parent.with_file_name(named(folder)?).join(name),
        false => file.to_path_buf(),
    })
}

impl Conversations {
    /// Those of `files`, as they're kept, that ran in `relocation`'s old folders: to be asked once the folders are moved. One
    /// pi hasn't written yet, or whose header names no folder, needs nothing: pi goes on with it wherever it's started.
    pub fn of(files: impl IntoIterator<Item = PathBuf>, relocation: &Relocation) -> Self {
        let mut found: Vec<Moving> = files
            .into_iter()
            .filter_map(|kept| {
                let file = relocation.of(&kept).unwrap_or_else(|| kept.clone());
                let cwd = match named_folder(&file) {
                    NamedFolder::Folder(cwd) => cwd,
                    NamedFolder::Unwritten | NamedFolder::Unnamed | NamedFolder::Unreadable => return None,
                };
                let folder = relocation.of(&cwd)?;
                let to = place(&file, &cwd, &folder)?;
                let in_place = same_file(&to, &file);
                Some(Moving {
                    file,
                    kept,
                    to,
                    in_place,
                    folder,
                })
            })
            .collect();
        found.sort_by(|a, b| a.file.cmp(&b.file));
        found.dedup_by(|a, b| a.file == b.file);
        Self(found)
    }

    /// Those of them whose new file is there: what an interrupted move left.
    pub fn left_over(self) -> Self {
        Self(
            self.0
                .into_iter()
                .filter(|one| !one.in_place && holds_all(&one.to, &one.file).unwrap_or(false))
                .collect(),
        )
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn extend(&mut self, others: Self) {
        self.0.extend(others.0);
    }

    /// Each file as it's kept, and as it's to be kept.
    pub fn paths(&self) -> Vec<(PathBuf, PathBuf)> {
        let paths = self.0.iter().map(|one| (one.kept.clone(), one.to.clone()));
        paths.filter(|(kept, to)| kept != to).collect()
    }

    /// Writes every new file. The old ones stay as they are. All of them, or none.
    pub fn write(&self) -> io::Result<Written<'_>> {
        let moved: HashMap<&Path, &Path> = self
            .0
            .iter()
            .map(|one| (one.kept.as_path(), one.to.as_path()))
            .collect();
        let mut written = Written {
            conversations: self,
            made: Vec::new(),
        };
        for one in &self.0 {
            match one.write(&moved) {
                Ok(Some(path)) => written.made.push(path),
                Ok(None) => {}
                Err(e) => {
                    written.undo();
                    return Err(io::Error::new(e.kind(), format!("{}: {e}", one.file.display())));
                }
            }
        }
        Ok(written)
    }
}

/// New files that are there beside the old ones.
#[derive(Debug)]
pub struct Written<'a> {
    conversations: &'a Conversations,
    /// The ones this made.
    made: Vec<PathBuf>,
}

impl Written<'_> {
    /// The project isn't moved after all: what was made goes.
    pub fn undo(self) {
        for path in &self.made {
            let _ = std::fs::remove_file(path);
            remove_empty(path.parent());
        }
    }

    /// The project is at its new place: the old files go. What couldn't be removed is there still, and named.
    pub fn finish(self) -> Result<(), String> {
        let mut left = Vec::new();
        for one in &self.conversations.0 {
            let done = match one.in_place {
                true => match holds_all(&one.unfinished(), &one.file) {
                    Ok(true) => std::fs::rename(one.unfinished(), &one.file),
                    Ok(false) => Err(io::Error::other("it changed meanwhile")),
                    Err(e) => Err(e),
                },
                false => match holds_all(&one.to, &one.file) {
                    Ok(true) => std::fs::remove_file(&one.file),
                    Ok(false) => Err(io::Error::other("it changed meanwhile")),
                    Err(e) => Err(e),
                },
            };
            match done {
                Ok(()) => remove_empty(one.file.parent()),
                Err(e) => left.push(format!("{}: {e}", one.file.display())),
            }
        }
        // pi's folder gets the new name too, where only its letters differ.
        for one in self
            .conversations
            .0
            .iter()
            .filter(|one| one.in_place && one.to != one.file)
        {
            if let (Some(from), Some(to)) = (one.file.parent(), one.to.parent()) {
                let _ = std::fs::rename(from, to);
            }
        }
        match left.as_slice() {
            [] => Ok(()),
            [first, rest @ ..] => Err(match rest.len() {
                0 => first.clone(),
                more => format!("{first}, and {more} more"),
            }),
        }
    }
}

impl Moving {
    fn unfinished(&self) -> PathBuf {
        let mut name = self.to.as_os_str().to_owned();
        name.push(".");
        name.push(UNFINISHED);
        name.into()
    }

    /// Writes the new file, and says where it is. None when an interrupted move left a whole one.
    fn write(&self, moved: &HashMap<&Path, &Path>) -> io::Result<Option<PathBuf>> {
        let apart = !self.in_place;
        if apart && self.to.symlink_metadata().is_ok() {
            if holds_all(&self.to, &self.file)? {
                return Ok(None);
            }
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                format!("another conversation is at {}", self.to.display()),
            ));
        }
        let unfinished = self.unfinished();
        if let Some(parent) = self.to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let done = self.write_to(&unfinished, moved).and_then(|()| match apart {
            true => std::fs::rename(&unfinished, &self.to).map(|()| self.to.clone()),
            // In the old one's place only once the project is moved.
            false => Ok(unfinished.clone()),
        });
        if done.is_err() {
            let _ = std::fs::remove_file(&unfinished);
            remove_empty(self.to.parent());
        }
        done.map(Some)
    }

    fn write_to(&self, path: &Path, moved: &HashMap<&Path, &Path>) -> io::Result<()> {
        let old = File::open(&self.file)?;
        let meta = old.metadata()?;
        let mut old = BufReader::new(old);
        let mut header = read_header(&mut old)?;
        let text = |path: &Path| Value::String(path.to_string_lossy().into_owned());
        header["cwd"] = text(&self.folder);
        // One it was forked from that goes along too.
        let parent = header.get("parentSession").and_then(Value::as_str).map(Path::new);
        if let Some(to) = parent.and_then(|parent| moved.get(parent)) {
            header["parentSession"] = text(to);
        }
        // Agents may write in pi's folder: whatever has the name, a link above all, is never written to. One an interrupted
        // move left goes the same way.
        match std::fs::remove_file(path) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            Ok(()) | Err(_) => {}
        }
        let mut new = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
        new.set_permissions(meta.permissions())?;
        writeln!(new, "{header}")?;
        io::copy(&mut old, &mut new)?;
        // Lists are in the order of the last message.
        new.set_modified(meta.modified()?)?;
        new.sync_all()
    }
}

/// Reads to the end of the header, as pi finds it: the first line that's JSON.
fn read_header(file: &mut impl BufRead) -> io::Result<Value> {
    let mut line = Vec::new();
    loop {
        line.clear();
        if file.read_until(b'\n', &mut line)? == 0 {
            return Err(io::Error::other("it has no header"));
        }
        if let Ok(header) = serde_json::from_slice::<Value>(&line) {
            return match header.get("type").and_then(Value::as_str) {
                Some("session") => Ok(header),
                Some(_) | None => Err(io::Error::other("it has no header")),
            };
        }
    }
}

/// Whether everything after `old`'s header is in `new` too, another file, which may have gone on since.
fn holds_all(new: &Path, old: &Path) -> io::Result<bool> {
    if same_file(new, old) {
        return Ok(false);
    }
    let mut files = [BufReader::new(File::open(new)?), BufReader::new(File::open(old)?)];
    for file in &mut files {
        read_header(file)?;
    }
    let [mut new, mut old] = files;
    let left = |file: &mut BufReader<File>| -> io::Result<u64> {
        let at = file.stream_position()?;
        Ok(file.get_ref().metadata()?.len().saturating_sub(at))
    };
    let (there, wanted) = (left(&mut new)?, left(&mut old)?);
    if there < wanted {
        return Ok(false);
    }
    let (mut a, mut b) = (vec![0; 64 * 1024], vec![0; 64 * 1024]);
    let mut wanted = wanted as usize;
    while wanted > 0 {
        let size = wanted.min(a.len());
        new.read_exact(&mut a[..size])?;
        old.read_exact(&mut b[..size])?;
        if a[..size] != b[..size] {
            return Ok(false);
        }
        wanted -= size;
    }
    Ok(true)
}

/// A folder of pi's for a folder that has no conversations any more.
fn remove_empty(folder: Option<&Path>) {
    // It fails for one that isn't empty.
    if let Some(folder) = folder {
        let _ = std::fs::remove_dir(folder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Files {
        _dir: tempfile::TempDir,
        root: PathBuf,
        relocation: Relocation,
    }

    impl Files {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(dir.path()).unwrap();
            let relocation = Relocation::new(Path::new("/p/app"), Path::new("/q/web")).unwrap();
            Self {
                _dir: dir,
                root,
                relocation,
            }
        }

        /// A conversation of `cwd` in `folder`.
        fn write(&self, folder: &Path, name: &str, cwd: &str, more: Value) -> PathBuf {
            let folder = self.root.join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            let mut header = serde_json::json!({"type": "session", "version": 3, "id": name, "cwd": cwd});
            header
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            let file = folder.join(name);
            std::fs::write(&file, format!("\n{header}\n{}", self.body(name))).unwrap();
            file
        }

        fn body(&self, name: &str) -> String {
            format!("{{\"type\":\"message\",\"id\":\"{name}\"}}\nnot json\n{{\"type\":\"message\"}}")
        }

        fn in_pi_s_folder(&self, name: &str, cwd: &str) -> PathBuf {
            let folder = default_folder(&self.root, Path::new(cwd));
            self.write(&folder, name, cwd, serde_json::json!({}))
        }

        fn of(&self, files: &[&PathBuf]) -> Conversations {
            Conversations::of(files.iter().map(|file| (*file).clone()), &self.relocation)
        }
    }

    fn header(file: &Path) -> Value {
        read_header(&mut BufReader::new(File::open(file).unwrap())).unwrap()
    }

    #[test]
    fn a_conversation_goes_to_its_new_folder_and_the_old_file_goes_last() {
        let files = Files::new();
        let old = files.in_pi_s_folder("a.jsonl", "/p/app.workers/fix");
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(at)
            .unwrap();
        let forked = files.write(
            &default_folder(&files.root, Path::new("/p/app")),
            "b.jsonl",
            "/p/app",
            serde_json::json!({"parentSession": old}),
        );
        let conversations = files.of(&[&old, &forked, &old]);
        assert_eq!(conversations.len(), 2);
        let new = default_folder(&files.root, Path::new("/q/web.workers/fix")).join("a.jsonl");
        assert!(conversations.paths().contains(&(old.clone(), new.clone())));
        let written = conversations.write().unwrap();
        assert!(old.exists() && new.exists());
        written.finish().unwrap();
        assert!(!old.exists() && !old.parent().unwrap().exists());
        assert_eq!(
            (header(&new)["cwd"].as_str(), header(&new)["id"].as_str()),
            (Some("/q/web.workers/fix"), Some("a.jsonl"))
        );
        assert!(std::fs::read_to_string(&new).unwrap().ends_with(&files.body("a.jsonl")));
        assert_eq!(new.metadata().unwrap().modified().unwrap(), at);
        let fork = default_folder(&files.root, Path::new("/q/web")).join("b.jsonl");
        assert_eq!(header(&fork)["parentSession"].as_str(), new.to_str());
    }

    #[test]
    fn a_move_that_fails_leaves_the_old_files_alone() {
        let files = Files::new();
        let (a, b) = (
            files.in_pi_s_folder("a.jsonl", "/p/app"),
            files.in_pi_s_folder("b.jsonl", "/p/app"),
        );
        let before = std::fs::read(&a).unwrap();
        files.of(&[&a]).write().unwrap().undo();
        let new = default_folder(&files.root, Path::new("/q/web"));
        assert!(!new.exists());
        // Another conversation has the second one's name there.
        files.in_pi_s_folder("b.jsonl", "/q/web");
        std::fs::write(
            new.join("b.jsonl"),
            "{\"type\":\"session\",\"cwd\":\"/q/web\"}\nanother\n",
        )
        .unwrap();
        assert!(files.of(&[&a, &b]).write().is_err());
        assert!(!new.join("a.jsonl").exists());
        assert_eq!(std::fs::read(&a).unwrap(), before);
        assert!(
            std::fs::read_to_string(new.join("b.jsonl"))
                .unwrap()
                .ends_with("another\n")
        );
    }

    #[test]
    fn an_interrupted_move_goes_on_and_loses_no_word() {
        use std::io::Write;
        let files = Files::new();
        let (a, b) = (
            files.in_pi_s_folder("a.jsonl", "/p/app"),
            files.in_pi_s_folder("b.jsonl", "/p/app"),
        );
        let _ = files.of(&[&a]).write().unwrap();
        // What was finished, and went on since, is one; what never got a new file isn't.
        let new = default_folder(&files.root, Path::new("/q/web")).join("a.jsonl");
        let more = |file: &Path| {
            File::options()
                .append(true)
                .open(file)
                .unwrap()
                .write_all(b"\nmore")
                .unwrap()
        };
        more(&new);
        let left = files.of(&[&a, &b]).left_over();
        assert_eq!(left.len(), 1);
        left.write().unwrap().finish().unwrap();
        assert!(!a.exists() && b.exists());
        assert!(std::fs::read_to_string(&new).unwrap().ends_with("more"));
        // The old one went on after the new one was written: it stays.
        let conversations = files.of(&[&b]);
        let written = conversations.write().unwrap();
        more(&b);
        assert!(written.finish().is_err());
        assert!(b.exists());
    }

    /// One folder for every project's conversations: a file keeps its place, and gets the new folder last.
    #[test]
    fn a_shared_folder_keeps_its_files() {
        let files = Files::new();
        let old = files.write(Path::new("shared"), "a.jsonl", "/p/app", serde_json::json!({}));
        let other = files.write(Path::new("shared"), "b.jsonl", "/p/other", serde_json::json!({}));
        let conversations = files.of(&[&old, &other]);
        assert_eq!((conversations.len(), conversations.paths().len()), (1, 0));
        conversations.write().unwrap().undo();
        assert_eq!(header(&old)["cwd"], "/p/app");
        let written = conversations.write().unwrap();
        assert_eq!(header(&old)["cwd"], "/p/app");
        // It got something new since: it stays, and the same again takes that along.
        let mut opened = File::options().append(true).open(&old).unwrap();
        opened.write_all(b"\nmore").unwrap();
        assert!(written.finish().is_err());
        assert!(std::fs::read_to_string(&old).unwrap().ends_with("more"));
        conversations.write().unwrap().finish().unwrap();
        assert_eq!(header(&old)["cwd"], "/q/web");
        let whole = format!("{}\nmore", files.body("a.jsonl"));
        assert!(std::fs::read_to_string(&old).unwrap().ends_with(&whole));
        assert_eq!(std::fs::read_dir(old.parent().unwrap()).unwrap().count(), 2);
        assert_eq!(files.of(&[&old]).len(), 0, "nothing is left to do");
    }

    /// On a disk that takes big and small letters for the same, as the Mac's does, both folders of pi's are one.
    #[test]
    fn a_folder_that_differs_only_in_letters_keeps_its_files() {
        let files = Files::new();
        let old = files.in_pi_s_folder("a.jsonl", "/p/acme-Web");
        let relocation = Relocation::new(Path::new("/p/acme-Web"), Path::new("/p/Acme/Web")).unwrap();
        let new = default_folder(&files.root, Path::new("/p/Acme/Web")).join("a.jsonl");
        let conversations = Conversations::of([old.clone()], &relocation);
        assert_eq!(
            conversations.paths(),
            [(old.clone(), new.clone())],
            "it's kept by its new name"
        );
        conversations.write().unwrap().undo();
        assert_eq!(header(&old)["cwd"], "/p/acme-Web");
        conversations.write().unwrap().finish().unwrap();
        let listed = super::super::sessions::files(new.parent().unwrap());
        assert_eq!(
            listed.into_iter().map(|(file, _)| file).collect::<Vec<_>>(),
            std::slice::from_ref(&new)
        );
        let folders = std::fs::read_dir(files.root.join("sessions")).unwrap();
        let folders: Vec<PathBuf> = folders.map(|one| one.unwrap().path()).collect();
        assert_eq!(folders, [new.parent().unwrap()], "pi's folder has the new name");
        assert_eq!(header(&new)["cwd"], "/p/Acme/Web", "it's found in its new folder");
        assert!(std::fs::read_to_string(&new).unwrap().ends_with(&files.body("a.jsonl")));
        // The same file under two names is never taken for two.
        let linked = files.root.join("linked.jsonl");
        std::fs::hard_link(&new, &linked).unwrap();
        assert!(!holds_all(&linked, &new).unwrap());
    }

    /// A link has the name the file has while it's written: what it leads to isn't touched.
    #[test]
    fn nothing_is_written_through_a_link() {
        let files = Files::new();
        let old = files.in_pi_s_folder("a.jsonl", "/p/app");
        let outside = files.root.join("outside");
        std::fs::write(&outside, "mine").unwrap();
        let new = default_folder(&files.root, Path::new("/q/web"));
        std::fs::create_dir_all(&new).unwrap();
        std::os::unix::fs::symlink(&outside, new.join("a.jsonl.moving")).unwrap();
        files.of(&[&old]).write().unwrap().finish().unwrap();
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "mine");
        assert_eq!(header(&new.join("a.jsonl"))["cwd"], "/q/web");
        // One in the new file's own place refuses the move.
        let old = files.in_pi_s_folder("b.jsonl", "/p/app");
        std::os::unix::fs::symlink(&outside, new.join("b.jsonl")).unwrap();
        assert!(files.of(&[&old]).write().is_err());
        assert!(old.exists());
    }

    #[test]
    fn what_names_no_old_folder_is_left() {
        let files = Files::new();
        let unwritten = files.root.join("none.jsonl");
        let broken = files.root.join("broken.jsonl");
        std::fs::write(&broken, "nothing").unwrap();
        assert_eq!(files.of(&[&unwritten, &broken]).len(), 0);
    }
}
