//! Git LFS: a clone's checkout needs the files its pointers name, and downloading them takes a login. So the depot
//! downloads what the clone lacks, and the clone's own Git LFS stores it, in its sandbox and under the hash it computes.
//!
//! The address is the user's or the source's own (`lfs.url`), else the one Git LFS takes from `origin`. One that's
//! committed (`.lfsconfig`) is what the repository says, so it never decides where the daemon signs in.

use std::path::PathBuf;

use super::{Address, Bringing, Depot, Failed, Operation, settings::Setting, setups::Kind};
use crate::project::update::Fed;

/// How the project's checkouts use Git LFS.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LargeFiles {
    /// Whether a checkout replaces pointers with their files.
    pub at_checkout: bool,
    /// The source's own addresses, else the user's, by their keys: `lfs.url`, `lfs.pushurl`, `remote.origin.lfsurl`,
    /// `remote.origin.lfspushurl`.
    pub addresses: Vec<(String, String)>,
    /// Which files a checkout gets and leaves out (`lfs.fetchinclude`, `lfs.fetchexclude`): the source's own settings,
    /// else the user's. Without one, the project's `.lfsconfig` says it.
    pub include: Option<String>,
    pub exclude: Option<String>,
}

/// The keys of an address, in the source's settings and in `.lfsconfig`.
pub const ADDRESS_KEYS: &str = r"^(lfs\.(push)?url|remote\.origin\.lfs(push)?url)$";

/// A file too large for Git, as its pointer has it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Pointer {
    /// The SHA-256 of the file.
    pub oid: String,
    pub size: u64,
}

/// A pointer is smaller than this.
pub(super) const POINTER_LIMIT: u64 = 1024;

impl Pointer {
    pub fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        let version = lines.next()?.strip_prefix("version ")?;
        if !version.starts_with("https://git-lfs.github.com/spec/")
            && !version.starts_with("https://hawser.github.com/")
        {
            return None;
        }
        let rest: Vec<&str> = lines.collect();
        let field = |name: &str| rest.iter().find_map(|line| line.strip_prefix(name)?.strip_prefix(' '));
        let oid = field("oid")?.strip_prefix("sha256:")?;
        let valid = oid.len() == 64 && oid.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        valid.then_some(())?;
        Some(Self {
            oid: oid.to_string(),
            size: field("size")?.parse().ok()?,
        })
    }

    /// Where Git LFS keeps the file, in its folder of objects.
    pub fn place(&self) -> PathBuf {
        [&self.oid[..2], &self.oid[2..4], &self.oid].iter().collect()
    }
}

/// Whether `settings` have a checkout fetch large files: set up (`git lfs install`), and not to leave pointers (`--skip`).
pub fn at_checkout(settings: &[Setting]) -> bool {
    let last = |key: &str| {
        settings
            .iter()
            .rev()
            .find(|s| s.key == key)
            .and_then(|s| s.value.as_deref())
    };
    last("filter.lfs.process")
        .or(last("filter.lfs.smudge"))
        .is_some_and(|command| !command.is_empty() && !command.contains("--skip"))
}

impl Depot {
    /// `git lfs <args>` in the depot, at the addresses that count, keeping its files here.
    pub(super) fn lfs(&self, remote: &[(&str, String)], args: &[&str]) -> std::process::Command {
        let mut command = crate::project::git::own(&self.git, &self.repository, &self.settings, &self.env);
        let own = self
            .large_files
            .addresses
            .iter()
            .map(|(key, url)| (key.as_str(), url.clone()));
        for (key, value) in own
            .chain(remote.iter().cloned())
            // A connection it shares would be a socket that others on this Mac can reach.
            .chain([
                ("lfs.storage", "lfs".to_string()),
                ("lfs.ssh.automultiplex", "false".into()),
            ])
        {
            command.args(["-c", &format!("{key}={value}")]);
        }
        // It prints while data moves only when it's told to: silence is then a stalled connection.
        command.arg("lfs").args(args).env("GIT_LFS_FORCE_PROGRESS", "1");
        command
    }

    /// Whether there's a Git LFS to run; an error when it's one agents may change.
    pub(super) fn has_git_lfs(&self) -> Result<bool, String> {
        self.git_lfs.as_ref().map(Option::is_some).map_err(ToString::to_string)
    }

    /// Whether large files for the remote at `address` take a login: not when they're in a folder on this Mac, which the
    /// clone's own Git LFS reaches.
    pub(super) fn large_files_sign_in(&self, address: &Address) -> bool {
        let own = &self.large_files.addresses;
        own.iter()
            .any(|(_, url)| Address::parse(url, self.source.path()).is_ok_and(|a| a.network().is_some()))
            || (own.is_empty() && address.network().is_some())
    }

    /// The server Git LFS asks for the files of the remote at `address`, for the user. In Git LFS's own order.
    pub(super) fn large_files_server(&self, operation: Operation, address: &Address) -> String {
        let keys: &[&str] = match operation {
            Operation::Fetch => &["lfs.url", "remote.origin.lfsurl"],
            Operation::Push => &[
                "lfs.pushurl",
                "lfs.url",
                "remote.origin.lfspushurl",
                "remote.origin.lfsurl",
            ],
        };
        let named = keys
            .iter()
            .find_map(|key| self.large_files.addresses.iter().find(|(set, _)| set == key));
        let named = named.and_then(|(_, url)| Address::parse(url, self.source.path()).ok());
        named.as_ref().unwrap_or(address).server()
    }

    /// Refuses a program of the user's settings that would move the files.
    pub(super) fn check_transfer_program(&self) -> Result<(), String> {
        let program = |s: &&Setting| {
            let named = s.key.starts_with("lfs.customtransfer.") || s.key.ends_with(".standalonetransferagent");
            named && s.key.starts_with("lfs.")
        };
        match self.users.iter().find(program) {
            Some(setting) => Err(self
                .refusal(&self.origin.url(), Kind::LargeFileProgram, setting)
                .to_string()),
            None => Ok(()),
        }
    }

    /// Gives the clone the large files of `target`, already here, that it lacks.
    pub fn bring_large_files(&self, with: &Bringing<'_>, target: &str) -> Result<(), Failed> {
        let none = matches!(self.git_lfs, Ok(None));
        if !self.large_files.at_checkout || none || !self.large_files_sign_in(&self.origin) {
            return Ok(());
        }
        let wanted = self.pointers_of(target)?;
        if wanted.is_empty() {
            return Ok(());
        }
        self.has_git_lfs()?;
        let kept = kept_in(with)?;
        let missing: Vec<&(String, String, Pointer)> = wanted
            .iter()
            .filter(|(_, _, pointer)| {
                let file = kept.join(pointer.place()).metadata();
                !file.is_ok_and(|file| file.is_file() && file.len() == pointer.size)
            })
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        self.check_committed_address(target, &self.origin)?;
        self.check_transfer_program()?;
        let brought = self.download(with, target, &missing);
        self.clear_large_files();
        brought
    }

    fn download(
        &self,
        with: &Bringing<'_>,
        target: &str,
        missing: &[&(String, String, Pointer)],
    ) -> Result<(), Failed> {
        // Only those, at their paths, so the settings that leave some out still count.
        let entries: Vec<(&str, &str)> = missing
            .iter()
            .map(|(path, blob, _)| (path.as_str(), blob.as_str()))
            .collect();
        let commit = self.commit_of(&entries)?;
        let mut args = Vec::new();
        let (include, exclude) = (&self.large_files.include, &self.large_files.exclude);
        for (option, set, key) in [
            ("include", include, "lfs.fetchinclude"),
            ("exclude", exclude, "lfs.fetchexclude"),
        ] {
            if let Some(value) = set.clone().or_else(|| self.committed(target, key)) {
                args.push(format!("--{option}={value}"));
            }
        }
        let mut words = vec!["fetch"];
        words.extend(args.iter().map(String::as_str));
        words.extend(["origin", &commit]);
        with.remote(
            self.large_files_server(Operation::Fetch, &self.origin),
            self.lfs(&[], &words),
        )?;
        for (path, _, pointer) in missing {
            // One the settings leave out stays a pointer in the checkout too.
            let Ok(file) = std::fs::File::open(self.large_file(pointer)) else {
                continue;
            };
            let stored = with.runner.fed(with.checkout, &["lfs", "clean"], Fed::input(file))?;
            if Pointer::parse(&stored).as_ref() != Some(pointer) {
                return Err(format!("Git LFS in {} stored {path} as another file", with.checkout.display()).into());
            }
        }
        Ok(())
    }

    /// Where the depot has a large file while it moves.
    pub(super) fn large_file(&self, pointer: &Pointer) -> PathBuf {
        self.repository.join("lfs/objects").join(pointer.place())
    }

    /// They're only passed on: the depot keeps none.
    pub(super) fn clear_large_files(&self) {
        match std::fs::remove_dir_all(self.repository.join("lfs")) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => crate::log!("{}: can't remove its large files: {e}", self.repository.display()),
        }
    }

    /// A commit of a tree with only `entries` (path and blob), on no branch.
    pub(super) fn commit_of(&self, entries: &[(&str, &str)]) -> Result<String, String> {
        let index = self.repository.with_file_name("index");
        let _ = std::fs::remove_file(&index);
        let lines: String = entries
            .iter()
            .map(|(path, blob)| format!("100644 {blob}\t{path}\0"))
            .collect();
        let mut env = self.env.clone();
        env.insert("GIT_INDEX_FILE".into(), index.to_string_lossy().into_owned());
        for (name, value) in [("NAME", "piton"), ("EMAIL", "piton@localhost")] {
            env.insert(format!("GIT_AUTHOR_{name}"), value.into());
            env.insert(format!("GIT_COMMITTER_{name}"), value.into());
        }
        let made = (|| {
            self.fed_with(&["update-index", "--add", "-z", "--index-info"], &lines, &env)?;
            let tree = super::output(self.command(&["write-tree"], &env))?;
            let args = ["-c", "commit.gpgSign=false", "commit-tree", &tree, "-m", "large files"];
            super::output(self.command(&args, &env))
        })();
        let _ = std::fs::remove_file(&index);
        made
    }

    /// The large files of `commit`'s tree: path, blob, and pointer.
    fn pointers_of(&self, commit: &str) -> Result<Vec<(String, String, Pointer)>, String> {
        let tree = self.local(&["ls-tree", "-r", "-l", "-z", commit])?;
        // `<mode> <type> <object> <size>\t<path>`
        let small: Vec<(&str, &str)> = tree
            .split('\0')
            .filter_map(|line| line.split_once('\t'))
            .filter_map(|(meta, path)| {
                let [mode, "blob", blob, size] = meta.split_whitespace().collect::<Vec<_>>()[..] else {
                    return None;
                };
                let regular = mode != "120000" && size.parse::<u64>().is_ok_and(|size| size < POINTER_LIMIT);
                regular.then_some((path, blob))
            })
            .collect();
        let paths: String = small.iter().map(|(path, _)| format!("{path}\0")).collect();
        let source = format!("--source={commit}");
        let filters = self.fed(&["check-attr", &source, "-z", "--stdin", "filter"], &paths)?;
        // `<path>\0filter\0<value>\0`
        let fields: Vec<&str> = filters.split('\0').collect();
        let under: std::collections::HashSet<&str> = fields
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|[_, _, value]| *value == "lfs")
            .map(|[path, _, _]| *path)
            .collect();
        let under: Vec<(&str, &str)> = small.into_iter().filter(|(path, _)| under.contains(path)).collect();
        let blobs: Vec<&str> = under.iter().map(|(_, blob)| *blob).collect();
        let pointers = self.pointers_in(&blobs)?;
        Ok(under
            .into_iter()
            .filter_map(|(path, blob)| Some((path.to_string(), blob.to_string(), pointers.get(blob)?.clone())))
            .collect())
    }

    /// The pointers among `blobs`.
    pub(super) fn pointers_in(&self, blobs: &[&str]) -> Result<std::collections::HashMap<String, Pointer>, String> {
        if blobs.is_empty() {
            return Ok(Default::default());
        }
        let content = self.fed(&["cat-file", "--batch"], &blobs.join("\n"))?;
        // `<object> blob <size>`, the content, and an empty line. A pointer has a line that says what it is.
        let mut found = std::collections::HashMap::new();
        let mut rest = content.as_str();
        for blob in blobs {
            let Some(at) = rest.find(&format!("{blob} blob ")) else {
                continue;
            };
            let Some((_, body)) = rest[at..].split_once('\n') else {
                continue;
            };
            let text: String = body
                .lines()
                .take_while(|line| !line.is_empty())
                .map(|l| format!("{l}\n"))
                .collect();
            if let Some(pointer) = Pointer::parse(&text) {
                found.insert(blob.to_string(), pointer);
            }
            rest = body;
        }
        Ok(found)
    }

    /// `key` in `commit`'s `.lfsconfig`.
    fn committed(&self, commit: &str, key: &str) -> Option<String> {
        let blob = format!("{commit}:.lfsconfig");
        self.local(&["config", "--blob", &blob, "--get", key]).ok()
    }

    /// Refuses when `commit` says its large files are elsewhere, and neither the user nor the source's own settings have an
    /// address for them.
    pub(super) fn check_committed_address(&self, commit: &str, remote: &Address) -> Result<(), String> {
        if !self.large_files.addresses.is_empty() {
            return Ok(());
        }
        let blob = format!("{commit}:.lfsconfig");
        let Ok(committed) = self.local(&["config", "--blob", &blob, "--get-regexp", ADDRESS_KEYS]) else {
            return Ok(());
        };
        let usual = format!("{}/info/lfs", remote.url().trim_end_matches('/'));
        let usual_git = format!(
            "{}.git/info/lfs",
            remote.url().trim_end_matches('/').trim_end_matches(".git")
        );
        for line in committed.lines() {
            let (_, url) = line.split_once(' ').unwrap_or((line, ""));
            if [&usual, &usual_git].contains(&&url.trim_end_matches('/').to_string()) {
                continue;
            }
            // Its text is the repository's: shown only when it's a plain address.
            let url = match Address::parse(url, self.source.path()) {
                Ok(Address::Network { url, .. }) if url.chars().all(|c| c.is_ascii_graphic() && c != '\'') => url,
                Ok(_) | Err(_) => "<address>".into(),
            };
            return Err(format!(
                "the project's .lfsconfig says its large files are at {url}, and Piton signs in only where you say. If \
                 that's right, run `git config lfs.url '{url}'` in the project's own checkout, remove {}, where Piton \
                 remembers the addresses from before, and try again",
                self.repository.with_file_name(super::remembered::FILE).display()
            ));
        }
        Ok(())
    }
}

/// Where Git LFS in the clone keeps its files. Asked in the sandbox, and only looked at: a wrong answer means a file is
/// brought again, or that the checkout finds it missing.
fn kept_in(with: &Bringing<'_>) -> Result<PathBuf, String> {
    let env = with.runner.sandboxed(with.checkout, &["lfs", "env"])?;
    env.lines()
        .find_map(|line| line.strip_prefix("LocalMediaDir="))
        .map(PathBuf::from)
        .ok_or_else(|| "Git LFS doesn't say where it keeps files".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointers_are_told_from_other_files() {
        let oid = "5d".repeat(32);
        let text = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 12\n");
        let pointer = Pointer::parse(&text).unwrap();
        assert_eq!((pointer.oid.as_str(), pointer.size), (oid.as_str(), 12));
        assert_eq!(pointer.place(), PathBuf::from("5d/5d").join(&oid));
        for other in [
            "hello",
            "version https://git-lfs.github.com/spec/v1\noid sha256:../../x\nsize 1\n",
            &text.replace("size 12", "size x"),
            &text.replace("git-lfs.github.com", "example.com"),
        ] {
            assert_eq!(Pointer::parse(other), None, "{other}");
        }
    }

    #[test]
    fn a_checkout_that_leaves_pointers_needs_no_files() {
        let set = |key: &str, value: &str| Setting {
            key: key.into(),
            value: Some(value.into()),
        };
        assert!(at_checkout(&[set("filter.lfs.process", "git-lfs filter-process")]));
        assert!(at_checkout(&[set("filter.lfs.smudge", "git-lfs smudge -- %f")]));
        assert!(!at_checkout(&[set(
            "filter.lfs.process",
            "git-lfs filter-process --skip"
        )]));
        assert!(!at_checkout(&[set("filter.other.process", "x")]));
    }
}
