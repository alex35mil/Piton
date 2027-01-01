//! Git as the daemon runs it on the host, in checkouts agents work in: read-only and bookkeeping commands only. This is
//! the one place that starts it, so every call follows the same rules:
//!
//! - What runs comes from the user's own settings, never from what a checkout names: no fsmonitor, hooks, signature
//!   checks, external diffs, or pager; a filter (Git LFS) only as the user's settings have it ([`Settings`]).
//! - Git stays in the checkout it's asked about: a submodule shows by its commit (`project/submodules.rs` reads the work
//!   inside one).
//! - `refs/replace/` is ignored, and an object that's missing isn't fetched.
//!
//! Commands that change a checkout run in its sandbox instead (`project/update.rs`).

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    io::{Read, Write},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

use crate::processes::open_files::explain;

/// `git <args>` in `dir`: its trimmed stdout, or its message (stderr, else stdout) when it fails.
pub fn read(dir: &Path, args: &[&str]) -> Result<String, String> {
    bytes(dir, args).map(|out| String::from_utf8_lossy(&out).trim().to_string())
}

/// The same without only the last newline: names, which may start or end with a space.
pub fn text(dir: &Path, args: &[&str]) -> Result<String, String> {
    bytes(dir, args).map(|out| String::from_utf8_lossy(&out).trim_end_matches('\n').to_string())
}

/// The same, its stdout as Git wrote it: a file's content, or NUL-separated names.
pub fn bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    stdout(command(dir, args)?.output())
}

/// The same with `input` on its stdin.
pub fn feed(dir: &Path, args: &[&str], input: &[u8]) -> Result<Vec<u8>, String> {
    fed(command(dir, args)?, input)
}

fn fed(mut command: Command, input: &[u8]) -> Result<Vec<u8>, String> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("can't run git: {}", explain(&e)))?;
    let stdin = child.stdin.take();
    // Written beside the reading: a command that prints while it still reads would wait for us, and we for it.
    let (ran, written) = std::thread::scope(|scope| {
        let writing = scope.spawn(move || match stdin {
            Some(mut stdin) => stdin.write_all(input),
            None => Ok(()),
        });
        let ran = child.wait_with_output();
        let written = writing.join();
        (
            ran,
            written.unwrap_or_else(|_| Err(std::io::Error::other("the writer ended"))),
        )
    });
    // A command that ended early says why itself.
    let out = stdout(ran)?;
    written.map_err(|e| format!("can't write to git: {e}"))?;
    Ok(out)
}

/// The command itself, for callers that need more than stdout (an index of their own).
pub fn command(dir: &Path, args: &[&str]) -> Result<Command, String> {
    prepared(dir, dir, args, &[])
}

/// Git in the daemon's own repository at `repository` (`project/depot`), the only one that signs in to a remote: with the
/// settings in the file `settings` alone, by the program `git` its caller looked at (`depot/programs.rs`), the environment `env` alone, and no hooks.
pub(super) fn own(git: &Path, repository: &Path, settings: &Path, env: &crate::launch::Env) -> Command {
    let mut command = crate::processes::command(git);
    command.arg("-C").arg(repository);
    for setting in [
        "core.hooksPath=/dev/null",
        // Through `index-pack`, which prints while data comes in: silence is then a stalled connection.
        "fetch.unpackLimit=1",
        // Only what Git reaches itself, whatever an address or a redirect says (`depot/address.rs` refuses it first).
        "protocol.allow=never",
        "protocol.https.allow=always",
        "protocol.http.allow=always",
        "protocol.ssh.allow=always",
        "protocol.file.allow=always",
    ] {
        command.args(["-c", setting]);
    }
    command
        .env_clear()
        .envs(env)
        .env("GIT_CONFIG_GLOBAL", settings)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    command
}

/// The program `git` in `dir` with the environment `env` alone, to read which settings apply there: nothing of the checkout runs.
pub(super) fn settings(git: &Path, dir: &Path, env: &crate::launch::Env) -> Command {
    let mut command = crate::processes::command(git);
    command.arg("-C").arg(dir).env_clear().envs(env).stdin(Stdio::null());
    command
}

/// `git <args>` in `dir`, with `env` naming the repository's parts, for a folder Git wouldn't look one up from.
pub(super) fn named(dir: &Path, args: &[&str], env: &[(&str, &Path)]) -> Result<Command, String> {
    prepared(dir, dir, args, env)
}

/// `git <args>` on the submodule at `dir` of `checkout`, with `env` naming the repository's parts: its stdout.
pub(super) fn in_submodule(
    checkout: &Path,
    dir: &Path,
    args: &[&str],
    env: &[(&str, &Path)],
) -> Result<Vec<u8>, String> {
    stdout(prepared(dir, checkout, args, env)?.output())
}

/// `git <args>`, one of [`PURE_READS`], on the repository whose Git folder is `folder`, whether or not its files are checked
/// out: its stdout, with `input` on its stdin.
pub(super) fn in_git_folder(folder: &Path, args: &[&str], input: &[u8]) -> Result<Vec<u8>, String> {
    // Its settings may name a place for its files that isn't there, which Git would refuse.
    let parts = [("GIT_DIR", folder), ("GIT_WORK_TREE", folder)];
    fed(prepared(folder, folder, args, &parts)?, input)
}

fn stdout(ran: std::io::Result<Output>) -> Result<Vec<u8>, String> {
    let out = ran.map_err(|e| format!("can't run git: {}", explain(&e)))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(if out.stderr.is_empty() {
            &out.stdout
        } else {
            &out.stderr
        });
        return Err(err.trim().to_string());
    }
    Ok(out.stdout)
}

/// How long a question Git answers from a few files may take: settings, rules, the index.
const ANSWER: Duration = Duration::from_secs(10);

/// Runs `command` with `input` on its stdin, for such a question: an error once [`ANSWER`] is over.
pub fn answer(mut command: Command, input: &[u8]) -> Result<Output, String> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("can't run git: {}", explain(&e)))?;
    // A few names, less than a pipe holds. A Git that ended without reading them says why itself.
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input);
    }
    let reader = |from: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut read = Vec::new();
            from.map_or(Ok(0), |mut from| from.read_to_end(&mut read)).map(|_| read)
        })
    };
    let out = reader(child.stdout.take().map(|out| Box::new(out) as _));
    let err = reader(child.stderr.take().map(|err| Box::new(err) as _));
    let until = Instant::now() + ANSWER;
    let status = loop {
        match child.try_wait().map_err(|e| format!("can't wait for git: {e}"))? {
            Some(status) => break status,
            None if Instant::now() < until => std::thread::sleep(Duration::from_millis(2)),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Git gave no answer in {}s", ANSWER.as_secs()));
            }
        }
    };
    let read = |reader: std::thread::JoinHandle<std::io::Result<Vec<u8>>>| match reader.join() {
        Ok(read) => read.map_err(|e| format!("can't read git's answer: {e}")),
        Err(_) => Err("can't read git's answer".into()),
    };
    Ok(Output {
        status,
        stdout: read(out)?,
        stderr: read(err)?,
    })
}

/// The path the user's own settings have for `key` in the repository at `dir`, a folder of `checkout`, whatever the
/// project's say.
pub(super) fn users_path(dir: &Path, checkout: &Path, key: &str) -> Option<PathBuf> {
    users_path_with(dir, checkout, key, &[])
}

fn users_path_with(dir: &Path, checkout: &Path, key: &str, env: &[(&str, &Path)]) -> Option<PathBuf> {
    let args = [
        "config",
        "--null",
        "--show-scope",
        "--show-origin",
        "--type=path",
        "--get-all",
        key,
    ];
    let output = stdout(prepared(dir, checkout, &args, env).ok()?.output()).ok()?;
    let agents = agents_folders(checkout);
    let fields: Vec<&[u8]> = output.split(|byte| *byte == 0).collect();
    let (settings, _) = fields.as_chunks::<3>();
    settings
        .iter()
        .rfind(|[scope, origin, _]| is_users(scope, origin, &agents))
        .map(|[_, _, path]| PathBuf::from(OsStr::from_bytes(path)))
}

/// Subcommands, as the daemon uses them, that run no filter and no hook. Any other reads the settings first.
const PURE_READS: [&str; 12] = [
    "cat-file",
    "config",
    "for-each-ref",
    "hash-object",
    "log",
    "ls-files",
    "ls-tree",
    "merge-base",
    "rev-list",
    "rev-parse",
    "symbolic-ref",
    "worktree",
];

/// `git <args>` in `dir`, a folder of the checkout at `checkout`.
fn prepared(dir: &Path, checkout: &Path, args: &[&str], env: &[(&str, &Path)]) -> Result<Command, String> {
    let mut command = base(dir, env);
    let Some(at) = subcommand(args) else {
        command.args(args);
        return Ok(command);
    };
    // The caller's own arguments come after these, so they win.
    command
        .args(&args[..=at])
        .args(defaults(args[at]))
        .args(&args[at + 1..]);
    if !PURE_READS.contains(&args[at]) {
        Settings::read(dir, checkout, env)?.neutralize(&mut command);
    }
    Ok(command)
}

/// The variables that send Git to another repository, folder of files, or index than the one it's run for.
pub(super) const NAMES_ANOTHER: [&str; 3] = ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"];

/// Git in `dir` with what holds for every command.
fn base(dir: &Path, env: &[(&str, &Path)]) -> Command {
    let mut command = crate::processes::command("git");
    command.arg("-C").arg(dir);
    for setting in [
        "core.fsmonitor=false",
        "core.hooksPath=/dev/null",
        "log.showSignature=false",
    ] {
        command.args(["-c", setting]);
    }
    // Neither another repository nor a login, whatever this process inherited.
    let inherited =
        std::env::vars_os().filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)));
    command
        .env_clear()
        .envs(super::variables::for_reading(&inherited.collect()));
    command
        .env("GIT_PAGER", "cat")
        // A read never takes the index's lock to refresh it, so it never changes the checkout (and never sets off the
        // daemon's own watch of it, `daemon/context.rs`).
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .envs(env.iter().copied());
    command
}

/// Where the subcommand is in `args`, after Git's own options.
fn subcommand(args: &[&str]) -> Option<usize> {
    let mut at = 0;
    loop {
        match *args.get(at)? {
            "-c" => at += 2,
            option if option.starts_with('-') => at += 1,
            _ => return Some(at),
        }
    }
}

/// The options that keep `subcommand` in the checkout and from running anything. On the command line, since
/// `.gitmodules` overrides the settings that say the same.
fn defaults(subcommand: &str) -> &'static [&'static str] {
    match subcommand {
        "status" | "diff-files" | "diff-index" => &["--ignore-submodules=dirty"],
        "diff" => &[
            "--ignore-submodules=dirty",
            "--submodule=short",
            "--no-ext-diff",
            "--no-textconv",
        ],
        _ => &[],
    }
}

/// The settings that name programs for whatever a checkout asks for: filters, and hooks set in configuration
/// (`core.hooksPath` doesn't cover those).
#[derive(Default)]
struct Settings {
    /// By driver and variable (`lfs`, `clean`).
    filters: BTreeMap<(OsString, String), Filter>,
    hooks: BTreeSet<OsString>,
    /// Whether settings that aren't the user's extend Git LFS, which then runs the programs they name. Any filter may
    /// start it, so none runs.
    lfs_extended: bool,
}

/// One variable of a filter.
struct Filter {
    /// The user's own value, when they have one.
    users: Option<OsString>,
    /// Whether the value Git would use may stand: the user's, or one Git LFS itself writes.
    stands: bool,
}

impl Settings {
    fn read(dir: &Path, checkout: &Path, env: &[(&str, &Path)]) -> Result<Self, String> {
        let mut command = base(dir, env);
        command
            .args(["config", "--null", "--show-scope", "--show-origin", "--get-regexp"])
            .arg(r"^(filter|hook|lfs)\.");
        let out = answer(command, b"")?;
        match out.status.code() {
            // None set.
            Some(1) => Ok(Self::default()),
            _ => Ok(Self::parse(&stdout(Ok(out))?, &agents_folders(checkout))),
        }
    }

    /// `<scope>\0<origin>\0<key>\n<value>\0` for each, in the order Git takes them; a key without a value has no
    /// newline.
    fn parse(output: &[u8], agents: &[PathBuf]) -> Self {
        let mut settings = Self::default();
        let mut fields = output.split(|byte| *byte == 0);
        while let (Some(scope), Some(origin), Some(entry)) = (fields.next(), fields.next(), fields.next()) {
            let end = entry.iter().position(|byte| *byte == b'\n');
            let (key, value) = match end {
                Some(end) => (&entry[..end], Some(&entry[end + 1..])),
                None => (entry, None),
            };
            // `<section>.<name>.<variable>`; the name may have dots.
            let (Some(first), Some(last)) = (
                key.iter().position(|byte| *byte == b'.'),
                key.iter().rposition(|byte| *byte == b'.'),
            ) else {
                continue;
            };
            if first == last {
                continue;
            }
            let name = OsStr::from_bytes(&key[first + 1..last]).to_os_string();
            if key.starts_with(b"hook.") {
                settings.hooks.insert(name);
                continue;
            }
            let users = is_users(scope, origin, agents);
            if key.starts_with(b"lfs.") {
                // Git LFS takes the name in any case.
                let extends = name.to_ascii_lowercase().as_bytes().starts_with(b"extension.");
                settings.lfs_extended |= extends && !users;
                continue;
            }
            let variable = String::from_utf8_lossy(&key[last + 1..]).into_owned();
            // A variable without a value is true.
            let value = OsStr::from_bytes(value.unwrap_or(b"true"));
            let stands = users || is_git_lfs(&name, &variable, value);
            let filter = settings
                .filters
                .entry((name, variable))
                .or_insert(Filter { users: None, stands });
            filter.stands = stands;
            if users {
                filter.users = Some(value.to_os_string());
            }
        }
        if settings.lfs_extended {
            for filter in settings.filters.values_mut() {
                *filter = Filter {
                    users: None,
                    stands: false,
                };
            }
        }
        settings
    }

    /// Switches the hooks off, and puts the filters back to the user's own. Through the environment, since a name may
    /// hold a `=`, which `-c` would split at.
    fn neutralize(self, command: &mut Command) {
        let mut count = 0;
        let mut set = |section: &str, name: &OsStr, variable: &str, value: &OsStr| {
            let mut key = OsString::from(section);
            key.push(name);
            key.push(".");
            key.push(variable);
            command.env(format!("GIT_CONFIG_KEY_{count}"), key);
            command.env(format!("GIT_CONFIG_VALUE_{count}"), value);
            count += 1;
        };
        for name in &self.hooks {
            set("hook.", name, "enabled", OsStr::new("false"));
        }
        let changed = self.filters.iter().filter(|(_, filter)| !filter.stands);
        let mut optional = BTreeSet::new();
        for ((name, variable), filter) in changed {
            set("filter.", name, variable, filter.users.as_deref().unwrap_or_default());
            optional.insert(name);
        }
        for name in optional {
            let users = |variable: &str| {
                let filter = self.filters.get(&(name.clone(), variable.to_string()))?;
                filter.users.as_deref()
            };
            // Git fails on a required filter without a command: it's required only while the user's own is there.
            let required = users("clean").or(users("process")).and(users("required"));
            set("filter.", name, "required", required.unwrap_or(OsStr::new("false")));
        }
        command.env("GIT_CONFIG_COUNT", count.to_string());
    }
}

/// Whether a setting is the user's own: from their settings, and not in a file of the project's they include.
fn is_users(scope: &[u8], origin: &[u8], agents: &[PathBuf]) -> bool {
    match scope {
        b"system" | b"global" | b"command" => {}
        // The repository's (`local`, `worktree`), or a kind Git added since.
        _ => return false,
    }
    let Some(file) = origin.strip_prefix(b"file:") else {
        // The environment or the command line, which are the daemon's.
        return origin.starts_with(b"command line:");
    };
    let file = Path::new(OsStr::from_bytes(file));
    file.is_absolute()
        && file
            .canonicalize()
            .is_ok_and(|file| !agents.iter().any(|folder| file.starts_with(folder)))
}

/// What `git lfs install` writes, in a checkout too (`--local`): the program is the user's own.
fn is_git_lfs(name: &OsStr, variable: &str, value: &OsStr) -> bool {
    let written: &[&str] = match variable {
        "clean" => &["git-lfs clean -- %f"],
        "smudge" => &["git-lfs smudge -- %f", "git-lfs smudge --skip -- %f"],
        "process" => &["git-lfs filter-process", "git-lfs filter-process --skip"],
        "required" => &["true"],
        _ => &[],
    };
    name == "lfs" && written.iter().any(|written| value == *written)
}

/// The folders of the project agents work in: the checkout `dir` is in, and its source with every worker beside it.
fn agents_folders(dir: &Path) -> Vec<PathBuf> {
    let Ok(dir) = dir.canonicalize() else {
        return vec![dir.to_path_buf()];
    };
    let root = dir
        .ancestors()
        .find(|folder| folder.join(".git").symlink_metadata().is_ok());
    let root = root.unwrap_or(&dir).to_path_buf();
    let container = root
        .parent()
        .and_then(|parent| Some((parent, parent.file_name()?.to_str()?)));
    let source = match container.and_then(|(parent, name)| Some((parent, name.strip_suffix(super::WORKERS_SUFFIX)?))) {
        Some((workers, repo)) => workers.with_file_name(repo),
        None => root.clone(),
    };
    let workers = super::workers_dir(&source);
    [Some(root), Some(source), workers].into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// More than a pipe holds, both ways: a command that answers while it's still being asked.
    #[test]
    fn a_long_question_gets_its_long_answer() {
        let checkout = Checkout::new();
        let path = checkout.path.clone();
        let (told, heard) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let missing = format!("{}\n", "1".repeat(40)).repeat(5_000);
            let _ = told.send(feed(&path, &["cat-file", "--batch-check"], missing.as_bytes()));
        });
        let answer = heard
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("it hangs");
        let answer = String::from_utf8(answer.unwrap()).unwrap();
        assert_eq!(answer.lines().filter(|line| line.ends_with(" missing")).count(), 5_000);
        // One that ends without reading it all says why itself.
        let refused = feed(&checkout.path, &["cat-file", "--no-such-option"], &vec![b'x'; 1 << 20]);
        assert!(refused.unwrap_err().contains("no-such-option"));
    }

    /// A checkout with one commit, and programs that leave their name when they run.
    struct Checkout {
        _dir: tempfile::TempDir,
        root: PathBuf,
        path: PathBuf,
    }

    impl Checkout {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(dir.path()).unwrap();
            let path = root.join("checkout");
            let checkout = Self { _dir: dir, root, path };
            checkout.init(&checkout.path);
            std::fs::write(checkout.path.join("f"), "1\n").unwrap();
            checkout.commit(&checkout.path);
            checkout
        }

        fn init(&self, path: &Path) {
            std::fs::create_dir_all(path).unwrap();
            self.git(path, &["init", "-q", "-b", "main"]);
            for (key, value) in [("user.name", "t"), ("user.email", "t@t"), ("commit.gpgsign", "false")] {
                self.git(path, &["config", key, value]);
            }
        }

        fn git(&self, dir: &Path, args: &[&str]) -> String {
            let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        }

        fn commit(&self, dir: &Path) {
            self.git(dir, &["add", "."]);
            self.git(dir, &["commit", "-qm", "change"]);
        }

        /// A program called `name` that runs `then`.
        fn program(&self, name: &str, then: &str) -> String {
            use std::os::unix::fs::PermissionsExt;
            let path = self.root.join(name);
            let ran = self.root.join("ran");
            std::fs::write(
                &path,
                format!("#!/bin/sh\necho {name} >> '{}'\n{then}\n", ran.display()),
            )
            .unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path.to_str().unwrap().to_string()
        }

        /// The programs that ran since the last call, each once.
        fn ran(&self) -> Vec<String> {
            let path = self.root.join("ran");
            let names: std::collections::BTreeSet<String> = std::fs::read_to_string(&path)
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect();
            let _ = std::fs::remove_file(path);
            names.into_iter().collect()
        }

        /// The daemon's Git with `env` as its environment has it: what it printed.
        fn run(&self, args: &[&str], env: &[(&str, &Path)]) -> String {
            let out = prepared(&self.path, &self.path, args, env).unwrap().output().unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        }
    }

    /// A folder that's a repository of its own shows by its commit only, whatever `.gitmodules` or a setting asks for.
    #[test]
    fn git_stays_out_of_nested_repositories() {
        let c = Checkout::new();
        let nested = c.path.join("nested");
        c.init(&nested);
        std::fs::write(nested.join(".gitattributes"), "* filter=x\n").unwrap();
        std::fs::write(nested.join("g"), "1\n").unwrap();
        c.commit(&nested);
        let first = c.git(&nested, &["rev-parse", "HEAD"]);
        std::fs::write(nested.join("g"), "two\n").unwrap();
        c.commit(&nested);
        c.git(&nested, &["config", "filter.x.clean", &c.program("clean", "cat")]);
        c.git(&nested, &["config", "diff.external", &c.program("external", "")]);
        std::fs::write(
            c.path.join(".gitmodules"),
            "[submodule \"nested\"]\n\tpath = nested\n\turl = ./x\n\tignore = none\n",
        )
        .unwrap();
        c.commit(&c.path);
        std::fs::write(nested.join("g"), "edited\n").unwrap();
        c.ran();
        for args in [
            &["status", "--porcelain", "-z"][..],
            &["diff", "--numstat", "--no-renames", "HEAD"],
            &["diff", "--name-only", "HEAD"],
        ] {
            assert_eq!(c.run(args, &[]), "", "{args:?}");
            assert_eq!(c.ran(), [""; 0], "{args:?}");
        }
        // At another commit it's a change.
        c.git(&c.path, &["config", "diff.submodule", "diff"]);
        c.git(&nested, &["reset", "-q", "--soft", &first]);
        c.ran();
        assert_eq!(c.run(&["status", "--porcelain"], &[]), "M nested");
        assert!(
            c.run(&["diff", "-U0", "HEAD"], &[])
                .contains(&format!("+Subproject commit {first}"))
        );
        assert_eq!(c.ran(), [""; 0]);
    }

    /// A filter only the checkout's settings name doesn't run, also one it includes, or with an unusual name.
    #[test]
    fn a_checkouts_own_filters_dont_run() {
        for name in ["x", "odd=name.clean"] {
            let c = Checkout::new();
            let clean = c.program("clean", "cat");
            c.git(&c.path, &["config", "set", &format!("filter.{name}.clean"), &clean]);
            c.git(&c.path, &["config", "set", &format!("filter.{name}.required"), "true"]);
            std::fs::write(
                c.path.join("shared.cfg"),
                format!("[filter \"included\"]\n\tclean = {clean}\n"),
            )
            .unwrap();
            c.git(&c.path, &["config", "include.path", "../shared.cfg"]);
            std::fs::write(
                c.path.join(".git/info/attributes"),
                format!("f filter={name}\nshared.cfg filter=included\n"),
            )
            .unwrap();
            c.commit(&c.path);
            std::fs::write(c.path.join("f"), "edited\n").unwrap();
            c.ran();
            assert_eq!(c.run(&["status", "--porcelain"], &[]), "M f");
            assert_eq!(c.run(&["diff", "--name-only", "HEAD"], &[]), "f");
            assert_eq!(c.ran(), [""; 0], "{name}");
        }
    }

    /// The user's own filters run, also where the checkout names another program for one. A file in the checkout that
    /// the user's settings include isn't the user's.
    #[test]
    fn the_users_filters_run() {
        let c = Checkout::new();
        let mine = c.program("mine", "tr a-z A-Z");
        let theirs = c.program("theirs", "cat");
        std::fs::write(
            c.path.join("shared.cfg"),
            format!("[filter \"included\"]\n\tclean = {theirs}\n"),
        )
        .unwrap();
        let global = c.root.join("global");
        std::fs::write(
            &global,
            format!(
                "[filter \"x\"]\n\tclean = {mine}\n\trequired\n[include]\n\tpath = {0}/shared.cfg\n\
                 [includeIf \"gitdir:{0}/\"]\n\tpath = {0}/shared.cfg\n",
                c.path.display()
            ),
        )
        .unwrap();
        std::fs::write(c.path.join("g"), "1\n").unwrap();
        c.commit(&c.path);
        std::fs::write(c.path.join(".git/info/attributes"), "f filter=x\ng filter=included\n").unwrap();
        c.git(&c.path, &["config", "filter.x.clean", &theirs]);
        std::fs::write(c.path.join("f"), "edited\n").unwrap();
        std::fs::write(c.path.join("g"), "edited\n").unwrap();
        let env: &[(&str, &Path)] = &[("GIT_CONFIG_GLOBAL", &global)];
        assert!(c.run(&["diff", "HEAD", "--", "f"], env).contains("+EDITED"));
        assert_eq!(c.run(&["diff", "--name-only", "HEAD"], env), "f\ng");
        assert_eq!(c.ran(), ["mine"]);
    }

    /// A path the user sets for one repository only counts there.
    #[test]
    fn the_users_path_is_the_repositorys() {
        let c = Checkout::new();
        let nested = c.path.join("nested");
        c.init(&nested);
        let global = c.root.join("global");
        std::fs::write(c.root.join("for-one"), "[core]\n\texcludesFile = /for-one\n").unwrap();
        std::fs::write(
            &global,
            format!(
                "[core]\n\texcludesFile = /for-all\n[includeIf \"gitdir:{}/.git\"]\n\tpath = {}/for-one\n",
                c.path.display(),
                c.root.display()
            ),
        )
        .unwrap();
        c.git(&nested, &["config", "core.excludesFile", "/theirs"]);
        let env: &[(&str, &Path)] = &[("GIT_CONFIG_GLOBAL", &global)];
        let path = |dir: &Path| users_path_with(dir, &c.path, "core.excludesFile", env);
        assert_eq!(path(&c.path), Some("/for-one".into()));
        assert_eq!(path(&nested), Some("/for-all".into()));
    }

    /// The user's required filter stays required where the checkout names another program: when it fails, so does Git.
    #[test]
    fn the_users_required_filter_stays_required() {
        let c = Checkout::new();
        let global = c.root.join("global");
        let mine = c.program("mine", "exit 1");
        std::fs::write(&global, format!("[filter \"x\"]\n\tclean = {mine}\n\trequired\n")).unwrap();
        c.git(&c.path, &["config", "filter.x.clean", &c.program("theirs", "cat")]);
        c.git(&c.path, &["config", "filter.x.required", "false"]);
        std::fs::write(c.path.join(".git/info/attributes"), "f filter=x\n").unwrap();
        std::fs::write(c.path.join("f"), "2\n").unwrap();
        let env: &[(&str, &Path)] = &[("GIT_CONFIG_GLOBAL", &global)];
        let status = prepared(&c.path, &c.path, &["status", "--porcelain"], env)
            .unwrap()
            .output();
        assert!(!status.unwrap().status.success());
        assert_eq!(c.ran(), ["mine"]);
    }

    /// Git LFS runs the extensions its settings name, so it runs only with the user's own.
    #[test]
    fn git_lfs_runs_with_the_users_extensions_only() {
        let c = Checkout::new();
        c.program("git-lfs", "cat");
        let global = c.root.join("global");
        // However the filter starts it.
        let start = c.root.join("git-lfs");
        let lfs = format!(
            "[filter \"lfs\"]\n\tclean = {} clean\n\trequired = true\n",
            start.display()
        );
        let extension = "[lfs \"extension.e\"]\n\tclean = program\n";
        std::fs::write(c.path.join(".git/info/attributes"), "f filter=lfs\n").unwrap();
        std::fs::write(c.path.join("f"), "2\n").unwrap();
        let path = PathBuf::from(format!("{}:{}", c.root.display(), std::env::var("PATH").unwrap()));
        let env: &[(&str, &Path)] = &[("GIT_CONFIG_GLOBAL", &global), ("PATH", &path)];
        std::fs::write(&global, format!("{lfs}{extension}")).unwrap();
        assert_eq!(c.run(&["status", "--porcelain"], env), "M f");
        assert_eq!(c.ran(), ["git-lfs"]);
        std::fs::write(c.path.join(".git/shared.cfg"), extension).unwrap();
        std::fs::write(&global, lfs).unwrap();
        c.git(&c.path, &["config", "include.path", "shared.cfg"]);
        for clean in ["git-lfs clean -- %f", "git lfs clean -- %f"] {
            let lfs = format!("[filter \"lfs\"]\n\tclean = {clean}\n\trequired = true\n");
            std::fs::write(&global, lfs).unwrap();
            assert_eq!(c.run(&["status", "--porcelain"], env), "M f");
            assert_eq!(c.ran(), [""; 0], "{clean}");
        }
    }

    /// What `git lfs install --local` writes runs: a large file that didn't change doesn't show.
    #[test]
    fn git_lfs_set_up_in_a_checkout_runs() {
        let c = Checkout::new();
        c.program("git-lfs", "echo pointer");
        c.git(&c.path, &["config", "filter.lfs.clean", "git-lfs clean -- %f"]);
        c.git(&c.path, &["config", "filter.lfs.smudge", "git-lfs smudge -- %f"]);
        c.git(&c.path, &["config", "filter.lfs.required", "true"]);
        std::fs::write(c.path.join(".git/info/attributes"), "f filter=lfs\n").unwrap();
        std::fs::write(c.path.join("f"), "the large file\n").unwrap();
        let path = PathBuf::from(format!("{}:{}", c.root.display(), std::env::var("PATH").unwrap()));
        // Without this Mac's own Git LFS, if it has one.
        let global = c.root.join("global");
        std::fs::write(&global, "").unwrap();
        let env: &[(&str, &Path)] = &[("GIT_CONFIG_GLOBAL", &global), ("PATH", &path)];
        let commit = Command::new("git")
            .arg("-C")
            .arg(&c.path)
            .args(["commit", "-qam", "large"])
            .envs(env.iter().copied())
            .status();
        assert!(commit.unwrap().success());
        assert_eq!(c.git(&c.path, &["cat-file", "blob", "HEAD:f"]), "pointer");
        // Written again as it was: Git compares its content.
        let file = std::fs::File::options().write(true).open(c.path.join("f")).unwrap();
        file.set_modified(std::time::UNIX_EPOCH).unwrap();
        c.ran();
        assert_eq!(c.run(&["status", "--porcelain"], env), "");
        assert_eq!(c.ran(), ["git-lfs"]);
    }

    /// No hook, signature check, external diff, or file watcher that settings name runs.
    #[test]
    fn nothing_else_the_settings_name_runs() {
        let c = Checkout::new();
        let hook = c.program("hook", "cat >/dev/null");
        for event in ["reference-transaction", "post-index-change"] {
            c.git(&c.path, &["config", "--add", "hook.x.event", event]);
        }
        c.git(&c.path, &["config", "hook.x.command", &hook]);
        c.git(&c.path, &["config", "core.fsmonitor", &c.program("watcher", "exit 1")]);
        c.git(&c.path, &["config", "gpg.program", &c.program("gpg", "")]);
        c.git(&c.path, &["config", "log.showSignature", "true"]);
        c.git(&c.path, &["config", "diff.external", &c.program("external", "")]);
        c.git(
            &c.path,
            &["config", "diff.d.textconv", &c.program("textconv", "cat \"$1\"")],
        );
        std::fs::write(c.path.join(".git/info/attributes"), "f diff=d\n").unwrap();
        let commit = c.git(&c.path, &["cat-file", "commit", "HEAD"]);
        let signed = commit.replacen(
            "\n\n",
            "\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n x\n -----END PGP SIGNATURE-----\n\n",
            1,
        );
        std::fs::write(c.root.join("signed"), signed + "\n").unwrap();
        let signed = c.root.join("signed");
        let signed = c.git(
            &c.path,
            &["hash-object", "-t", "commit", "-w", signed.to_str().unwrap()],
        );
        c.git(&c.path, &["update-ref", "refs/heads/main", &signed]);
        let blob = c.git(&c.path, &["rev-parse", "HEAD:f"]);
        std::fs::write(c.path.join("f"), "edited\n").unwrap();
        c.ran();
        for args in [
            &["update-ref", "refs/heads/other", &signed][..],
            &["remote", "add", "origin", "x"],
            &["update-ref", "refs/remotes/origin/main", &signed],
            &["remote", "set-head", "origin", "main"],
            &["update-index", "--add", "--cacheinfo", &format!("100644,{blob},new")],
            &["log", "--branches", "--format=%h"],
            &["ls-files", "--cached", "--others"],
            &["diff", "HEAD"],
        ] {
            c.run(args, &[]);
            assert_eq!(c.ran(), [""; 0], "{args:?}");
        }
    }

    /// A partial clone's missing object stays missing: Git doesn't ask the remote for it.
    #[test]
    fn a_missing_object_isnt_fetched() {
        let c = Checkout::new();
        for (key, value) in [
            ("remote.origin.url", "git@example.invalid:x/y"),
            ("remote.origin.promisor", "true"),
            ("core.repositoryFormatVersion", "1"),
            ("extensions.partialClone", "origin"),
            ("core.sshCommand", &c.program("ssh", "exit 1")),
        ] {
            c.git(&c.path, &["config", key, value]);
        }
        assert!(read(&c.path, &["cat-file", "-e", &"1".repeat(40)]).is_err());
        assert_eq!(c.ran(), [""; 0]);
    }

    /// An object is read as it is, not as `refs/replace/` has it.
    #[test]
    fn an_object_is_the_one_named() {
        let c = Checkout::new();
        let blob = c.git(&c.path, &["rev-parse", "HEAD:f"]);
        std::fs::write(c.root.join("other"), "other\n").unwrap();
        let other = c.root.join("other");
        let other = c.git(&c.path, &["hash-object", "-w", other.to_str().unwrap()]);
        c.git(&c.path, &["update-ref", &format!("refs/replace/{blob}"), &other]);
        assert_eq!(read(&c.path, &["cat-file", "blob", &blob]).unwrap(), "1");
    }

    /// This module is the only one that starts Git on the host, tests aside.
    #[test]
    fn every_host_git_is_this_one() {
        let starts = crate::processes::open_files::sources_with(&["Command::new(\"git\")", "command(\"git\")"]);
        assert_eq!(starts, ["project/git.rs"]);
    }
}
