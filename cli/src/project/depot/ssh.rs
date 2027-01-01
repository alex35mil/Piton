//! The user's `ssh` settings for the depot's Git. `ssh` never gets the user's own files: asking it what applies already
//! runs what they name (`Match exec`). It gets a copy, where each setting Piton doesn't know is replaced by a mark that
//! starts nothing. Then `ssh` itself says (`ssh -G`) which sections apply, marks included, for each command Git will run.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
};

use super::{
    DepotRefusal, check_closed, programs, remembered,
    setups::{Kind, Place, SetupRefusal, SshSetting, known_ssh, quoted, shell_words, ssh_names_a_login, ssh_setting},
};
use crate::{launch::Env, processes::open_files::explain};

/// How the user's Git is told which `ssh` to run, in the order Git looks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Named {
    /// `GIT_SSH_COMMAND`, or `core.sshCommand` at its place.
    Command {
        setting: &'static str,
        text: String,
        place: Place,
    },
    /// `GIT_SSH`: a program alone.
    Program {
        text: String,
    },
    Nothing,
}

/// The `ssh` the depot's Git runs, with a copy of the user's settings.
#[derive(Debug, Clone)]
pub struct Ssh {
    program: PathBuf,
    /// Its options, `-F` with the copy first, and none that shares a connection.
    args: Vec<String>,
    /// The same for asking what applies, where a shared connection shows, so it can be closed to the clone.
    asking: Vec<String>,
    marks: Vec<Mark>,
    /// What an agent mustn't write: the settings it was made from, and the program.
    pub relied_on: Vec<DepotRefusal>,
}

/// What `SendEnv <mark>` in the copy stands for, or the mark as another setting's value.
#[derive(Debug, Clone)]
struct Mark {
    refused: Kind,
    setting: String,
    place: Place,
}

const MARK: &str = "PITON_REFUSED_";

/// What `ssh` uses for one server.
#[derive(Debug, Default)]
pub struct Places {
    /// Agents, and the connection the user's own `ssh` shares.
    pub sockets: Vec<PathBuf>,
    /// Keys.
    pub files: Vec<PathBuf>,
    /// Whether the user's own `ssh` may go through a connection that's open already.
    pub shares: bool,
}

/// What `ssh` is asked about: how Git starts it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Call {
    /// `user@host`, or the host.
    pub destination: String,
    pub port: Option<String>,
    pub command: String,
}

/// Where the settings come from, and where the copies go.
#[derive(Clone, Copy)]
pub struct Reading<'a> {
    /// The user's home as `ssh` has it, which isn't `$HOME`.
    pub home: &'a Path,
    /// `/etc/ssh`.
    pub system: &'a Path,
    /// A folder of the daemon's for the copies.
    pub copies: &'a Path,
    /// The user's `PATH`, by which the program is found.
    pub found_by: &'a Env,
    /// What it runs with.
    pub env: &'a Env,
    /// The server the refusals name.
    pub server: &'a str,
}

/// Why the settings couldn't be copied.
enum NotCopied {
    Refused(Kind, String, Place),
    Failed(String),
}

impl Reading<'_> {
    fn refusal(&self, kind: Kind, setting: &str, place: Place) -> DepotRefusal {
        DepotRefusal::Setup(SetupRefusal {
            server: self.server.into(),
            kind,
            setting: setting.into(),
            place,
        })
    }

    /// Copies the user's settings and works out the command. Nothing of the user's runs.
    pub fn ssh(
        &self,
        named: &Named,
        writable: &dyn Fn(&Path) -> bool,
        failed: &dyn Fn(String) -> DepotRefusal,
    ) -> Result<Ssh, DepotRefusal> {
        let mut copy = Copy {
            reading: self,
            files: BTreeMap::new(),
            relied_on: Vec::new(),
            marks: Vec::new(),
        };
        let (words, setting, place) = match named {
            Named::Command { setting, text, place } => (shell_words(text, self.home), *setting, place.clone()),
            Named::Program { text } => (Some(vec![text.clone()]), "GIT_SSH", Place::Variable),
            Named::Nothing => (Some(vec!["ssh".to_string()]), "PATH", Place::Variable),
        };
        let unknown = || self.refusal(Kind::SshCommand, setting, place.clone());
        let words = words.ok_or_else(unknown)?;
        let (program, options) = words.split_first().ok_or_else(unknown)?;
        if Path::new(program).file_name().is_none_or(|name| name != "ssh") {
            return Err(unknown());
        }
        let found = programs::first(program, self.found_by).filter(|file| known_ssh(file));
        let program = found.ok_or_else(|| self.refusal(Kind::SshProgram, setting, place.clone()))?;
        let (mut args, mut shared, mut own) = (Vec::new(), Vec::new(), None);
        let mut rest = options.iter();
        while let Some(option) = rest.next() {
            if ["-4", "-6"].contains(&option.as_str()) {
                args.push(option.clone());
                continue;
            }
            let (option, joined) = option.split_at_checked(2).ok_or_else(unknown)?;
            let value = match joined {
                "" => rest.next().ok_or_else(unknown)?,
                joined => joined,
            };
            match option {
                "-F" => own = Some(value.to_string()),
                "-i" | "-p" | "-l" => args.extend([option.to_string(), value.to_string()]),
                "-o" => {
                    let (key, value) = keyword(value).ok_or_else(unknown)?;
                    match ssh_setting(&key, value) {
                        SshSetting::Allowed => args.extend(["-o".to_string(), format!("{key}={value}")]),
                        SshSetting::LeftOut => {}
                        SshSetting::SharesConnection => {
                            shared.extend(["-o".to_string(), format!("{key}={value}")]);
                        }
                        SshSetting::Refused(_) => return Err(unknown()),
                    }
                }
                _ => return Err(unknown()),
            }
        }

        let user = self.home.join(".ssh");
        let _ = std::fs::remove_dir_all(self.copies);
        super::private_folder(self.copies).map_err(|e| failed(format!("{}: {e}", self.copies.display())))?;
        // The user's first, as `ssh` reads them.
        let files = match own.as_deref() {
            Some("none") => vec![],
            Some(file) => vec![(PathBuf::from(file), &*user, Owner::Any)],
            None => vec![
                (user.join("config"), &*user, Owner::User),
                (self.system.join("ssh_config"), self.system, Owner::Any),
            ],
        };
        let mut includes = String::new();
        for (file, folder, owner) in files {
            let copied = copy.file(&file, folder, owner).map_err(|e| match e {
                NotCopied::Refused(kind, setting, place) => self.refusal(kind, &setting, place),
                NotCopied::Failed(message) => failed(message),
            })?;
            match copied {
                Some(copied) => includes.push_str(&format!("Include {}\n", in_quotes(&copied.to_string_lossy()))),
                // `ssh` fails without the file it's told to read; the usual ones may be missing.
                None if own.is_some() => {
                    return Err(failed(format!(
                        "`{setting}` has `ssh` read its settings from {} (`-F`), and that file isn't there. Correct the path",
                        file.display()
                    )));
                }
                None => {}
            }
        }
        // Nobody is there to answer, also for a host on the way. The first value counts, so nothing below shares a connection.
        let alone = "ControlMaster no\nControlPath none\n";
        let (config, asked) = (self.copies.join("config"), self.copies.join("asked"));
        for (file, first) in [(&config, alone), (&asked, "")] {
            let text = format!("BatchMode yes\n{first}{includes}");
            remembered::private(file, text.as_bytes()).map_err(|e| failed(format!("{}: {e}", file.display())))?;
        }
        copy.relied_on.extend(programs::relied_on("Git", &program));
        check_closed(&copy.relied_on, writable)?;
        let with = |file: &Path, more: &[String]| -> Vec<String> {
            let file = ["-F".to_string(), file.to_string_lossy().into_owned()];
            file.into_iter().chain(args.iter().chain(more).cloned()).collect()
        };
        Ok(Ssh {
            args: with(&config, &[]),
            asking: with(&asked, &shared),
            program,
            marks: copy.marks,
            relied_on: copy.relied_on,
        })
    }
}

impl Ssh {
    /// For `core.sshCommand`: Piton's own text.
    pub fn setting(&self) -> String {
        let words = std::iter::once(self.program.to_string_lossy().into_owned()).chain(self.args.iter().cloned());
        words.map(|word| quoted(&word)).collect::<Vec<_>>().join(" ")
    }

    /// What it uses for `call`, and for each host it jumps over on the way. Refused when a setting Piton doesn't know
    /// applies to one of them.
    pub fn places(
        &self,
        call: &Call,
        reading: &Reading<'_>,
        failed: &dyn Fn(String) -> DepotRefusal,
    ) -> Result<Places, DepotRefusal> {
        let mut places = Places::default();
        let mut args = Vec::new();
        if let Some(port) = &call.port {
            args.extend(["-p".to_string(), port.clone()]);
        }
        args.extend(["--".to_string(), call.destination.clone(), call.command.clone()]);
        let mut to = (args, call.destination.clone());
        for _ in 0..JUMPS {
            let text = self.ask(&to.0, reading).map_err(failed)?;
            let said = Said {
                text: &text,
                destination: &to.1,
                home: reading.home,
                env: reading.env,
            };
            let (Some(host), Some(port)) = (said.one("hostname"), said.one("port")) else {
                return Err(failed(format!(
                    "your ssh doesn't say what it uses for {} (`ssh -G`)",
                    to.1
                )));
            };
            for (key, value) in text.lines().filter_map(|line| line.split_once(' ')) {
                match key {
                    "sendenv" | "proxycommand" | "knownhostscommand" | "pkcs11provider" => {
                        let mark = value
                            .strip_prefix(MARK)
                            .and_then(|at| self.marks.get(at.parse::<usize>().ok()?));
                        if let Some(Mark {
                            refused,
                            setting,
                            place,
                        }) = mark
                        {
                            return Err(reading.refusal(*refused, setting, place.clone()));
                        }
                    }
                    "controlpath" => {
                        places.sockets.extend(said.path(value).map_err(failed)?);
                        places.shares = true;
                    }
                    "identityagent" => places.sockets.extend(said.path(value).map_err(failed)?),
                    key if ssh_names_a_login(key) => places.files.extend(said.path(value).map_err(failed)?),
                    _ => {}
                }
            }
            let Some(jumps) = said.one("proxyjump").filter(|jumps| *jumps != "none") else {
                return Ok(places);
            };
            // As `ssh` starts itself for the last of them, which then jumps over those before it.
            let (before, last) = match jumps.rsplit_once(',') {
                Some((before, last)) => (Some(before), last),
                None => (None, jumps),
            };
            let (user, at, jump_port) = jump(last);
            let mut args = Vec::new();
            for (option, value) in [("-l", user), ("-p", jump_port), ("-J", before)] {
                args.extend(value.iter().flat_map(|value| [option.to_string(), value.to_string()]));
            }
            args.extend([
                "-W".to_string(),
                format!("[{host}]:{port}"),
                "--".to_string(),
                at.to_string(),
            ]);
            to = (args, at.to_string());
        }
        Err(failed(format!(
            "your ssh settings jump over more than {JUMPS} hosts for {}",
            call.destination
        )))
    }

    fn ask(&self, args: &[String], reading: &Reading<'_>) -> Result<String, String> {
        self.said(&self.asking, args, reading)
    }

    /// What `ssh -G` says with `options` and `args`.
    fn said(&self, options: &[String], args: &[String], reading: &Reading<'_>) -> Result<String, String> {
        let out = crate::processes::command(&self.program)
            .args(options)
            .arg("-G")
            .args(args)
            .env_clear()
            .envs(reading.env)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("can't run ssh: {}", explain(&e)))?;
        match out.status.success() {
            true => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
            // It may quote a line of the settings, which the user knows.
            false => Err(format!(
                "your ssh doesn't accept its settings: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )),
        }
    }
}

/// How many hosts a way may go over.
const JUMPS: usize = 8;

/// A host to jump over, `[ssh://][user@]host[:port]`: its user, host, and port.
fn jump(spec: &str) -> (Option<&str>, &str, Option<&str>) {
    let spec = spec.strip_prefix("ssh://").unwrap_or(spec).trim_end_matches('/');
    let (user, at) = match spec.rsplit_once('@') {
        Some((user, at)) => (Some(user), at),
        None => (None, spec),
    };
    if let Some((host, rest)) = at.strip_prefix('[').and_then(|at| at.split_once(']')) {
        return (user, host, rest.strip_prefix(':'));
    }
    match at.split_once(':') {
        Some((host, port)) if !port.contains(':') => (user, host, Some(port)),
        Some(_) | None => (user, at, None),
    }
}

/// Whether `ssh` insists that only the user can write a file.
#[derive(Clone, Copy)]
enum Owner {
    User,
    Any,
}

/// The copies as they're made.
struct Copy<'a> {
    reading: &'a Reading<'a>,
    /// Each file read, with its copy; none for one that isn't there.
    files: BTreeMap<PathBuf, Option<PathBuf>>,
    relied_on: Vec<DepotRefusal>,
    marks: Vec<Mark>,
}

impl Copy<'_> {
    fn mark(&mut self, refused: Kind, setting: &str, place: Place) -> String {
        self.marks.push(Mark {
            refused,
            setting: setting.into(),
            place,
        });
        format!("{MARK}{}", self.marks.len() - 1)
    }

    /// Copies `file` and what it includes, relative names seen from `folder`; where the copy is.
    fn file(&mut self, file: &Path, folder: &Path, owner: Owner) -> Result<Option<PathBuf>, NotCopied> {
        if let Some(copied) = self.files.get(file) {
            return Ok(copied.clone());
        }
        // Also one that isn't there yet: an agent that may add it adds settings.
        self.relied_on.push(DepotRefusal::WritableSettings {
            file: file.to_path_buf(),
        });
        let unreadable =
            |e: std::io::Error| NotCopied::Failed(format!("can't read your ssh settings in {}: {e}", file.display()));
        let text = match std::fs::read(file) {
            Ok(text) => String::from_utf8_lossy(&text).into_owned(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.files.insert(file.to_path_buf(), None);
                return Ok(None);
            }
            Err(e) => return Err(unreadable(e)),
        };
        if let Owner::User = owner {
            use std::os::unix::fs::MetadataExt;
            let meta = std::fs::metadata(file).map_err(unreadable)?;
            let mine = [0, nix::unistd::getuid().as_raw()].contains(&meta.uid());
            if !mine || meta.mode() & 0o022 != 0 {
                let place = Place::File(file.to_path_buf());
                return Err(NotCopied::Refused(
                    Kind::SshSettingsFile,
                    "the permissions".into(),
                    place,
                ));
            }
        }
        // Known before what it includes, which may be itself: `ssh` then says so.
        let copied = self.reading.copies.join(format!("{}", self.files.len()));
        self.files.insert(file.to_path_buf(), Some(copied.clone()));
        let mut out = String::new();
        for (at, line) in text.lines().enumerate() {
            let place = Place::Line {
                file: file.to_path_buf(),
                line: at + 1,
            };
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let unread = |setting: &str| NotCopied::Refused(Kind::SshSettingsFile, setting.into(), place.clone());
            let name = |line: &str| -> String {
                line.trim_start_matches('"')
                    .chars()
                    .take_while(char::is_ascii_alphanumeric)
                    .collect()
            };
            let (key, value) = keyword(line).ok_or_else(|| unread(&name(line)))?;
            match key.as_str() {
                "host" => out.push_str(&format!("Host {value}\n")),
                "match" => {
                    let conditions = conditions(value).ok_or_else(|| unread("Match"))?;
                    out.push_str(&format!("Match {}\n", conditions.text));
                    if conditions.runs {
                        let mark = self.mark(Kind::MatchExec, "Match exec", place);
                        out.push_str(&format!("SendEnv {mark}\n"));
                    }
                }
                "include" => {
                    let mut copies = Vec::new();
                    for pattern in arguments(value).ok_or_else(|| unread("Include"))? {
                        // A variable, a class of letters, or another user's home.
                        let other = pattern.starts_with('~') && !pattern.starts_with("~/");
                        if pattern.contains(['%', '$', '[', '\\']) || other {
                            return Err(unread("Include"));
                        }
                        let pattern = match pattern.strip_prefix("~/") {
                            Some(rest) => self.reading.home.join(rest),
                            None => folder.join(&pattern),
                        };
                        for included in self.matching(&pattern) {
                            copies.extend(self.file(&included, folder, owner)?);
                        }
                    }
                    if !copies.is_empty() {
                        let copies: Vec<String> = copies.iter().map(|c| in_quotes(&c.to_string_lossy())).collect();
                        out.push_str(&format!("Include {}\n", copies.join(" ")));
                    }
                }
                key => match ssh_setting(key, value) {
                    SshSetting::Allowed | SshSetting::SharesConnection => out.push_str(&format!("{key} {value}\n")),
                    SshSetting::LeftOut => {}
                    SshSetting::Refused(kind) => {
                        let mark = self.mark(kind, &name(line), place);
                        // One of these counts only when it's the first that applies, so the mark takes its place.
                        let first = ["proxycommand", "knownhostscommand", "pkcs11provider"].contains(&key);
                        out.push_str(&format!("{} {mark}\n", if first { key } else { "SendEnv" }));
                    }
                },
            }
        }
        remembered::private(&copied, out.as_bytes())
            .map_err(|e| NotCopied::Failed(format!("{}: {e}", copied.display())))?;
        Ok(Some(copied))
    }

    /// The files `pattern` matches, in the order `ssh` takes them.
    fn matching(&mut self, pattern: &Path) -> Vec<PathBuf> {
        let mut found = vec![PathBuf::new()];
        for part in pattern.components() {
            let part = part.as_os_str().to_string_lossy().into_owned();
            if !part.contains(['*', '?']) {
                found.iter_mut().for_each(|path| path.push(&part));
                continue;
            }
            // An agent that may add a file there adds settings.
            self.relied_on.extend(
                found
                    .iter()
                    .map(|folder| DepotRefusal::WritableSettings { file: folder.clone() }),
            );
            let entries = found
                .iter()
                .filter_map(|folder| std::fs::read_dir(folder).ok())
                .flatten()
                .flatten();
            found = entries
                .filter(|entry| matches(&part, &entry.file_name().to_string_lossy()))
                .map(|entry| entry.path())
                .collect();
            found.sort();
        }
        found
    }
}

/// The conditions of a `Match` without what runs a program.
struct Conditions {
    text: String,
    /// Whether one ran a program (`exec`).
    runs: bool,
}

/// None for a condition Piton doesn't know.
fn conditions(value: &str) -> Option<Conditions> {
    let (mut kept, mut runs) = (Vec::new(), false);
    let mut words = arguments(value)?.into_iter();
    while let Some(word) = words.next() {
        let (name, joined) = match word.split_once('=') {
            Some((name, joined)) => (name, Some(joined.to_string())),
            None => (word.as_str(), None),
        };
        let plain = name.trim_start_matches('!').to_ascii_lowercase();
        match plain.as_str() {
            "all" | "canonical" | "final" if joined.is_none() => kept.push(name.to_string()),
            "host" | "originalhost" | "user" | "localuser" | "localnetwork" | "tagged" | "version" | "sessiontype"
            | "command" => {
                let argument = joined.or_else(|| words.next())?;
                kept.extend([name.to_string(), in_quotes(&argument)]);
            }
            "exec" => {
                joined.or_else(|| words.next())?;
                runs = true;
            }
            _ => return None,
        }
    }
    if kept.is_empty() {
        runs.then_some(())?;
        kept.push("all".into());
    }
    Some(Conditions {
        text: kept.join(" "),
        runs,
    })
}

/// A line's keyword, in lowercase, and the rest: `Port 22`, `Port=22`, `"Port" = 22`. None for what `ssh` wouldn't take either.
fn keyword(line: &str) -> Option<(String, &str)> {
    let blank = |c: char| c.is_ascii_whitespace();
    let (key, rest) = match line.strip_prefix('"') {
        Some(line) => line.split_once('"')?,
        None => line.split_at(line.find(|c: char| blank(c) || c == '=')?),
    };
    let rest = rest.trim_start_matches(blank);
    let rest = rest.strip_prefix('=').unwrap_or(rest).trim_matches(blank);
    let fine = !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric()) && !rest.is_empty();
    // One line stays one.
    (fine && !rest.contains(|c: char| c.is_control() && c != '\t')).then(|| (key.to_ascii_lowercase(), rest))
}

/// The arguments of a setting, as `ssh` splits them: quotes of both kinds, a backslash before one, and a comment's end.
fn arguments(value: &str) -> Option<Vec<String>> {
    let (mut words, mut word, mut quote) = (Vec::new(), None::<String>, None);
    let mut letters = value.chars().peekable();
    while let Some(letter) = letters.next() {
        match (quote, letter) {
            (_, '\\') => {
                let escaped =
                    letters.next_if(|next| ['\'', '"', '\\'].contains(next) || (quote.is_none() && *next == ' '));
                word.get_or_insert_default().push(escaped.unwrap_or('\\'));
            }
            (Some(open), letter) if letter == open => quote = None,
            (None, '"' | '\'') => {
                quote = Some(letter);
                word.get_or_insert_default();
            }
            (None, ' ' | '\t') => words.extend(word.take()),
            (None, '#') if word.is_none() => break,
            (_, letter) => word.get_or_insert_default().push(letter),
        }
    }
    quote.is_none().then_some(())?;
    words.extend(word);
    Some(words)
}

/// `word` as one argument of a setting.
fn in_quotes(word: &str) -> String {
    format!("\"{}\"", word.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Whether `name` matches `pattern` (`*`, `?`).
fn matches(pattern: &str, name: &str) -> bool {
    if name.starts_with('.') && !pattern.starts_with('.') {
        return false;
    }
    fn from(pattern: &[char], name: &[char]) -> bool {
        match (pattern, name) {
            ([], []) => true,
            (['*', rest @ ..], name) => (0..=name.len()).any(|at| from(rest, &name[at..])),
            (['?', rest @ ..], [_, name @ ..]) => from(rest, name),
            ([letter, rest @ ..], [first, name @ ..]) if letter == first => from(rest, name),
            _ => false,
        }
    }
    from(&pattern.chars().collect::<Vec<_>>(), &name.chars().collect::<Vec<_>>())
}

/// What `ssh -G` printed for `destination`.
struct Said<'a> {
    text: &'a str,
    destination: &'a str,
    home: &'a Path,
    env: &'a Env,
}

impl Said<'_> {
    fn one(&self, key: &str) -> Option<&str> {
        self.text
            .lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(' '))
    }

    /// `value` with each `${NAME}` as `ssh` has it.
    fn with_variables(&self, value: &str) -> Result<String, String> {
        let (mut out, mut rest) = (String::new(), value);
        while let Some((before, after)) = rest.split_once("${") {
            let known = after
                .split_once('}')
                .and_then(|(name, after)| Some((self.env.get(name)?, after)));
            let (variable, after) =
                known.ok_or_else(|| format!("Piton doesn't understand the path {value} in your ssh settings"))?;
            out.push_str(before);
            out.push_str(variable);
            rest = after;
        }
        Ok(out + rest)
    }

    /// A path as `ssh` uses it; none for `none`, and for the agent that's in `$SSH_AUTH_SOCK`.
    fn path(&self, value: &str) -> Result<Option<PathBuf>, String> {
        let value = value.trim().trim_matches('"');
        if ["none", "SSH_AUTH_SOCK", ""].contains(&value) {
            return Ok(None);
        }
        if let Some(variable) = value.strip_prefix('$').filter(|name| !name.starts_with('{')) {
            return Ok(self.env.get(variable).map(PathBuf::from));
        }
        let value = &self.with_variables(value)?;
        let mut path = String::new();
        let mut letters = value.chars();
        while let Some(letter) = letters.next() {
            if letter != '%' {
                path.push(letter);
                continue;
            }
            let (destination, home) = (self.destination, self.home.to_string_lossy());
            match letters.next() {
                Some('%') => path.push('%'),
                Some('d') => path.push_str(&home),
                Some('h') => path.push_str(self.one("hostname").unwrap_or_default()),
                Some('n') => path.push_str(destination.rsplit_once('@').map_or(destination, |(_, host)| host)),
                Some('p') => path.push_str(self.one("port").unwrap_or("22")),
                Some('r') => path.push_str(self.one("user").unwrap_or_default()),
                Some('u') => path.push_str(self.env.get("USER").map(String::as_str).unwrap_or_default()),
                Some('i') => path.push_str(&nix::unistd::getuid().to_string()),
                Some(_) | None => {
                    return Err(format!(
                        "Piton doesn't understand the path {value} in your ssh settings"
                    ));
                }
            }
        }
        Ok(Some(crate::config::expand_home(&path, self.home)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up home, with what `ssh` reads there.
    struct Home {
        _dir: tempfile::TempDir,
        root: PathBuf,
        env: Env,
    }

    impl Home {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(dir.path()).unwrap();
            for folder in ["home/.ssh", "etc"] {
                std::fs::create_dir_all(root.join(folder)).unwrap();
            }
            // macOS's own, whatever is installed besides.
            let env = [("PATH", "/usr/bin:/bin"), ("USER", "me")];
            Self {
                root,
                env: env.map(|(k, v)| (k.to_string(), v.to_string())).into(),
                _dir: dir,
            }
        }

        fn write(&self, name: &str, text: &str) -> PathBuf {
            let file = self.root.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, text).unwrap();
            file
        }

        fn open(&self, named: &Named, writable: &dyn Fn(&Path) -> bool) -> Result<Ssh, DepotRefusal> {
            self.reading(|reading| reading.ssh(named, writable, &failed))
        }

        fn reading<T>(&self, run: impl FnOnce(&Reading<'_>) -> T) -> T {
            run(&Reading {
                home: &self.root.join("home"),
                system: &self.root.join("etc"),
                copies: &self.root.join("copies"),
                found_by: &self.env,
                env: &self.env,
                server: "the server",
            })
        }

        fn places(&self, destination: &str, command: &str) -> Result<Places, DepotRefusal> {
            let ssh = self.open(&Named::Nothing, &|_| false)?;
            let call = Call {
                destination: destination.into(),
                port: None,
                command: command.into(),
            };
            self.reading(|reading| ssh.places(&call, reading, &failed))
        }
    }

    fn failed(message: String) -> DepotRefusal {
        DepotRefusal::Failed {
            checkout: "/app".into(),
            message,
        }
    }

    fn refused(result: Result<Places, DepotRefusal>) -> (Kind, String, Place) {
        match result {
            Err(DepotRefusal::Setup(SetupRefusal {
                kind, setting, place, ..
            })) => (kind, setting, place),
            other => panic!("{other:?}"),
        }
    }

    fn command(text: &str) -> Named {
        Named::Command {
            setting: "core.sshCommand",
            text: text.into(),
            place: Place::File("/me/.gitconfig".into()),
        }
    }

    const FETCH: &str = "git-upload-pack 'me/app.git'";
    const PUSH: &str = "git-receive-pack 'me/app.git'";

    /// Real `ssh` says the same for the user's own settings and for the copy: sections, tags, a second pass, includes, and
    /// 1Password's two forms.
    #[test]
    fn the_copy_says_what_the_users_settings_say() {
        let home = Home::new();
        let root = home.root.to_string_lossy().into_owned();
        // `~` in the user's own files is the real home for `ssh`, so the paths are written out.
        home.write(
            "home/.ssh/1Password/config",
            &format!("Match Host git.invalid\n  IdentitiesOnly yes\n  IdentityFile \"{root}/one password.pub\"\n"),
        );
        home.write("home/.ssh/conf.d/b.conf", "Host work\n  Port=2201\n");
        home.write("home/.ssh/conf.d/a.conf", "\"Host\" work\n\tPort = 2200 # first\n");
        home.write("home/.ssh/conf.d/.hidden.conf", "Port 9\n");
        let user = home.write(
            "home/.ssh/config",
            &format!(
                "Include {root}/home/.ssh/1Password/config\nInclude \"{root}/home/.ssh/conf.d/*.conf\" {root}/none\n\
                 Host work\n  HostName git.invalid\n  Tag w\nHost git.invalid !other\n  User first\n\
                 Match final tagged w\n  IdentityFile {root}/tagged\n  IdentitiesOnly yes\n\
                 Match localuser \"nobody here\"\n  Port 99\nMatch !host other user first\n  ServerAliveInterval 7\n\
                 Match command \"git-receive-pack*\"\n  IdentityFile {root}/push\n\
                 Match sessiontype exec originalhost=work\n  ConnectTimeout 8\n\
                 Match canonical all\n  Port 98\nMatch localnetwork 0.0.0.0/0\n  ConnectionAttempts 2\n\
                 Match localnetwork 203.0.113.0/24\n  RequiredRSASize 4096\nMatch version OpenSSH_1*\n  HostKeyAlias versioned\n\
                 Host *\n  IdentityAgent \"{root}/Group Containers/agent.sock\"\n  AddKeysToAgent yes\n  UseKeychain yes\n\
                 \x20 CertificateFile {root}/certificate\n  UserKnownHostsFile {root}/known \"{root}/known two\"\n"
            ),
        );
        let system = home.write("etc/ssh_config", "Port 7\nUser system\nHost *\n  SendEnv LANG LC_*\n");
        let both = home.write(
            "both",
            &format!(
                "BatchMode yes\nInclude \"{}\"\nInclude \"{}\"\n",
                user.display(),
                system.display()
            ),
        );
        let ssh = home.open(&Named::Nothing, &|_| false).unwrap();
        for (to, command) in [
            ("git@git.invalid", FETCH),
            ("git@git.invalid", PUSH),
            ("git.invalid", FETCH),
            ("work", FETCH),
            ("work", PUSH),
            ("other", FETCH),
        ] {
            let args = ["--".to_string(), to.to_string(), command.to_string()];
            let copy = home.reading(|reading| ssh.ask(&args, reading)).unwrap();
            let own = std::process::Command::new("/usr/bin/ssh")
                .arg("-F")
                .arg(&both)
                .arg("-G")
                .args(&args)
                .env_clear()
                .envs(&home.env)
                .output()
                .unwrap();
            assert!(own.status.success(), "{}", String::from_utf8_lossy(&own.stderr));
            let kept = |text: &str| -> Vec<String> {
                text.lines()
                    .filter(|line| !line.starts_with("sendenv "))
                    .map(str::to_string)
                    .collect()
            };
            assert_eq!(
                kept(&copy),
                kept(&String::from_utf8_lossy(&own.stdout)),
                "{to} {command}"
            );
        }
        let places = home.places("work", PUSH).unwrap();
        assert!(places.sockets.contains(&home.root.join("Group Containers/agent.sock")));
        for file in ["tagged", "push", "one password.pub", "certificate"] {
            assert!(places.files.contains(&home.root.join(file)), "{file}: {places:?}");
        }
        assert!(
            !home
                .places("work", FETCH)
                .unwrap()
                .files
                .contains(&home.root.join("push"))
        );
    }

    /// `~` in an include is the user's home.
    #[test]
    fn an_include_is_found_from_the_users_home() {
        let home = Home::new();
        home.write(
            "home/.ssh/1Password/config",
            "Match Host git.invalid\n  IdentityFile /one.pub\n",
        );
        home.write("home/.ssh/near", "Host git.invalid\n  IdentityFile /two\n");
        home.write("home/.ssh/config", "Include ~/.ssh/1Password/config\nInclude near\n");
        let places = home.places("git@git.invalid", FETCH).unwrap();
        assert_eq!(places.files, [PathBuf::from("/one.pub"), "/two".into()]);
    }

    /// What isn't known is refused where it applies, with its line, and nothing it names ever runs.
    #[test]
    fn an_unknown_setting_refuses_where_it_applies() {
        let home = Home::new();
        let ran = home.root.join("ran");
        let program = home.write("mark", &format!("#!/bin/sh\ntouch '{}'\n", ran.display()));
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let program = program.to_string_lossy();
        let config = home.root.join("home/.ssh/config");
        for (line, kind, setting) in [
            (format!("ProxyCommand {program} %h"), Kind::ProxyCommand, "ProxyCommand"),
            (
                format!("\"proxycommand\"={program}"),
                Kind::ProxyCommand,
                "proxycommand",
            ),
            (
                format!("KnownHostsCommand {program}"),
                Kind::SshSetting,
                "KnownHostsCommand",
            ),
            (format!("LocalCommand {program}"), Kind::SshSetting, "LocalCommand"),
            (format!("PKCS11Provider {program}"), Kind::HardwareKey, "PKCS11Provider"),
            (
                format!("SecurityKeyProvider {program}"),
                Kind::HardwareKey,
                "SecurityKeyProvider",
            ),
            ("NobodyKnowsThis yes".into(), Kind::SshSetting, "NobodyKnowsThis"),
        ] {
            home.write("home/.ssh/config", &format!("# one\nHost git.invalid\n  {line}\n"));
            let place = Place::Line {
                file: config.clone(),
                line: 3,
            };
            assert_eq!(
                refused(home.places("git.invalid", FETCH)),
                (kind, setting.into(), place),
                "{line}"
            );
            home.places("other", FETCH)
                .unwrap_or_else(|e| panic!("{line} for another host: {e}"));
        }
        // The first one counts, as for `ssh`.
        home.write(
            "home/.ssh/config",
            "Host git.invalid\n  ProxyCommand none\nHost *\n  ProxyCommand x\n",
        );
        home.places("git.invalid", FETCH).unwrap();
        home.write(
            "home/.ssh/config",
            "Host git.invalid\n  ProxyJump none\nHost *\n  ProxyCommand x\n",
        );
        // This one doesn't turn the other off, for `ssh` either.
        for host in ["git.invalid", "other"] {
            assert_eq!(refused(home.places(host, FETCH)).0, Kind::ProxyCommand, "{host}");
        }
        // A program in a condition runs as soon as `ssh` is asked.
        for (condition, applies) in [
            (format!("exec \"{program}\""), true),
            (format!("!exec={program}"), true),
            (format!("host git.invalid exec \"{program}\""), true),
            (format!("host other exec \"{program}\""), false),
            (format!("final exec {program} tagged none"), false),
            (format!("command git-receive* exec {program}"), false),
        ] {
            home.write("home/.ssh/config", &format!("Match {condition}\n  User x\n"));
            match (applies, home.places("git.invalid", FETCH)) {
                (true, result) => assert_eq!(refused(result).0, Kind::MatchExec, "{condition}"),
                (false, result) => drop(result.unwrap_or_else(|e| panic!("{condition}: {e}"))),
            }
        }
        let pushed = home.places("git.invalid", PUSH);
        assert_eq!(refused(pushed).0, Kind::MatchExec, "only for a push");
        assert!(!ran.exists(), "nothing ran");

        for doubt in [
            "Include ${X}/a",
            "Include %d/a",
            "Include [ab]",
            "Match nobody x",
            "Match host",
            "Port",
            "Include \"open",
        ] {
            home.write("home/.ssh/config", &format!("Host other\n  {doubt}\n"));
            assert_eq!(
                refused(home.places("git.invalid", FETCH)).0,
                Kind::SshSettingsFile,
                "{doubt}"
            );
        }
        for fine in [
            "ProxyCommand none",
            "PermitLocalCommand no",
            "ForwardAgent yes",
            "SetEnv A=b",
            "LogLevel DEBUG",
        ] {
            home.write("home/.ssh/config", &format!("{fine}\n"));
            home.places("git.invalid", FETCH)
                .unwrap_or_else(|e| panic!("{fine}: {e}"));
        }
    }

    /// Every host on the way counts, as `ssh` asks for it.
    #[test]
    fn each_jump_is_looked_at() {
        let home = Home::new();
        home.write(
            "home/.ssh/config",
            "Host inner\n  ProxyJump me@gate:2200,last\n  IdentityFile /inner\nHost last\n  ProxyJump unused\n  IdentityFile \
             /last\nMatch originalhost gate user me\n  IdentityFile /gate\nHost unused\n  ProxyCommand x\n",
        );
        let places = home.places("git@inner", FETCH).unwrap();
        assert_eq!(places.files, [PathBuf::from("/inner"), "/last".into(), "/gate".into()]);
        // Without a way given, the host's own counts.
        assert_eq!(refused(home.places("last", FETCH)).0, Kind::ProxyCommand);
        home.write(
            "home/.ssh/config",
            "Host inner\n  ProxyJump round\nHost round\n  ProxyJump inner\n",
        );
        assert!(
            home.places("inner", FETCH)
                .unwrap_err()
                .to_string()
                .contains("jump over more than")
        );
        assert_eq!(jump("ssh://me@[::1]:22"), (Some("me"), "::1", Some("22")));
        assert_eq!(jump("gate"), (None, "gate", None));
    }

    /// A connection the user shares isn't used, also not by the `ssh` of a jump, and its socket is among what's closed.
    #[test]
    fn a_shared_connection_is_closed_and_not_used() {
        let home = Home::new();
        home.write(
            "home/.ssh/config",
            "Host shared\n  ControlMaster auto\n  ControlPath /a/%h-%p\n  ControlPersist 10m\n",
        );
        let places = home.places("shared", FETCH).unwrap();
        assert!(
            places.shares && places.sockets.contains(&"/a/shared-22".into()),
            "{places:?}"
        );
        assert!(!home.places("other", FETCH).unwrap().shares);
        for (named, host) in [
            (Named::Nothing, "shared"),
            (command("ssh -o ControlPath=/a/b -oControlMaster=auto"), "other"),
        ] {
            let ssh = home.open(&named, &|_| false).unwrap();
            let args = ["--".to_string(), host.to_string()];
            let (used, asked) = home.reading(|reading| {
                let used = ssh.said(&ssh.args, &args, reading).unwrap();
                (used, ssh.ask(&args, reading).unwrap())
            });
            assert!(
                !used.contains("controlpath") && used.contains("controlmaster false"),
                "{used}"
            );
            assert!(asked.contains("controlpath /a/"), "{asked}");
            assert!(!ssh.setting().contains("/a/"), "{}", ssh.setting());
        }
    }

    #[test]
    fn only_known_commands_pass() {
        let home = Home::new();
        home.write("mine", "Host git.invalid\n  User mine\n");
        home.write("home/.ssh/config", "User not-read\n");
        let mine = home.root.join("mine");
        for fine in [
            "ssh",
            "/usr/bin/ssh -i ~/.ssh/work -o IdentitiesOnly=yes -4",
            "ssh -p2222 -l me -oBatchMode=yes -o 'Port 22' -o ForwardAgent=yes",
            "ssh -i $HOME/.ssh/work",
            "ssh -F none",
        ] {
            home.open(&command(fine), &|_| false)
                .unwrap_or_else(|e| panic!("{fine}: {e}"));
        }
        let ssh = home
            .open(&command(&format!("ssh -F '{}' -i '/a b'", mine.display())), &|_| false)
            .unwrap();
        let said = home
            .reading(|r| ssh.ask(&["--".into(), "git.invalid".into()], r))
            .unwrap();
        assert!(
            said.contains("\nuser mine\n") || said.starts_with("user mine\n") || said.contains("user mine"),
            "{said}"
        );
        assert!(
            ssh.setting().ends_with("'-i' '/a b'") && !ssh.setting().contains("mine"),
            "{}",
            ssh.setting()
        );
        for other in [
            "sshpass -p made-up ssh",
            "made-up",
            "/me/bin/wrapper",
            "ssh made-up",
            "ssh -o ProxyCommand=x",
            "ssh -o sunflower",
            "ssh -E log",
            "ssh -i $(cat x)",
            "ssh; x",
            "ssh -i",
            "ssh 'open",
            "",
        ] {
            match home.open(&command(other), &|_| false) {
                Err(DepotRefusal::Setup(refusal)) => {
                    assert_eq!(refusal.kind, Kind::SshCommand, "{other}");
                    assert!(!refusal.to_string().contains("made-up"), "{refusal}");
                }
                result => panic!("{other}: {result:?}"),
            }
        }
        let gone = home
            .open(&command("ssh -F /nowhere/settings"), &|_| false)
            .unwrap_err()
            .to_string();
        assert!(
            gone.contains("core.sshCommand") && gone.contains("/nowhere/settings"),
            "{gone}"
        );
        // Another program of that name.
        let wrapper = home.write("bin/ssh", "#!/bin/sh\n");
        let named = Named::Program {
            text: wrapper.to_string_lossy().into_owned(),
        };
        let result = home.open(&named, &|_| false);
        assert!(
            matches!(&result, Err(DepotRefusal::Setup(r)) if r.kind == Kind::SshProgram),
            "{result:?}"
        );
    }

    /// Settings an agent may write aren't used, also where there's no file yet.
    #[test]
    fn settings_agents_may_write_are_refused() {
        let home = Home::new();
        let shared = home.root.join("shared");
        std::fs::create_dir(&shared).unwrap();
        home.write("home/.ssh/config", &format!("Include {}/*.conf\n", shared.display()));
        let agents = |file: &Path| file.starts_with(&shared);
        let refusal = home.open(&Named::Nothing, &agents).unwrap_err();
        assert_eq!(refusal, DepotRefusal::WritableSettings { file: shared.clone() });
        home.write("home/.ssh/config", &format!("Include {}/later\n", shared.display()));
        let refusal = home.open(&Named::Nothing, &agents).unwrap_err();
        assert_eq!(
            refusal,
            DepotRefusal::WritableSettings {
                file: shared.join("later")
            }
        );
        // By everyone.
        use std::os::unix::fs::PermissionsExt;
        let config = home.write("home/.ssh/config", "Port 1\n");
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert_eq!(refused(home.places("x", FETCH)).0, Kind::SshSettingsFile);
    }

    #[test]
    fn a_setting_is_split_as_ssh_does() {
        assert_eq!(
            arguments(r#"a "b c" 'd "e' f\ g "h\"i" j\k # l"#).unwrap(),
            ["a", "b c", "d \"e", "f g", "h\"i", "j\\k"]
        );
        assert_eq!(arguments("\"open"), None);
        assert_eq!(arguments(&in_quotes("a\\b \"c\"")).unwrap(), ["a\\b \"c\""]);
        for (pattern, name, fits) in [
            ("*.conf", "a.conf", true),
            ("*.conf", "a.txt", false),
            ("*", ".hidden", false),
            ("?-*", "1-x", true),
        ] {
            assert_eq!(matches(pattern, name), fits, "{pattern} {name}");
        }
    }
}
