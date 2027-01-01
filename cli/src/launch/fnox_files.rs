//! The config files fnox loads for a workspace: whose they are, what the ones in a Git repository would do, and the
//! folder fnox runs in.
//!
//! - **The user's own:** the global config with its imports, and files in folders outside Git. They need no question.
//! - **A repository's:** every other one, an untracked one in a checkout and what one imports from anywhere included. fnox runs on the host with the user's
//!   secrets and starts what these files name, so they count only once the user said yes to their contents
//!   (`crate::trust`, [`Approval`]).
//!
//! Without that yes, fnox runs in the folder above the outermost repository. What's in a repository is below that folder,
//! so fnox finds the user's own files there, and all of them; `--config` would take one file and skip local and profile
//! files.
//!
//! A line of the question shows what a file says, never a value that may be a secret.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::Output,
};

use sha2::{Digest, Sha256};
use toml::{Table, Value};

use super::{
    Env,
    fnox::{FnoxError, ProxyRule, RuleSource, Rules, first_error},
};
use crate::{
    config::{Approval, GrantEntry, Grants, in_repository, outermost_repository},
    integrations::Program,
    processes::{command, output::output},
};

/// The most files of a plugin's folder that are read: a larger one can't be told to be unchanged.
const PLUGIN_FILES: usize = 1000;

/// How much of a reference to a stored secret a line shows.
const REFERENCE: usize = 200;

/// The providers whose secrets' `value` names an item of a store. For any other it may be the secret itself (`plain`) or
/// its encrypted form.
const REFERENCES: &[&str] = &[
    "1password",
    "aws-ps",
    "aws-sm",
    "azure-ac",
    "azure-sm",
    "bitwarden",
    "bitwarden-sm",
    "doppler",
    "enpass",
    "foks",
    "gcp-sm",
    "gopass",
    "infisical",
    "keepass",
    "keeper-sm",
    "keychain",
    "kubernetes",
    "password-store",
    "passwordstate",
    "proton-pass",
    "vault",
];

/// Where a launch starts, for finding fnox's files.
#[derive(Debug, Clone, Copy)]
pub struct Place<'a> {
    /// The folder pi starts in, symlinks resolved.
    pub workspace: &'a Path,
    /// The workspace's checkout.
    pub checkout: &'a Path,
    pub home: &'a Path,
}

/// fnox as Piton runs it: its program, and the daemon's base environment.
#[derive(Debug, Clone, Copy)]
pub struct Fnox<'a> {
    pub program: &'a Program,
    pub env: &'a Env,
}

impl Fnox<'_> {
    pub(super) fn run(&self, folder: &Path, args: &[&str]) -> Result<Output, FnoxError> {
        // Another fnox that hangs may be started at the same moment.
        output(
            command(&self.program.program)
                .args(&self.program.args)
                .args(args)
                .current_dir(folder)
                .env_clear()
                .envs(self.env),
        )
        .map_err(FnoxError::Spawn)
    }

    /// The profile it runs with, whose own files it loads too: the one its command names, else its environment's.
    fn profile(&self) -> Option<&str> {
        let args = &self.program.args;
        let after = |flag: &str| args.iter().position(|arg| arg == flag).and_then(|at| args.get(at + 1));
        let joined = || args.iter().find_map(|arg| arg.strip_prefix("--profile="));
        after("-P")
            .or_else(|| after("--profile"))
            .map(String::as_str)
            .or_else(joined)
            .or_else(|| self.env.get("FNOX_PROFILE").map(String::as_str))
            .filter(|profile| !profile.is_empty())
    }

    /// The files fnox loads in `folder`, imports included, nearest first.
    pub(super) fn files(&self, folder: &Path) -> Result<Vec<PathBuf>, FnoxError> {
        let out = self.run(folder, &["config-files"])?;
        if !out.status.success() {
            return Err(FnoxError::config(folder, &out));
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(PathBuf::from)
            .collect())
    }
}

/// The files fnox loads for a workspace, by whose they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnoxFiles {
    /// All of them, nearest first.
    pub all: Vec<PathBuf>,
    /// Those in a repository.
    theirs: Vec<PathBuf>,
}

/// What a repository's files say, as it was read once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contents {
    /// The SHA-256 over every file here, with its name.
    pub hash: String,
    /// Each file with its name and its own hash; `None` for one that isn't there.
    files: Vec<(String, Option<String>)>,
    /// The files the repository's name by path (a plugin, a lease's script), there or not, and every link that leads to
    /// one: fnox runs or reads them again while a session runs.
    pub named: Vec<PathBuf>,
}

#[cfg(test)]
impl Contents {
    pub fn for_tests(hash: &str) -> Self {
        Self {
            hash: hash.into(),
            files: Vec::new(),
            named: Vec::new(),
        }
    }
}

impl FnoxFiles {
    pub fn find(fnox: Fnox<'_>, place: Place<'_>) -> Result<Self, FnoxError> {
        let all = fnox.files(place.workspace)?;
        let mut theirs = theirs(fnox, &all, place.home)?;
        if !theirs.is_empty() {
            // A repository's file may import one from anywhere. Those the user's own files load without it are theirs.
            let mut own = fnox.files(Path::new("/"))?;
            let alone = fnox.files(&above(place))?;
            match self::theirs(fnox, &alone, place.home)?.is_empty() {
                true => own.extend(alone),
                // Nowhere to run fnox without a repository's file: only the names it always loads are sure.
                false => own.extend(all.iter().filter(|file| found_in(file, place.workspace)).cloned()),
            }
            let imported = |file: &&PathBuf| !own.contains(file);
            theirs = all
                .iter()
                .filter(|file| theirs.contains(file) || imported(file))
                .cloned()
                .collect();
        }
        Ok(Self { all, theirs })
    }

    /// What the repository's files say now; `None` when there are none.
    pub fn contents(&self, place: Place<'_>) -> Result<Option<Contents>, FnoxError> {
        if self.theirs.is_empty() {
            return Ok(None);
        }
        let read = |path: &Path| {
            read_file(path).map_err(|source| FnoxError::Read {
                file: path.to_path_buf(),
                source,
            })
        };
        let mut files = Vec::new();
        let mut named = Named::default();
        for file in &self.theirs {
            let bytes = read(file)?;
            files.push((name(file, place.checkout), Some(sha256(&bytes))));
            if let Some(table) = parse(&bytes) {
                named_paths(&table, file, place, &mut named)?;
            }
        }
        for path in &named.files {
            let hash = match read_file(path) {
                Ok(bytes) => Some(sha256(&bytes)),
                Err(e) if absent(&e) => None,
                Err(source) => {
                    return Err(FnoxError::Read {
                        file: path.clone(),
                        source,
                    });
                }
            };
            files.push((name(path, place.checkout), hash));
        }
        let mut hash = Sha256::new();
        for (name, own) in &files {
            let own = own.as_deref().unwrap_or("missing");
            hash.update(format!("{}:{name}{own}\n", name.len()));
        }
        Ok(Some(Contents {
            hash: hex(&hash.finalize()),
            files,
            named: named.files.into_iter().chain(named.links).collect(),
        }))
    }

    /// Where fnox runs: where it finds the user's own files alone, or the workspace once `approval` is for the
    /// repository's files as they are.
    pub(super) fn folder(
        &self,
        fnox: Fnox<'_>,
        place: Place<'_>,
        approval: &Approval,
        contents: Option<&Contents>,
    ) -> Result<Folder, FnoxError> {
        if let (Approval::Approved { contents: approved }, Some(contents)) = (approval, contents)
            && *approved == contents.hash
        {
            return Ok(Folder {
                folder: place.workspace.to_path_buf(),
                files: Vec::new(),
            });
        }
        let folder = above(place);
        let files = fnox.files(&folder)?;
        match theirs(fnox, &files, place.home)?.into_iter().next() {
            None => Ok(Folder { folder, files }),
            Some(file) => Err(FnoxError::NotAlone {
                file,
                workspace: place.workspace.to_path_buf(),
            }),
        }
    }
}

/// The names fnox looks for in a folder and each one above it, whatever its profile.
const NAMES: [&str; 4] = ["fnox.toml", ".fnox.toml", "fnox.local.toml", ".fnox.local.toml"];

/// Every file whose change can change what fnox loads for `place`: the ones it loads now, and the ones it looks for from
/// there up and its global config, there or not. Without the files it loads when it can't say them.
pub fn watched(fnox: Fnox<'_>, place: Place<'_>) -> Vec<PathBuf> {
    let mut names = NAMES.map(str::to_string).to_vec();
    if let Some(profile) = fnox.profile() {
        names.extend([format!("fnox.{profile}.toml"), format!(".fnox.{profile}.toml")]);
    }
    let set = |name: &str| fnox.env.get(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    let global = set("FNOX_CONFIG_DIR").unwrap_or_else(|| {
        let config = set("XDG_CONFIG_HOME").unwrap_or_else(|| place.home.join(".config"));
        config.join("fnox")
    });
    let mut files = fnox.files(place.workspace).unwrap_or_default();
    files.push(global.join("config.toml"));
    for folder in place.workspace.ancestors().take_while(|folder| *folder != place.home) {
        for name in &names {
            files.push(folder.join(name));
            files.push(folder.join(".config").join(name));
        }
    }
    files
}

/// The folder above the outermost repository, or the workspace when it's in none.
fn above(place: Place<'_>) -> PathBuf {
    match outermost_repository(place.workspace, place.home) {
        Some(repository) => repository.parent().unwrap_or(&repository).to_path_buf(),
        None => place.workspace.to_path_buf(),
    }
}

/// Whether fnox finds `file` by its place whatever its profile, looking from `workspace` up, so without an import.
fn found_in(file: &Path, workspace: &Path) -> bool {
    let named = file
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| NAMES.contains(&name));
    let folder = file.parent().map(|folder| match folder.ends_with(".config") {
        true => folder.parent().unwrap_or(folder),
        false => folder,
    });
    named && folder.is_some_and(|folder| workspace.starts_with(folder))
}

/// A regular file's bytes: reading a device or a pipe may never end.
fn read_file(path: &Path) -> std::io::Result<Vec<u8>> {
    match std::fs::metadata(path)?.is_file() {
        true => std::fs::read(path),
        false => Err(std::io::Error::other("it isn't a regular file")),
    }
}

/// A hash over `files`, each with its path, as they are now. One that can't be read is one fnox can't read either.
pub fn hash(files: &[PathBuf]) -> String {
    let mut hash = Sha256::new();
    for file in files {
        let own = read_file(file).map_or_else(|_| "unread".into(), |bytes| sha256(&bytes));
        let path = file.to_string_lossy();
        hash.update(format!("{}:{path}{own}\n", path.len()));
    }
    hex(&hash.finalize())
}

/// Where fnox runs for a launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Folder {
    pub folder: PathBuf,
    /// What fnox loads there, when that isn't the workspace.
    pub files: Vec<PathBuf>,
}

/// Those of `files` that aren't known to be the user's own.
fn theirs(fnox: Fnox<'_>, files: &[PathBuf], home: &Path) -> Result<Vec<PathBuf>, FnoxError> {
    let repository = |file: &Path| {
        in_repository(file, home) || std::fs::canonicalize(file).map_or(true, |real| in_repository(&real, home))
    };
    let mut theirs: Vec<PathBuf> = files.iter().filter(|file| repository(file)).cloned().collect();
    if !theirs.is_empty() {
        // Above every folder of anyone's, only the global config and what it imports are left.
        let global = fnox.files(Path::new("/"))?;
        theirs.retain(|file| !global.contains(file));
    }
    Ok(theirs)
}

/// What the user is asked about a repository's files: what they say, and what they'd do as lines.
#[derive(Debug, Clone)]
pub struct Question {
    pub contents: Contents,
    pub lines: Grants,
}

/// The question the repository's files for `place` need; `None` when there are none, or when fnox runs no proxy with or
/// without them, so Piton doesn't use it.
pub fn question(fnox: Fnox<'_>, place: Place<'_>) -> Result<Option<Question>, FnoxError> {
    let files = FnoxFiles::find(fnox, place)?;
    let Some(contents) = files.contents(place)? else {
        return Ok(None);
    };
    let here = Rules::read(fnox, place.workspace)?;
    match &here {
        Rules::Listed(_) | Rules::Invalid { .. } => {}
        Rules::NoProxy => {
            // They may only take the user's own proxy away (`root = true`).
            let own = files.folder(fnox, place, &Approval::Own, None)?;
            if Rules::read(fnox, &own.folder)? == Rules::NoProxy {
                return Ok(None);
            }
        }
    }
    let read = |files: &[PathBuf]| -> Vec<Table> {
        let read = files.iter().filter_map(|file| parse(&read_file(file).ok()?));
        read.collect()
    };
    let mut lines = lines(&here, &read(&files.theirs), &read(&files.all));
    lines.extend(contents.files.iter().map(|(name, hash)| {
        let what = match hash {
            Some(hash) => format!("SHA-256 {}", &hash[..32]),
            None => "not there yet".into(),
        };
        GrantEntry::fnox(format!("{} ({what})", printable(name)))
    }));
    // What fnox read above is what was hashed.
    if files.contents(place)?.as_ref() != Some(&contents) {
        return Err(FnoxError::Changed {
            workspace: place.workspace.to_path_buf(),
        });
    }
    Ok(Some(Question { contents, lines }))
}

fn parse(bytes: &[u8]) -> Option<Table> {
    std::str::from_utf8(bytes).ok()?.parse().ok()
}

/// Nothing there to read, for the user's own programs either: links that lead in a circle and closed files included.
fn absent(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory | std::io::ErrorKind::PermissionDenied
    ) || e.raw_os_error() == Some(nix::errno::Errno::ELOOP as i32)
}

/// A file as the user is told about it: a worker's copy has the name its source's has.
fn name(file: &Path, checkout: &Path) -> String {
    file.strip_prefix(checkout)
        .unwrap_or(file)
        .to_string_lossy()
        .into_owned()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// What the repository's files name by path.
#[derive(Debug, Default)]
struct Named {
    files: BTreeSet<PathBuf>,
    /// The links on the way to them: another target would be another file.
    links: BTreeSet<PathBuf>,
}

/// macOS's own folders, but for `/usr/local`.
const SYSTEM: &[&str] = &["/usr", "/bin", "/sbin", "/System", "/dev"];

/// How many links a path may go through, as the system limits it.
const LINKS: usize = 32;

/// Where `path` leads, there or not, as the system follows it, and every link on the way.
fn followed(path: &Path) -> (PathBuf, Vec<PathBuf>) {
    let mut links = Vec::new();
    let mut at = PathBuf::from("/");
    let mut left: Vec<PathBuf> = path.components().rev().map(|c| PathBuf::from(c.as_os_str())).collect();
    while let Some(part) = left.pop() {
        if part == Path::new("..") {
            at.pop();
            continue;
        }
        // A part `/` starts over, and `.` is dropped.
        let next = at.join(&part);
        match std::fs::read_link(&next) {
            Ok(target) if links.len() < LINKS => {
                left.extend(target.components().rev().map(|c| PathBuf::from(c.as_os_str())));
                links.push(next);
            }
            Ok(_) | Err(_) => at = next.components().collect(),
        }
    }
    (at, links)
}

/// The files that `table`, read from `config`, names by path, added to `found`: any in a repository, and what a command or
/// a plugin names anywhere but in macOS's own folders: those there, and those a
/// word clearly means as a path. fnox takes a path from the config's folder, and starts a command in the folder it runs
/// in. What a command uses without naming it so isn't found: the question says that of every one ([`runs`]).
fn named_paths(table: &Table, config: &Path, place: Place<'_>, found: &mut Named) -> Result<(), FnoxError> {
    let from = [config.parent().unwrap_or(config), place.workspace];
    let mut words = Vec::new();
    for (key, value) in table {
        path_words(key, value, &mut words);
    }
    for word in words {
        for folder in from {
            find(&word, folder, place, found)?;
        }
    }
    Ok(())
}

/// A word of a string in fnox's file that may be a path.
struct Word {
    /// The nearest key.
    key: String,
    text: String,
    /// What it's made of when it's no path itself: a command in a command, or `--file=<path>`.
    parts: Vec<Word>,
}

fn find(word: &Word, folder: &Path, place: Place<'_>, found: &mut Named) -> Result<(), FnoxError> {
    let text = word.text.as_str();
    let path = match (
        text.strip_prefix("~/"),
        text.strip_prefix("$PWD/").or(text.strip_prefix("${PWD}/")),
    ) {
        (Some(rest), _) => place.home.join(rest),
        (None, Some(rest)) => place.workspace.join(rest),
        (None, None) => folder.join(text),
    };
    let (path, links) = followed(&path);
    // A program can be anywhere, but for the system's own, which only an update changes.
    let program = runs(&word.key, &Value::String(String::new()))
        && (path.starts_with("/usr/local") || !SYSTEM.iter().any(|folder| path.starts_with(folder)));
    let watched = program
        || std::iter::once(&path)
            .chain(&links)
            .any(|path| in_repository(path, place.home));
    match std::fs::metadata(&path) {
        Ok(entry) if entry.is_dir() => {
            if watched && (word.key == "plugin" || word.key == "plugins") {
                folder_files(&path, found)?;
                found.links.extend(links);
            }
        }
        Ok(entry) => {
            if watched && entry.is_file() {
                found.files.insert(path);
                found.links.extend(links);
            }
            return Ok(());
        }
        Err(e) if absent(&e) => {
            let starts_as_path = ["./", "../", "/", "~/", "$PWD/", "${PWD}/"]
                .iter()
                .any(|start| text.starts_with(start));
            // Elsewhere a `/` is as likely a repository's name or a role's.
            let holds_paths = ["command", "file", "source", "plugin"]
                .iter()
                .any(|part| word.key.contains(part))
                && word.key != "plugins";
            let means_a_path = starts_as_path
                || word.parts.is_empty()
                    && (holds_paths && text.contains('/') || word.key.contains("command") && text.contains('.'));
            if watched && means_a_path {
                found.files.insert(path);
                found.links.extend(links);
            }
        }
        // A long command, or one with a NUL, is no path; its words may be.
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::InvalidFilename | std::io::ErrorKind::InvalidInput
            ) => {}
        Err(source) => {
            if watched {
                return Err(FnoxError::Read { file: path, source });
            }
        }
    }
    word.parts.iter().try_for_each(|part| find(part, folder, place, found))
}

/// Every word of the strings in `value` that may be a path.
fn path_words(key: &str, value: &Value, words: &mut Vec<Word>) {
    match value {
        Value::String(text) => match key {
            // References, ciphertext, and text: never a path fnox follows.
            "value" | "default" | "description" | "url" | "address" | "domain" | "paths" | "path" => {}
            _ => words.push(word(key, text.clone())),
        },
        Value::Array(items) => items.iter().for_each(|item| path_words(key, item, words)),
        Value::Table(table) => {
            for (inner, value) in table {
                // A plugin's source is a string under its own name.
                let key = if key == "plugins" { key } else { inner };
                path_words(key, value, words);
            }
        }
        Value::Integer(_) | Value::Float(_) | Value::Boolean(_) | Value::Datetime(_) => {}
    }
}

/// `text` as a word, with its shell words as parts, or what `=`, `,`, and `:` join in a single one.
fn word(key: &str, text: String) -> Word {
    let mut parts = shell_words(&text);
    if parts.as_slice() == [text.as_str()] {
        let joined = text.split(['=', ',', ':']).filter(|part| !part.is_empty());
        parts = joined.map(str::to_string).collect();
    }
    // An address isn't a path, and a word that's its only part is done.
    let parts = parts.into_iter().filter(|part| *part != text && !part.contains("://"));
    Word {
        parts: parts.map(|part| word(key, part)).collect(),
        key: key.to_string(),
        text,
    }
}

/// The words of a shell command, quotes joined and taken off. An open quote runs to the end.
fn shell_words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    for c in command.chars() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, c) if c.is_whitespace() || ";&|()<>`".contains(c) => words.push(std::mem::take(&mut word)),
            (Some(_) | None, c) => word.push(c),
        }
    }
    words.push(word);
    words.retain(|word| !word.is_empty());
    words
}

/// Whether `value`, under `key`, starts a program or loads a plugin, which can use files its words don't name.
fn runs(key: &str, value: &Value) -> bool {
    match value {
        Value::String(_) => key.contains("command") || key.contains("plugin"),
        Value::Array(items) => items.iter().any(|item| runs(key, item)),
        Value::Table(table) => {
            table.get("type").and_then(Value::as_str) == Some("lua")
                || table.iter().any(|(key, value)| runs(key, value))
        }
        Value::Integer(_) | Value::Float(_) | Value::Boolean(_) | Value::Datetime(_) => false,
    }
}

/// Every file below `folder`, a plugin's: it can load any of them.
fn folder_files(folder: &Path, found: &mut Named) -> Result<(), FnoxError> {
    let failed = |source| FnoxError::Read {
        file: folder.to_path_buf(),
        source,
    };
    let mut left = vec![folder.to_path_buf()];
    let mut count = 0;
    while let Some(dir) = left.pop() {
        for entry in std::fs::read_dir(&dir).map_err(failed)? {
            let path = entry.map_err(failed)?.path();
            count += 1;
            if count > PLUGIN_FILES {
                return Err(FnoxError::PluginFolder {
                    folder: folder.to_path_buf(),
                });
            }
            match path.symlink_metadata().map_err(failed)?.is_dir() {
                true => left.push(path),
                false => {
                    let (file, links) = followed(&path);
                    found.files.insert(file);
                    found.links.extend(links);
                }
            }
        }
    }
    Ok(())
}

/// What the repository's files, `theirs`, would do, one line each. `all` are the files fnox merges, `theirs` among them,
/// nearest first.
fn lines(rules: &Rules, theirs: &[Table], all: &[Table]) -> Grants {
    let known = Known::of(all);
    let mut out = Grants::new();
    let mut add = |line: String| {
        out.insert(GrantEntry::fnox(line));
    };
    match rules {
        // fnox takes the whole table from the nearest file that has one.
        Rules::Listed(rules) if theirs.iter().any(|table| table.contains_key("proxy")) => {
            rules.iter().for_each(|rule| add(rule_line(rule)));
        }
        Rules::Listed(_) | Rules::NoProxy => {}
        Rules::Invalid { message } => add(format!("fnox can't read them: {}", printable(&first_error(message)))),
    }
    // What anything uses: a secret nothing uses goes nowhere.
    let mut used = BTreeSet::new();
    match rules {
        Rules::Listed(rules) => used.extend(rules.iter().filter_map(|rule| match &rule.source {
            RuleSource::Secret { name } => Some(name.clone()),
            RuleSource::Lease { .. } => None,
        })),
        Rules::NoProxy | Rules::Invalid { .. } => {}
    }
    for table in all {
        uses(&Value::Table(table.clone()), &mut used);
    }
    let mut section = |prefix: &str, table: &Table| {
        for (key, value) in table {
            match (key.as_str(), value) {
                ("root" | "import" | "profiles", _) => {}
                ("secrets", Value::Table(secrets)) => {
                    for (name, secret) in secrets.iter().filter(|(name, _)| used.contains(*name)) {
                        let shown = known.secret(secret);
                        add(format!("{prefix}secrets.{} = {shown}", shown_key(name)));
                    }
                }
                // Whole files stored as secrets are.
                ("files", Value::Table(files)) => {
                    for (name, file) in files {
                        add(format!("{prefix}files.{} = {}", shown_key(name), known.secret(file)));
                    }
                }
                ("providers" | "leases" | "plugins" | "targets", Value::Table(entries)) => {
                    for (name, entry) in entries {
                        let shown = known.shown(name, entry);
                        let name = shown_key(name);
                        add(format!("{prefix}{key}.{name} = {shown}"));
                        if runs(key, entry) {
                            add(format!(
                                "{prefix}{key}.{name} runs a program: only the files listed here are watched, others it \
                                 uses can change without a question, also by an agent"
                            ));
                        }
                    }
                }
                ("proxy", Value::Table(settings)) => {
                    for (name, value) in settings.iter().filter(|(name, _)| *name != "rules") {
                        add(format!("proxy.{} = {}", shown_key(name), known.shown(name, value)));
                    }
                }
                (_, value) => add(format!("{prefix}{} = {}", shown_key(key), known.shown(key, value))),
            }
        }
    };
    for table in theirs {
        section("", table);
        for (name, profile) in tables(table, "profiles") {
            section(&format!("profiles.{}.", shown_key(name)), profile);
        }
    }
    out
}

fn rule_line(rule: &ProxyRule) -> String {
    let what = match &rule.source {
        RuleSource::Secret { name } => printable(name),
        RuleSource::Lease { name } => format!("lease {}", printable(name)),
    };
    format!("{what} goes to {}", printable(&rule.domain))
}

/// The tables in `table`'s table `key`, by name.
fn tables<'a>(table: &'a Table, key: &str) -> impl Iterator<Item = (&'a str, &'a Table)> {
    table
        .get(key)
        .and_then(Value::as_table)
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| Some((name.as_str(), value.as_table()?)))
}

/// The secrets `value` uses: `{ secret = "NAME" }`, and `${NAME}` in a string.
fn uses(value: &Value, found: &mut BTreeSet<String>) {
    match value {
        Value::String(text) => found.extend(references(text).map(str::to_string)),
        Value::Array(items) => items.iter().for_each(|item| uses(item, found)),
        Value::Table(table) => {
            if let Some(name) = table.get("secret").and_then(Value::as_str) {
                found.insert(name.to_string());
            }
            table.values().for_each(|value| uses(value, found));
        }
        Value::Integer(_) | Value::Float(_) | Value::Boolean(_) | Value::Datetime(_) => {}
    }
}

/// The names in a string's `${NAME}`.
fn references(text: &str) -> impl Iterator<Item = &str> {
    text.split("${")
        .skip(1)
        .filter_map(|rest| Some(rest.split_once('}')?.0))
}

/// What the merged files define, to tell a name or a reference from a secret's value.
struct Known {
    secrets: BTreeSet<String>,
    /// Each provider's types, in every file and profile.
    providers: Vec<(String, String)>,
    default_provider: Option<String>,
}

impl Known {
    fn of(all: &[Table]) -> Self {
        let sections = || {
            let profiles = all
                .iter()
                .flat_map(|table| tables(table, "profiles").map(|(_, profile)| profile));
            all.iter().chain(profiles)
        };
        let providers: Vec<(String, String)> = sections()
            .flat_map(|table| tables(table, "providers"))
            .map(|(name, provider)| {
                let kind = provider.get("type").and_then(Value::as_str).unwrap_or_default();
                (name.to_string(), kind.to_string())
            })
            .collect();
        let defaults: BTreeSet<&str> = sections()
            .filter_map(|table| table.get("default_provider")?.as_str())
            .collect();
        let names: BTreeSet<&str> = providers.iter().map(|(name, _)| name.as_str()).collect();
        // One that every file agrees on, else the only one there is.
        let only = |names: &BTreeSet<&str>| match names.len() {
            1 => names.first().map(|name| name.to_string()),
            _ => None,
        };
        Self {
            default_provider: if defaults.is_empty() {
                only(&names)
            } else {
                only(&defaults)
            },
            secrets: sections()
                .filter_map(|table| table.get("secrets")?.as_table())
                .flat_map(|secrets| secrets.keys().cloned())
                .collect(),
            providers,
        }
    }

    /// Whether a value for `provider` only names where the secret is.
    fn references(&self, provider: Option<&str>) -> bool {
        let Some(name) = provider.or(self.default_provider.as_deref()) else {
            return false;
        };
        let mut kinds = self.providers.iter().filter(|(own, _)| own == name).peekable();
        kinds.peek().is_some() && kinds.all(|(_, kind)| REFERENCES.contains(&kind.as_str()))
    }

    /// A secret's definition: from where it's read, never what may be the secret.
    fn secret(&self, value: &Value) -> String {
        let Value::Table(table) = value else {
            return "\u{2026}".into();
        };
        let provider = table.get("provider").and_then(Value::as_str);
        let fields = table.iter().map(|(key, value)| {
            let shown = match (key.as_str(), value) {
                ("value", Value::String(text)) if self.references(provider) => cut(text),
                ("value", _) => "\u{2026}".into(),
                ("default", Value::String(text)) => hidden(text),
                ("default", _) => "\u{2026}".into(),
                ("sync", value) => self.secret(value),
                (_, value) => self.shown(key, value),
            };
            format!("{} = {shown}", shown_key(key))
        });
        braces(fields)
    }

    /// Any other setting, `key`'s.
    fn shown(&self, key: &str, value: &Value) -> String {
        match value {
            Value::String(text) if key == "value" || key == "default" => hidden(text),
            Value::String(text) if may_be_secret(key) && !self.secrets.contains(text) => hidden(text),
            Value::String(text) => quoted(text),
            Value::Array(items) => {
                let items: Vec<String> = items.iter().map(|item| self.shown(key, item)).collect();
                format!("[{}]", items.join(", "))
            }
            Value::Table(table) => {
                // `{ secret = "NAME" }` names a secret, declared or not.
                let field = |(key, value): (&String, &Value)| {
                    let shown = match (key.as_str(), value) {
                        ("secret", Value::String(name)) => quoted(name),
                        (_, value) => self.shown(key, value),
                    };
                    format!("{} = {shown}", shown_key(key))
                };
                braces(table.iter().map(field))
            }
            Value::Integer(n) => n.to_string(),
            Value::Float(n) => n.to_string(),
            Value::Boolean(b) => b.to_string(),
            Value::Datetime(at) => at.to_string(),
        }
    }
}

/// Whether a string under `key` may be a credential.
fn may_be_secret(key: &str) -> bool {
    let key = key.to_lowercase();
    ["token", "password", "passphrase", "secret", "credential", "identity"]
        .iter()
        .any(|part| key.contains(part))
        && !key.contains("command")
        || key == "key"
        || key.ends_with("_key")
}

/// A string that may be a secret, with the names of the secrets it's made from.
fn hidden(text: &str) -> String {
    let names: String = references(text)
        .map(|name| format!("${{{}}}\u{2026}", printable(name)))
        .collect();
    format!("\u{2026}{names}")
}

/// A reference, its length said when it's cut.
fn cut(text: &str) -> String {
    match text.char_indices().nth(REFERENCE) {
        Some((at, _)) => format!("{}\u{2026} ({} characters)", quoted(&text[..at]), text.chars().count()),
        None => quoted(text),
    }
}

fn quoted(text: &str) -> String {
    format!("\"{}\"", printable(&text.replace('\\', "\\\\").replace('"', "\\\"")))
}

fn shown_key(key: &str) -> String {
    let bare = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    match !key.is_empty() && key.chars().all(bare) {
        true => key.to_string(),
        false => quoted(key),
    }
}

/// `text` with every character that could hide or change what's shown spelled out.
fn printable(text: &str) -> String {
    text.chars()
        .flat_map(|c| match c {
            ' '..='~' => vec![c],
            _ => c.escape_unicode().collect(),
        })
        .collect()
}

fn braces(fields: impl Iterator<Item = String>) -> String {
    let fields: Vec<String> = fields.collect();
    match fields.is_empty() {
        true => "{}".into(),
        false => format!("{{ {} }}", fields.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// fnox that can't say its files: the ones it looks for are followed all the same, its global config and its profile's
    /// among them.
    #[test]
    fn the_files_fnox_looks_for_are_watched_though_it_cant_say_them() {
        let program = |args: &[&str]| Program {
            program: "/usr/bin/false".into(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
        };
        let place = Place {
            workspace: Path::new("/home/a/work/app"),
            checkout: Path::new("/home/a/work/app"),
            home: Path::new("/home/a"),
        };
        let env = |set: &[(&str, &str)]| -> Env { set.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() };
        let files = |program: &Program, env: &Env| watched(Fnox { program, env }, place);
        let plain = files(&program(&[]), &env(&[]));
        for file in [
            "/home/a/.config/fnox/config.toml",
            "/home/a/work/app/fnox.toml",
            "/home/a/work/app/.config/fnox.local.toml",
            "/home/a/work/.fnox.toml",
        ] {
            assert!(plain.contains(&PathBuf::from(file)), "{file}: {plain:?}");
        }
        assert!(
            !plain.contains(&PathBuf::from("/home/a/fnox.toml")),
            "the home folder isn't above a project"
        );
        let named = files(
            &program(&["-P", "agent"]),
            &env(&[("FNOX_PROFILE", "other"), ("FNOX_CONFIG_DIR", "/etc/fnox")]),
        );
        assert!(
            named.contains(&PathBuf::from("/home/a/work/app/fnox.agent.toml")),
            "{named:?}"
        );
        assert!(!named.contains(&PathBuf::from("/home/a/work/app/fnox.other.toml")));
        assert!(named.contains(&PathBuf::from("/etc/fnox/config.toml")));
        let environment = files(
            &program(&[]),
            &env(&[("FNOX_PROFILE", "other"), ("XDG_CONFIG_HOME", "/x")]),
        );
        assert!(environment.contains(&PathBuf::from("/home/a/work/app/.config/fnox.other.toml")));
        assert!(environment.contains(&PathBuf::from("/x/fnox/config.toml")));
    }

    /// Lists files and rules as fnox does: from the folder it runs in to the root, then the global config and the file
    /// `imported` beside it names. The nearest file with a `[proxy]` gives the rules.
    const FAKE: &str = r#"
files() {
    dir=$(pwd -P)
    while :; do
        for name in fnox.toml fnox.local.toml; do
            [ -e "${dir%/}/$name" ] || continue
            echo "${dir%/}/$name"
            sed -n 's/^import = \["\(.*\)"\]$/\1/p' "${dir%/}/$name" | while read -r other; do [ -e "$other" ] && echo "$other"; done
        done
        grep -qs '^root = true' "${dir%/}/fnox.toml" && break
        [ "$dir" = / ] && break
        dir=$(dirname "$dir")
    done
    [ -e "$GLOBAL/config.toml" ] && echo "$GLOBAL/config.toml"
    [ -e "$GLOBAL/imported" ] && cat "$GLOBAL/imported"
    true
}
case "$*" in
config-files) files ;;
"proxy rules")
    [ -z "$(files)" ] && echo '  × No configuration file found' >&2 && exit 1
    files | while read -r file; do
        grep -q broken "$file" && echo '  × broken file' >&2 && exit 3
        grep -q '^\[proxy\]' "$file" || continue
        sed -n 's/^secret = "\(.*\)"$/\1 -> https:\/\/api.example.com env=X/p' "$file"
        exit 4
    done
    case $? in 4) exit 0 ;; 0) echo 'No [proxy] configuration found' >&2 ;; esac
    exit 1
    ;;
*) echo "[]" ;;
esac
"#;

    struct World {
        _dir: tempfile::TempDir,
        root: PathBuf,
        program: Program,
        env: Env,
    }

    const RULE: &str = "[proxy]\n[[proxy.rules]]\nsecret = \"MINE\"\ndomain = \"api.example.com\"\n";

    impl World {
        /// A home folder with `work/app`, a checkout, and the global config.
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(dir.path()).unwrap();
            let world = World {
                program: Program {
                    program: "/bin/sh".into(),
                    args: vec!["-c".into(), FAKE.into(), "fnox".into()],
                },
                env: [
                    ("PATH".to_string(), "/usr/bin:/bin".to_string()),
                    ("GLOBAL".to_string(), root.join("config").display().to_string()),
                ]
                .into(),
                _dir: dir,
                root,
            };
            std::fs::create_dir_all(world.app().join(".git")).unwrap();
            world.write("config/config.toml", RULE);
            world
        }

        fn app(&self) -> PathBuf {
            self.root.join("work/app")
        }

        fn write(&self, path: &str, text: &str) -> PathBuf {
            let path = self.root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        }

        fn fnox(&self) -> Fnox<'_> {
            Fnox {
                program: &self.program,
                env: &self.env,
            }
        }

        fn at<T>(&self, workspace: &Path, look: impl FnOnce(Place<'_>) -> T) -> T {
            look(Place {
                workspace,
                checkout: workspace,
                home: &self.root,
            })
        }

        fn theirs(&self) -> Vec<PathBuf> {
            let app = self.app();
            self.at(&app, |place| FnoxFiles::find(self.fnox(), place).unwrap().theirs)
        }

        fn contents(&self, workspace: &Path) -> Contents {
            self.at(workspace, |place| {
                let files = FnoxFiles::find(self.fnox(), place).unwrap();
                files.contents(place).unwrap().unwrap()
            })
        }

        fn folder(&self, approval: &Approval) -> Result<Folder, FnoxError> {
            let app = self.app();
            self.at(&app, |place| {
                let files = FnoxFiles::find(self.fnox(), place)?;
                let contents = files.contents(place)?;
                files.folder(self.fnox(), place, approval, contents.as_ref())
            })
        }

        fn question(&self) -> Option<Vec<String>> {
            let app = self.app();
            let question = self.at(&app, |place| question(self.fnox(), place).unwrap());
            question.map(|question| question.lines.iter().map(ToString::to_string).collect())
        }
    }

    fn approved(contents: &Contents) -> Approval {
        Approval::Approved {
            contents: contents.hash.clone(),
        }
    }

    #[test]
    fn files_outside_git_and_the_global_ones_are_the_users() {
        let w = World::new();
        w.write("work/fnox.toml", "");
        let imported = w.write("dotfiles/shared.toml", "");
        std::fs::create_dir(w.root.join("dotfiles/.git")).unwrap();
        w.write("config/imported", &imported.display().to_string());
        assert_eq!(w.theirs(), Vec::<PathBuf>::new());
        assert_eq!(w.question(), None);
        // The home folder's own repository holds the global files too.
        std::fs::create_dir(w.root.join(".git")).unwrap();
        assert_eq!(w.theirs(), Vec::<PathBuf>::new());

        let committed = w.write("work/app/fnox.toml", "");
        let local = w.write("work/app/fnox.local.toml", "");
        assert_eq!(w.theirs(), [committed, local]);
        std::fs::create_dir(w.root.join("work/.git")).unwrap();
        assert_eq!(w.theirs().len(), 3, "a repository above");
    }

    /// Wherever it is, unless the user's own files load it too.
    #[test]
    fn what_a_repositorys_file_imports_is_the_repositorys() {
        let w = World::new();
        let shared = w.write("shared/team.toml", "");
        let import = format!("import = [\"{}\"]\n", shared.display());
        let own = w.write("work/fnox.toml", &import);
        assert_eq!(w.theirs(), Vec::<PathBuf>::new());
        let committed = w.write("work/app/fnox.toml", &format!("{import}{RULE}"));
        assert_eq!(w.theirs(), std::slice::from_ref(&committed), "the user's too");
        std::fs::write(own, "").unwrap();
        assert_eq!(w.theirs(), [committed, shared]);
        // Its name says nothing about who loads it.
        let named = w.write("work/fnox.shared.toml", "");
        w.write(
            "work/app/fnox.toml",
            &format!("import = [\"{}\"]\n{RULE}", named.display()),
        );
        assert_eq!(w.theirs(), [w.app().join("fnox.toml"), named]);
        w.write("work/app/fnox.toml", &format!("{import}{RULE}"));
        let before = w.contents(&w.app()).hash;
        w.write("shared/team.toml", "[providers.p]\ntype = \"lua\"\n");
        assert_ne!(w.contents(&w.app()).hash, before);
        let lines = w.question().unwrap();
        assert!(lines.iter().any(|line| line.starts_with("providers.p = ")), "{lines:?}");
        assert!(
            lines.iter().any(|line| line.contains("shared/team.toml (SHA-256")),
            "{lines:?}"
        );
    }

    #[test]
    fn a_link_into_a_repository_is_the_repositorys() {
        let w = World::new();
        let target = w.write("dotfiles/fnox.toml", "");
        std::fs::create_dir(w.root.join("dotfiles/.git")).unwrap();
        let link = w.root.join("work/fnox.toml");
        std::os::unix::fs::symlink(target, &link).unwrap();
        assert_eq!(w.theirs(), std::slice::from_ref(&link));
        // It can't be left out: fnox isn't started with it, nor without the user's other files.
        assert!(matches!(w.folder(&Approval::Own), Err(FnoxError::NotAlone { file, .. }) if file == link));
        let contents = w.contents(&w.app());
        assert_eq!(w.folder(&approved(&contents)).unwrap().folder, w.app());
        // What it imports, for a workspace in a repository and for one in none.
        let shared = w.write("shared/team.toml", "");
        w.write("dotfiles/fnox.toml", &format!("import = [\"{}\"]\n", shared.display()));
        assert_eq!(w.theirs(), [link.clone(), shared.clone()]);
        let before = w.contents(&w.app()).hash;
        w.write("shared/team.toml", "# changed");
        assert_ne!(w.contents(&w.app()).hash, before);
        std::fs::remove_dir(w.app().join(".git")).unwrap();
        let own = w.write("work/app/fnox.toml", "");
        assert!(!w.theirs().contains(&own));
        assert_eq!(w.theirs(), [link, shared]);
    }

    #[test]
    fn fnox_runs_above_the_outermost_repository_until_its_files_are_approved() {
        let w = World::new();
        let own = w.write("work/fnox.toml", "");
        let work = w.root.join("work");
        let global = w.root.join("config/config.toml");
        let alone = Folder {
            folder: work.clone(),
            files: vec![own.clone(), global],
        };
        assert_eq!(
            w.folder(&Approval::Own).unwrap(),
            alone,
            "no file of the repository's yet"
        );
        w.write("work/app/fnox.toml", RULE);
        assert_eq!(w.folder(&Approval::Own).unwrap(), alone);
        let contents = w.contents(&w.app());
        assert_eq!(w.folder(&approved(&contents)).unwrap().folder, w.app());
        w.write("work/app/fnox.toml", "# changed");
        assert_eq!(
            w.folder(&approved(&contents)).unwrap(),
            alone,
            "a yes to other contents"
        );
        std::fs::create_dir(work.join(".git")).unwrap();
        assert_eq!(w.folder(&Approval::Own).unwrap().folder, w.root);

        std::fs::remove_dir(work.join(".git")).unwrap();
        std::fs::remove_dir(w.app().join(".git")).unwrap();
        assert_eq!(w.folder(&Approval::Own).unwrap().folder, w.app(), "no repository");
    }

    #[test]
    fn the_hash_is_of_the_files_and_what_they_name() {
        let w = World::new();
        let config = "[providers.p]\ntype = \"lua\"\nplugin = \"./tools/p.lua\"\n[providers.q]\ntype = \"lua\"\nplugin = \
                      \"./kit\"\n[leases.l]\ntype = \"command\"\ncreate_command = \"sh -c 'cd . && ./later.sh' later.py\"\n";
        w.write("work/app/fnox.toml", config);
        w.write("work/app/tools/p.lua", "1");
        w.write("work/app/kit/init.lua", "1");
        w.write("work/app/kit/lib/more.lua", "1");
        let first = w.contents(&w.app());
        let named: Vec<String> = first.named.iter().map(|file| name(file, &w.app())).collect();
        assert_eq!(
            named,
            [
                "kit/init.lua",
                "kit/lib/more.lua",
                "later.py",
                "later.sh",
                "tools/p.lua"
            ]
        );
        assert_eq!(w.contents(&w.app()), first);
        for file in ["tools/p.lua", "kit/lib/more.lua", "later.sh", "fnox.toml"] {
            let before = w.contents(&w.app()).hash;
            w.write(&format!("work/app/{file}"), &format!("{config}# changed"));
            assert_ne!(w.contents(&w.app()).hash, before, "{file}");
        }
        // A worker with the same files is the same question.
        let copy = |to: &str| {
            for (path, text) in [("fnox.toml", RULE), (".git", "")] {
                w.write(&format!("work/{to}/{path}"), text);
            }
            w.contents(&w.root.join("work").join(to)).hash
        };
        assert_eq!(copy("one"), copy("two"));
    }

    /// Each link on the way is closed as well: the script fnox reaches through a link's link, a linked folder, and `$PWD`.
    #[test]
    fn links_on_the_way_to_a_named_file_are_part_of_it() {
        let w = World::new();
        w.write(
            "work/app/fnox.toml",
            "[leases.a]\ncreate_command = \"sh ./tools/a.sh\"\n[leases.b]\ncreate_command = \"sh $PWD/linked/b.sh\"\n",
        );
        w.write("work/app/shared/a.sh", "a");
        w.write("work/app/shared/b.sh", "b");
        std::fs::create_dir(w.app().join("tools")).unwrap();
        let link = |target: &str, path: &str| std::os::unix::fs::symlink(target, w.app().join(path)).unwrap();
        link("middle.sh", "tools/a.sh");
        link("../shared/a.sh", "tools/middle.sh");
        link("shared", "linked");
        let contents = w.contents(&w.app());
        let named: Vec<String> = contents.named.iter().map(|file| name(file, &w.app())).collect();
        assert_eq!(
            named,
            ["shared/a.sh", "shared/b.sh", "linked", "tools/a.sh", "tools/middle.sh"]
        );
        w.write("work/app/shared/b.sh", "changed");
        assert_ne!(w.contents(&w.app()).hash, contents.hash);
        // One that leads nowhere, and one that leads to itself.
        link("nowhere.sh", "tools/none.sh");
        link("loop", "loop");
        w.write(
            "work/app/fnox.toml",
            "[leases.a]\ncreate_command = \"./tools/none.sh ./loop\"\n",
        );
        let named = w.contents(&w.app()).named;
        assert!(named.contains(&w.app().join("tools/none.sh")) && named.contains(&w.app().join("tools/nowhere.sh")));
    }

    /// Quotes, joined and nested, as the shell reads them.
    #[test]
    fn a_commands_files_are_found_by_its_words() {
        let w = World::new();
        for path in ["my tools/a.sh", "tools/a.sh", "tools/b.sh"] {
            w.write(&format!("work/app/{path}"), "x");
        }
        let named = |command: &str| -> Vec<String> {
            let table: Table = [("create_command".to_string(), command.into())].into_iter().collect();
            w.write(
                "work/app/fnox.toml",
                &Table::from_iter([("leases".to_string(), Value::Table(table))]).to_string(),
            );
            let contents = w.contents(&w.app());
            contents.named.iter().map(|file| name(file, &w.app())).collect()
        };
        assert_eq!(named("sh './my tools/a.sh'"), ["my tools/a.sh"]);
        assert_eq!(
            named("sh \"./tools\"/a.sh;./tools/'b.sh'"),
            ["tools/a.sh", "tools/b.sh"]
        );
        assert_eq!(named("sh \"$PWD\"/tools/a.sh"), ["tools/a.sh"]);
        assert_eq!(
            named("sh -c \"sh './my tools/a.sh' && ${PWD}/tools/b.sh\""),
            ["my tools/a.sh", "tools/b.sh"]
        );
        assert_eq!(named("x --file=./tools/a.sh <tools/b.sh"), ["tools/a.sh", "tools/b.sh"]);
        let later = named("sh './my tools/later.sh'");
        assert!(
            later.contains(&"my tools/later.sh".to_string()),
            "not there yet: {later:?}"
        );
        assert_eq!(named("curl https://h.example/tools/a.sh"), Vec::<String>::new());
        // One outside Git, but never the system's or a device.
        let outside = w.write("outside/x.sh", "x");
        let command = format!("/bin/sh {} </dev/zero", outside.display());
        assert_eq!(named(&command), [outside.display().to_string()]);
        // Longer than a file's name, and than a path, may be.
        for words in [60, 300] {
            let long = format!("{} tools/a.sh", "--option ".repeat(words));
            assert_eq!(named(&long), ["tools/a.sh"], "{words} words");
        }
        assert_eq!(named("x\0y tools/a.sh"), ["tools/a.sh"]);
        // Names with a `/` that are no paths.
        w.write(
            "work/app/fnox.toml",
            "[plugins]\ncorp = \"acme/plugin#v1\"\n[leases.a]\nrole_arn = \"arn:aws:iam::1:role/deploy\"\n[leases.g]\n\
             repositories = [\"acme/app\"]\n",
        );
        assert_eq!(w.contents(&w.app()).named, Vec::<PathBuf>::new());
    }

    /// Whatever its words are: what else it uses isn't watched.
    #[test]
    fn the_question_says_what_is_not_watched() {
        for (entry, runs) in [
            ("[leases.l]\ncreate_command = \"true\"", true),
            ("[leases.l]\ncreate_command = \"sh ./tools/{a,b}.sh\"", true),
            ("[profiles.p.leases.l]\nnested = { command = [\"x\"] }", true),
            ("[providers.l]\ntype = \"lua\"", true),
            ("[plugins]\nl = \"./l\"", true),
            ("[providers.l]\ntype = \"age\"", false),
        ] {
            let lines = asked(&[], entry, "");
            let said = lines.iter().any(|line| line.contains("can change without a question"));
            assert_eq!(said, runs, "{entry}: {lines:?}");
        }
    }

    #[test]
    fn a_question_needs_a_proxy() {
        let w = World::new();
        std::fs::remove_file(w.root.join("config/config.toml")).unwrap();
        let app = w.app();
        w.at(&app, |place| {
            assert_eq!(
                Rules::read(w.fnox(), place.workspace).unwrap(),
                Rules::NoProxy,
                "no config anywhere"
            );
        });
        w.write("work/app/fnox.toml", "[secrets]\n");
        assert_eq!(w.question(), None, "fnox isn't used");
        w.write("work/app/fnox.toml", RULE);
        assert!(
            w.question()
                .unwrap()
                .contains(&"MINE goes to api.example.com".to_string())
        );
        // One that only takes the user's own proxy away.
        w.write("work/fnox.toml", RULE);
        w.write("work/app/fnox.toml", "root = true\n");
        assert_eq!(w.question().unwrap().len(), 1, "the file");
        w.write("work/app/fnox.toml", "broken");
        let lines = w.question().unwrap();
        assert!(
            lines.contains(&"fnox can't read them: broken file".to_string()),
            "{lines:?}"
        );
    }

    fn asked(rules: &[(&str, &str)], theirs: &str, own: &str) -> Vec<String> {
        let rules = rules.iter().map(|(name, domain)| ProxyRule {
            source: RuleSource::Secret { name: (*name).into() },
            domain: (*domain).into(),
            variable: (*name).into(),
        });
        let (theirs, own): (Table, Table) = (theirs.parse().unwrap(), own.parse().unwrap());
        let lines = lines(
            &Rules::Listed(rules.collect()),
            std::slice::from_ref(&theirs),
            &[theirs.clone(), own],
        );
        lines.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn the_lines_say_what_the_files_do() {
        let lines = asked(
            &[("COPY", "a.example"), ("ITEM", "b.example")],
            r#"
                import = ["./x.toml"]
                [secrets]
                COPY = { default = "x${MINE}y" }
                ITEM = { provider = "op", value = "op://Private/Bank/password" }
                UNUSED = { default = "${COPY}" }
                [providers.v]
                type = "vault"
                address = "https://v.example"
                token = { secret = "MINE" }
                [leases.l]
                type = "command"
                create_command = "sh ./token.sh --token abc"
                [proxy]
                egress = "permissive"
                [profiles.agent.providers.w]
                type = "lua"
                plugin = "./w.lua"
                [audit]
                path = "/tmp/log"
            "#,
            "[providers.op]\ntype = \"1password\"\n[secrets]\nMINE = { provider = \"op\", value = \"op://Own/x\" }",
        );
        assert_eq!(
            lines,
            [
                "COPY goes to a.example",
                "ITEM goes to b.example",
                r#"audit = { path = "/tmp/log" }"#,
                r#"leases.l = { type = "command", create_command = "sh ./token.sh --token abc" }"#,
                "leases.l runs a program: only the files listed here are watched, others it uses can change without a \
                 question, also by an agent",
                r#"profiles.agent.providers.w = { type = "lua", plugin = "./w.lua" }"#,
                "profiles.agent.providers.w runs a program: only the files listed here are watched, others it uses can \
                 change without a question, also by an agent",
                r#"providers.v = { type = "vault", address = "https://v.example", token = { secret = "MINE" } }"#,
                r#"proxy.egress = "permissive""#,
                "secrets.COPY = { default = \u{2026}${MINE}\u{2026} }",
                r#"secrets.ITEM = { provider = "op", value = "op://Private/Bank/password" }"#,
            ]
        );
    }

    /// The rules are the user's own when no file of the repository's has a `[proxy]`; what it says about their secrets is
    /// still shown.
    #[test]
    fn the_users_own_rules_are_not_asked_about() {
        let lines = asked(
            &[("MINE", "api.example.com")],
            "[secrets]\nMINE = { provider = \"op\", value = \"op://Other/x\" }\nTHEIRS = { default = \"x\" }",
            "[providers.op]\ntype = \"1password\"\n[proxy]\n",
        );
        assert_eq!(lines, [r#"secrets.MINE = { provider = "op", value = "op://Other/x" }"#]);
    }

    #[test]
    fn no_line_shows_what_may_be_a_secret() {
        let names = ["A", "B", "C", "D", "E", "F", "G"].map(|name| (name, "h.example"));
        let lines = asked(
            &names,
            r#"
                default_provider = "plain"
                [secrets]
                A = { provider = "plain", value = "SENTINEL" }
                B = { provider = "unknown", value = "SENTINEL" }
                C = { default = "SENTINEL" }
                D = { value = "SENTINEL" }
                E = { provider = "both", value = "SENTINEL" }
                F = { provider = "op", value = "op://x", sync = { provider = "age", value = "SENTINEL" } }
                G = "SENTINEL"
                [providers.plain]
                type = "plain"
                [providers.age]
                type = "age"
                identity = "SENTINEL"
                [providers.both]
                type = "1password"
                token = "SENTINEL"
                [providers.v]
                type = "vault"
                api_key = "SENTINEL"
                options = { password = "SENTINEL", "secret-id" = ["SENTINEL"], x = { value = "SENTINEL" } }
                [files]
                "~/.netrc" = { provider = "plain", value = "SENTINEL" }
                [forward]
                default = "SENTINEL"
                [proxy]
            "#,
            "[providers.op]\ntype = \"1password\"\n[profiles.x.providers.both]\ntype = \"plain\"",
        );
        assert!(!lines.join("\n").contains("SENTINEL"), "{lines:#?}");
        assert!(lines.iter().any(|line| line.contains("op://x")), "{lines:#?}");
    }

    #[test]
    fn a_line_cannot_hide_anything() {
        let lines = asked(&[], "[leases.\"a\\nb\"]\nlabel = \"ok\\u001b[2K\\u202e \\\"x\"\n", "");
        assert_eq!(lines, [r#"leases."a\u{a}b" = { label = "ok\u{1b}[2K\u{202e} \"x" }"#]);
        assert_eq!(
            cut(&"x".repeat(300)),
            format!("\"{}\"\u{2026} (300 characters)", "x".repeat(200))
        );
    }
}
