//! What the user's Git signs in with for a depot's remotes, found before anything of the project runs, so it can be kept
//! from what does. Only setups Piton knows are used (`setups.rs`), and the depot's Git gets them in Piton's own words. The
//! answers stay in memory: they're compared, never printed, stored, or passed on.

use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use super::{
    Address, Depot, DepotRefusal,
    address::Transport,
    check_closed, programs, remembered,
    settings::{self, Setting},
    setups::{Helper, Kind, Outcome, SetupRefusal},
    ssh::{Call, Reading},
};
use crate::{
    launch::Env,
    processes::{
        open_files::explain,
        output::{Finished, finished, finished_within},
    },
    project::{
        passed_on::PassedOn,
        remote::{host_of, short_ssh},
    },
};

/// How long a credential helper may take to answer: it can be asking the user.
const PATIENCE: Duration = Duration::from_secs(30);

/// What the login is for: only what it runs has to be a setup Piton knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Fetch,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "submitting through the daemon (#1171) is its caller")
    )]
    Push,
}

/// The logins for one project's remotes.
#[derive(Default)]
pub struct Login {
    /// Sockets that sign in for whoever connects, besides the usual ones: SSH agents and Git's credential cache.
    pub sockets: Vec<PathBuf>,
    /// Files with a login, besides the usual ones.
    pub files: Vec<PathBuf>,
    /// What signs in and where it's set, which agents mustn't write either.
    pub relied_on: Vec<DepotRefusal>,
    /// The helpers that were asked, with what they answered.
    asked: Vec<Asked>,
    /// The environment they answered in.
    env: Env,
}

/// Starts a program with arguments and an environment of its own.
pub type Start<'a> = dyn Fn(&Path, &[String], &Env) -> Result<Command, String> + 'a;

/// One question to one helper.
struct Asked {
    helper: Helper,
    server: String,
    /// What Git says to it: the protocol, the host, and what the user's settings add.
    about: String,
    /// What it's about for the user: each address it was asked for.
    urls: Vec<String>,
    /// The submodule it's asked for, when it's for no address of the project itself.
    submodule: Option<String>,
    /// An error when it ended in a way that says nothing.
    answer: Result<Option<String>, DepotRefusal>,
}

impl Asked {
    /// The helper, for a refusal.
    fn subject(&self) -> String {
        let (name, server) = (self.helper.name(), &self.server);
        match &self.submodule {
            Some(submodule) => format!("your credential helper `{name}` for the submodule {submodule} at {server}"),
            None => format!("your credential helper `{name}` for {server}"),
        }
    }
}

/// Without the answers.
impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Login")
            .field("sockets", &self.sockets)
            .field("files", &self.files)
            .field("answered", &self.answers().count())
            .finish()
    }
}

/// The user's credential helper gives its login to what runs in a clone too.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Reachable {
    #[error("{}", Kind::HelperAnswersAgents.message(helper))]
    Answered { helper: String },
    #[error("can't tell whether {helper} gives its login inside the sandbox: {message}")]
    Unknown { helper: String, message: String },
}

impl Login {
    /// What the helpers answered, for taking it out of an environment.
    pub fn answers(&self) -> impl Iterator<Item = &str> {
        self.asked
            .iter()
            .filter_map(|asked| asked.answer.as_ref().ok()?.as_deref())
    }

    /// Asks each helper again where a clone's Git runs, with `start` starting a program there in an environment: none may
    /// give any login, the same or another, and each has to end in a way that's known to mean that.
    pub fn check_closed(&self, start: &Start<'_>) -> Result<(), Reachable> {
        for asked in &self.asked {
            let Asked { helper, about, .. } = asked;
            let unknown = |message: String| Reachable::Unknown {
                helper: asked.subject(),
                message,
            };
            let command = start(helper.program(), &get(helper), &self.env).map_err(unknown)?;
            match ask(helper, command, about).map_err(unknown)? {
                Outcome::None | Outcome::Closed => {}
                Outcome::Login(_) => {
                    return Err(Reachable::Answered {
                        helper: asked.subject(),
                    });
                }
            }
        }
        Ok(())
    }
}

/// `helper`'s arguments to give a login.
fn get(helper: &Helper) -> Vec<String> {
    let mut args = helper.args();
    args.push("get".into());
    args
}

/// Runs `helper` as `command`, asked `about` a login.
fn ask(helper: &Helper, command: Command, about: &str) -> Result<Outcome, String> {
    ask_within(helper, command, about, PATIENCE)
}

fn ask_within(helper: &Helper, mut command: Command, about: &str, limit: Duration) -> Result<Outcome, String> {
    let mut child = command
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("can't run it: {}", explain(&e)))?;
    if let Some(mut stdin) = child.stdin.take() {
        // It may have failed already, and then says so by its status.
        let _ = stdin.write_all(format!("{about}\n").as_bytes());
    }
    match finished_within(child, limit).map_err(|e| format!("its answer can't be read: {e}"))? {
        Finished::Ended(out) => {
            let said = |said: &[u8]| String::from_utf8_lossy(said).into_owned();
            helper.outcome(out.status.code(), &said(&out.stdout), &said(&out.stderr))
        }
        Finished::Late => Err(format!("it gave no answer for {}s", limit.as_secs())),
    }
}

/// The settings about `http` the depot's Git gets: how to reach a server, and a client's certificate by its path.
const HTTP: PassedOn = PassedOn {
    nothing: &[
        "curloptresolve",
        "useragent",
        "followredirects",
        "lowspeedlimit",
        "lowspeedtime",
        "maxrequests",
        "maxretries",
        "maxretrytime",
        "minsessions",
        "postbuffer",
        "proxy",
        "proxysslverify",
        "sslbackend",
        "sslcipherlist",
        "sslverify",
        "sslversion",
        "version",
    ],
    files: &["pinnedpubkey", "proxysslcainfo", "sslcainfo", "sslcapath"],
    logins: &["sslcert", "sslkey"],
};

/// Those with a login in them, or one that may be.
const HTTP_LOGINS: [&str; 2] = ["extraheader", "cookiefile"];

/// The settings about Git LFS it gets: where files are, which ones, and limits. Each may be for one address.
const LFS: PassedOn = PassedOn {
    nothing: &[
        "access",
        "activitytimeout",
        "basictransfersonly",
        "batch",
        "concurrenttransfers",
        "contenttype",
        "dialtimeout",
        "fetchexclude",
        "fetchinclude",
        "fetchrecentalways",
        "keepalive",
        "locksverify",
        "sshtransfer",
        "tlstimeout",
        "maxretries",
        "maxretrydelay",
        "maxverifies",
        "enablehrefrewrite",
        "tustransfers",
    ],
    files: &[],
    logins: &[],
};

/// Others that are about reaching a remote. (`core.gitProxy` is for `git://` alone, which is refused.)
const OTHERS: PassedOn = PassedOn {
    nothing: &[
        "core.compression",
        "protocol.version",
        "transfer.fsckobjects",
        "fetch.fsckobjects",
    ],
    files: &[],
    logins: &[],
};

/// The last part of a key: `helper` of `credential.https://example.com.helper`.
fn name(key: &str) -> &str {
    key.rsplit('.').next().unwrap_or(key)
}

/// A server and what comes after it in `url`, as Git gives them to `ssh`.
struct SshAddress {
    destination: String,
    port: Option<String>,
    path: String,
}

fn ssh_address(url: &str) -> SshAddress {
    let (authority, path) = match url.split_once("://") {
        Some((_, rest)) => {
            let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            // `/~me/app` is in that user's home.
            let path = path
                .strip_prefix('/')
                .filter(|path| path.starts_with('~'))
                .unwrap_or(path);
            (decoded(authority), decoded(path))
        }
        None => {
            let (authority, path) = short_ssh(url).unwrap_or((url, ""));
            (authority.to_string(), path.to_string())
        }
    };
    let (user, host) = match authority.rsplit_once('@') {
        Some((user, host)) => (format!("{user}@"), host),
        None => (String::new(), authority.as_str()),
    };
    let numbers = |port: &&str| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
    // `[::1]:22`, `host:22`
    let (host, port) = match host.strip_prefix('[').and_then(|host| host.split_once(']')) {
        Some((host, rest)) => (host, rest.strip_prefix(':').filter(numbers)),
        None => match host.rsplit_once(':') {
            Some((host, port)) => (host, Some(port).filter(numbers)),
            None => (host, None),
        },
    };
    SshAddress {
        destination: format!("{user}{host}"),
        port: port.map(str::to_string),
        path,
    }
}

/// `text` of a URL without its `%20`.
fn decoded(text: &str) -> String {
    let mut out = Vec::new();
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        let mut ahead = bytes.clone();
        let digit = |b: Option<u8>| (b? as char).to_digit(16);
        match (byte, digit(ahead.next()), digit(ahead.next())) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                bytes = ahead;
            }
            _ => out.push(byte),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Depot {
    /// Finds what the user's Git signs in with for `operation`, and gives it to the depot's Git. Nothing of the user's runs
    /// but the helpers and `ssh` programs Piton knows, and nothing at all that an agent may write, as `writable` says.
    /// A submodule's refusal is kept with it, for when the branch has it fetched; its setup never reaches the depot's Git.
    /// What was asked for it stays in the login all the same: its answers are kept from the clone like any other.
    pub fn login(
        &mut self,
        home: &Path,
        writable: &dyn Fn(&Path) -> bool,
        operation: Operation,
    ) -> Result<Login, DepotRefusal> {
        super::still(&self.source)?;
        let own = self.addresses_for(operation);
        let modules: Vec<(String, Address)> = match operation {
            Operation::Fetch => {
                let usable = |(name, address): (&String, &Result<Address, DepotRefusal>)| {
                    Some((name.clone(), address.as_ref().ok()?.clone()))
                };
                self.submodules.addresses.iter().filter_map(usable).collect()
            }
            // It fetches no submodule.
            Operation::Push => Vec::new(),
        };
        let with = |modules: &[(String, Address)]| -> Vec<Address> {
            let mut all = own.clone();
            for (_, address) in modules {
                if !all.contains(address) {
                    all.push(address.clone());
                }
            }
            all
        };
        // One for every try, so each helper is asked once, and whatever was found is closed to the clone.
        let mut login = Login {
            env: self.env.clone(),
            ..Login::default()
        };
        let settled = match self.sign_in(&with(&modules), home, writable, operation, &mut login) {
            Ok(settled) => settled,
            Err(refusal) if modules.is_empty() => return Err(refusal),
            // Each alone, to tell which of them it is. The project's own addresses have to be fine.
            Err(_) => {
                self.sign_in(&own, home, writable, operation, &mut login)?;
                let mut usable = Vec::new();
                for (name, address) in &modules {
                    let alone = std::slice::from_ref(address);
                    match self.sign_in(alone, home, writable, operation, &mut login) {
                        Ok(_) => usable.push((name.clone(), address.clone())),
                        Err(refusal) => drop(self.submodules.addresses.insert(name.clone(), Err(refusal))),
                    }
                }
                self.sign_in(&with(&usable), home, writable, operation, &mut login)?
            }
        };
        for asked in &mut login.asked {
            let is_for = |address: &Address| address.network().is_some_and(|url| asked.urls.iter().any(|u| u == url));
            if !own.iter().any(is_for) {
                let submodule = modules.iter().find(|(_, address)| is_for(address));
                asked.submodule = submodule.map(|(name, _)| name.clone());
            }
        }
        let text = settings::render(&settled)?;
        remembered::private(&self.settings, text.as_bytes()).map_err(|e| self.failed(e.to_string()))?;
        Ok(login)
    }

    /// Finds what signs in at `addresses`, into `login`, and the settings that have the depot's Git use it.
    fn sign_in(
        &mut self,
        addresses: &[Address],
        home: &Path,
        writable: &dyn Fn(&Path) -> bool,
        operation: Operation,
        login: &mut Login,
    ) -> Result<Vec<Setting>, DepotRefusal> {
        self.shares = false;
        let (mut web, mut ssh) = (Vec::new(), Vec::new());
        for address in addresses {
            match address {
                Address::Network {
                    url,
                    by: Transport::Web,
                } => web.push(url.clone()),
                Address::Network {
                    url,
                    by: Transport::Ssh,
                } => ssh.push(url.clone()),
                Address::Folder { .. } => {}
            }
        }
        self.check_settings(&web)?;
        let mut settled: Vec<Setting> = self.users.iter().filter(|s| passes(s)).cloned().collect();
        login.files.extend(self.named_logins(&settled)?);
        settled.extend(self.helpers(&web, home, writable, login)?);
        if !ssh.is_empty() {
            settled.extend(self.ssh(&ssh, writable, operation, login)?);
        }
        Ok(settled)
    }

    /// The files that the settings about `http` among `settled` sign in with, wherever Git says they are: it knows more
    /// ways to write a path than `~/`. For every server they're set for.
    fn named_logins(&self, settled: &[Setting]) -> Result<Vec<PathBuf>, DepotRefusal> {
        let names = |s: &&Setting| s.key.starts_with("http.") && HTTP.logins.contains(&name(&s.key));
        let naming: Vec<Setting> = settled.iter().filter(names).cloned().collect();
        if naming.is_empty() {
            return Ok(Vec::new());
        }
        let args = ["config", "--global", "--type=path", "-z", "--get-regexp", r"^http\."];
        let said = self.with_settings(&naming, &or_none, &args)?;
        // `<key>\n<path>\0`. One that isn't absolute is no file of the user's: the depot's Git looks for it in the depot.
        let paths = said.split('\0').filter_map(|entry| entry.split_once('\n'));
        Ok(paths
            .map(|(_, path)| PathBuf::from(path))
            .filter(|path| path.is_absolute())
            .collect())
    }

    fn failed(&self, message: String) -> DepotRefusal {
        DepotRefusal::Failed {
            checkout: self.source.path().to_path_buf(),
            message,
        }
    }

    /// Where `operation` may sign in, submodules aside. A push uploads large files also where no checkout uses Git LFS.
    fn addresses_for(&self, operation: Operation) -> Vec<Address> {
        let (push, large): (&[Address], _) = match operation {
            Operation::Fetch => (&[], self.large_files.at_checkout),
            Operation::Push => (&self.push, true),
        };
        let for_it = |key: &str| match operation {
            Operation::Fetch => !key.ends_with("pushurl"),
            Operation::Push => true,
        };
        let large_files = self
            .large_files
            .addresses
            .iter()
            .filter(|(key, _)| large && for_it(key));
        let mut all: Vec<Address> = Vec::new();
        for address in std::iter::once(&self.origin)
            .chain(push)
            .cloned()
            .chain(large_files.filter_map(|(_, url)| Address::parse(url, self.source.path()).ok()))
        {
            if !all.contains(&address) {
                all.push(address);
            }
        }
        all
    }

    pub(super) fn refusal(&self, url: &str, kind: Kind, setting: &Setting) -> DepotRefusal {
        DepotRefusal::Setup(SetupRefusal {
            server: host_of(url).unwrap_or_else(|| "the remote".into()),
            kind,
            setting: setting.key.clone(),
            place: settings::place(&self.listed, setting),
        })
    }

    /// Runs Git with `settings` alone, in a file that's removed again.
    fn with_settings(
        &self,
        settings: &[Setting],
        run: &dyn Fn(Command) -> Result<String, String>,
        args: &[&str],
    ) -> Result<String, DepotRefusal> {
        let file = self.settings.with_file_name("asking");
        let text = settings::render(settings)?;
        remembered::private(&file, text.as_bytes()).map_err(|e| self.failed(e.to_string()))?;
        let mut command = crate::project::git::own(&self.git, &self.repository, &file, &self.env);
        command.args(args);
        let said = run(command).map_err(|e| self.failed(e));
        let _ = std::fs::remove_file(&file);
        said
    }

    /// Refuses a setting with a login in it, when it applies to one of `web`.
    fn check_settings(&self, web: &[String]) -> Result<(), DepotRefusal> {
        let http: Vec<&Setting> = self.users.iter().filter(|s| s.key.starts_with("http.")).collect();
        if http.iter().any(|s| may_hold_a_login(s)) {
            // Which section counts for an address is Git's to say. It's told only which setting it is.
            let numbered: Vec<Setting> = http
                .iter()
                .enumerate()
                .map(|(at, s)| Setting {
                    key: s.key.clone(),
                    value: Some(at.to_string()),
                })
                .collect();
            for url in web {
                let applies = self.with_settings(
                    &numbered,
                    &or_none,
                    &["config", "--global", "--get-urlmatch", "http", url],
                )?;
                let applying = applies
                    .lines()
                    .filter_map(|line| line.rsplit_once(' ')?.1.parse::<usize>().ok());
                if let Some(setting) = applying.filter_map(|at| http.get(at)).find(|s| may_hold_a_login(s)) {
                    return Err(self.refusal(url, Kind::LoginInASetting, setting));
                }
            }
        }
        Ok(())
    }

    /// Asks the helpers that apply to each of `web`, and the settings that name them for the depot's Git.
    fn helpers(
        &self,
        web: &[String],
        home: &Path,
        writable: &dyn Fn(&Path) -> bool,
        login: &mut Login,
    ) -> Result<Vec<Setting>, DepotRefusal> {
        let credentials: Vec<&Setting> = self.users.iter().filter(|s| s.key.starts_with("credential.")).collect();
        let is_helper = |s: &Setting| name(&s.key) == "helper";
        let own = PathBuf::from(self.local(&["--exec-path"]).map_err(|e| self.failed(e))?);
        // Git says which helpers it would ask, in which order, and about what: each is one of Piton's that only says so.
        let telling: Vec<Setting> = credentials
            .iter()
            .enumerate()
            .map(
                |(at, s)| match is_helper(s) && s.value.as_deref().is_some_and(|value| !value.is_empty()) {
                    true => Setting {
                        key: s.key.clone(),
                        value: Some(format!("!echo piton-helper {at} >&2; cat >&2; :")),
                    },
                    false => (*s).clone(),
                },
            )
            .filter(|s| ["helper", "username", "usehttppath"].contains(&name(&s.key)))
            .collect();
        let mut known: std::collections::BTreeMap<usize, Helper> = Default::default();
        for url in web {
            let server = host_of(url).unwrap_or_else(|| "the remote".into());
            let run = |command| telling_helpers(command, url);
            let said = self.with_settings(&telling, &run, &["-c", "core.askPass=", "credential", "fill"])?;
            for part in said.split("piton-helper ").skip(1) {
                let (at, rest) = part.split_once('\n').unwrap_or((part, ""));
                let found = at
                    .parse::<usize>()
                    .ok()
                    .and_then(|at| Some((at, *credentials.get(at)?)));
                let Some((at, setting)) = found else {
                    return Err(self.failed("Git doesn't say which credential helpers it asks".into()));
                };
                let value = setting.value.as_deref().unwrap_or_default();
                let helper = Helper::parse(value, &own, &self.found_by, home)
                    .ok_or_else(|| self.refusal(url, Kind::Helper, setting))?;
                let program = programs::relied_on(&format!("`{}`", setting.key), helper.program());
                check_closed(&program, writable)?;
                match &helper {
                    Helper::Gh { program } => drop(programs::judged("gh", program.clone(), writable)?),
                    // From the folder of the Git that was looked at.
                    Helper::Osxkeychain { program } | Helper::Store { program, .. } | Helper::Cache { program, .. } => {
                        match programs::kind(program) {
                            programs::Kind::Compiled => {}
                            programs::Kind::Apples | programs::Kind::Other => {
                                return Err(DepotRefusal::StandIn { file: program.clone() });
                            }
                        }
                    }
                }
                let places = match &helper {
                    Helper::Osxkeychain { .. } | Helper::Gh { .. } => (None, None),
                    Helper::Store { file, .. } => (file.clone(), None),
                    Helper::Cache { socket, .. } => (None, socket.clone()),
                };
                login.files.extend(places.0);
                login.sockets.extend(places.1);
                login.relied_on.extend(program);
                known.insert(at, helper.clone());
                let about: String = rest
                    .lines()
                    .take_while(|line| is_said(line))
                    .map(|line| format!("{line}\n"))
                    .collect();
                if let Some(asked) = login.asked.iter_mut().find(|a| a.helper == helper && a.about == about) {
                    asked.urls.push(url.clone());
                    asked.answer.clone()?;
                    continue;
                }
                let mut command = crate::processes::command(helper.program());
                command.args(get(&helper)).env_clear().envs(&self.env);
                let failed = |e: String| self.failed(format!("your credential helper for {server} failed: {e}"));
                let answer = match ask(&helper, command, &about) {
                    Ok(Outcome::Login(answer)) => Ok(Some(answer)),
                    Ok(Outcome::None) => Ok(None),
                    Ok(Outcome::Closed) => Err(failed("it may not read where it keeps its login".into())),
                    Err(e) => Err(failed(e)),
                };
                login.asked.push(Asked {
                    helper,
                    server: server.clone(),
                    about,
                    urls: vec![url.clone()],
                    submodule: None,
                    answer: answer.clone(),
                });
                answer?;
            }
        }
        // In their order, with the empty ones that drop those before them. One that applies nowhere here is left out.
        Ok(credentials
            .iter()
            .enumerate()
            .filter_map(|(at, s)| match (is_helper(s), s.value.as_deref()) {
                (true, None | Some("")) => Some((*s).clone()),
                (true, Some(_)) => Some(Setting {
                    key: s.key.clone(),
                    value: Some(known.get(&at)?.setting()),
                }),
                (false, _) => ["username", "usehttppath"]
                    .contains(&name(&s.key))
                    .then(|| (*s).clone()),
            })
            .collect())
    }

    /// Looks at what `ssh` uses for each of `urls` and each command `operation` runs there, and the setting that has the
    /// depot's Git run it that way.
    fn ssh(
        &mut self,
        urls: &[String],
        writable: &dyn Fn(&Path) -> bool,
        operation: Operation,
        login: &mut Login,
    ) -> Result<Vec<Setting>, DepotRefusal> {
        let source = self.source.path().to_path_buf();
        let failed = |message: String| DepotRefusal::Failed {
            checkout: source.clone(),
            message,
        };
        // `ssh` takes its home from the system's list of users, whatever `$HOME` says.
        let home = crate::config::home();
        let copies = self.settings.with_file_name("ssh");
        let servers: Vec<String> = urls
            .iter()
            .map(|url| host_of(url).unwrap_or_else(|| "the remote".into()))
            .collect();
        let reading = Reading {
            home: &home,
            system: Path::new("/etc/ssh"),
            copies: &copies,
            found_by: &self.found_by,
            env: &self.env,
            server: servers.first().map_or("the remote", String::as_str),
        };
        let ssh = reading.ssh(&self.named, writable, &failed)?;
        login.relied_on.extend(ssh.relied_on.iter().cloned());
        let mut shares = false;
        for (url, server) in urls.iter().zip(&servers) {
            let address = ssh_address(url);
            for command in self.commands(url, &address.path, operation) {
                let call = Call {
                    destination: address.destination.clone(),
                    port: address.port.clone(),
                    command,
                };
                let places = ssh.places(&call, &Reading { server, ..reading }, &failed)?;
                login.sockets.extend(places.sockets);
                login.files.extend(places.files);
                shares |= places.shares;
            }
        }
        self.shares = shares;
        let set = |key: &str, value: String| Setting {
            key: key.into(),
            value: Some(value),
        };
        Ok(vec![
            set("core.sshcommand", ssh.setting()),
            set("ssh.variant", "ssh".into()),
        ])
    }

    /// What the server at `url` is asked to run for `operation`, as Git and Git LFS write it.
    fn commands(&self, url: &str, path: &str, operation: Operation) -> Vec<String> {
        // Git quotes it always, Git LFS when it has to.
        let quoted = format!("'{}'", path.replace('\'', "'\\''").replace('!', "'\\!'"));
        let plain = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
        let for_lfs = match !path.is_empty() && path.chars().all(plain) {
            true => path.to_string(),
            false => quoted.clone(),
        };
        let mut commands = vec![format!("git-upload-pack {quoted}")];
        let (large, direction) = match operation {
            Operation::Fetch => (self.large_files.at_checkout, "download"),
            Operation::Push => {
                if self.push.iter().any(|to| to.network() == Some(url)) {
                    commands.push(format!("git-receive-pack {quoted}"));
                }
                (true, "upload")
            }
        };
        if large && matches!(self.git_lfs, Ok(Some(_))) {
            for program in ["git-lfs-authenticate", "git-lfs-transfer"] {
                commands.push(format!("{program} {for_lfs} {direction}"));
            }
        }
        commands
    }

    /// What to tell the user when `server` refused the login, as `said` has it.
    pub fn advice(&self, server: &str, said: &str) -> String {
        // The ways the server still takes: without `publickey`, it accepted the key and wants more.
        let wants = said
            .split_once("Permission denied (")
            .and_then(|(_, rest)| rest.split_once(')'));
        let wants: Vec<&str> = wants.map(|(ways, _)| ways.split(',').collect()).unwrap_or_default();
        let asks = !wants.contains(&"publickey")
            && wants
                .iter()
                .any(|way| ["keyboard-interactive", "password"].contains(way));
        let kind = if asks { Kind::Question } else { Kind::NoLogin };
        let shared = "Piton opens its own connection, not the one your `ssh` shares (`ControlPath`).";
        match self.shares {
            true => format!("{} {shared}", kind.message(server)),
            false => kind.message(server),
        }
    }
}

/// Runs Git's `credential fill` for `url`, where each helper only says that it was asked: what they said.
fn telling_helpers(mut command: Command, url: &str) -> Result<String, String> {
    let mut child = command
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("can't run git: {}", explain(&e)))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(format!("url={url}\n\n").as_bytes());
    }
    // It fails in the end: nobody gave it a login.
    let out = finished(child).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&out.stderr).into_owned())
}

/// Whether `line` is one Git says to a helper (`host=example.com`), and not its own message after it.
fn is_said(line: &str) -> bool {
    line.split_once('=')
        .is_some_and(|(key, _)| key.bytes().all(|b| b.is_ascii_lowercase() || b"[]".contains(&b)))
}

/// Runs `git config`, which fails without a word when no setting matches.
fn or_none(command: Command) -> Result<String, String> {
    match super::output(command) {
        Err(said) if said.is_empty() => Ok(String::new()),
        said => said,
    }
}

/// Whether a setting about `http` has a login in it, or may have one.
fn may_hold_a_login(Setting { key, value }: &Setting) -> bool {
    let value = value.as_deref().unwrap_or_default();
    match name(key) {
        "proxy" => crate::project::variables::proxy_has_a_login(value),
        name => HTTP_LOGINS.contains(&name) && !value.is_empty(),
    }
}

/// Whether the depot's Git gets a setting of the user's as it is.
pub(super) fn passes(setting: &Setting) -> bool {
    let key = setting.key.as_str();
    let of = |section: &str, list: &PassedOn| key.starts_with(section) && list.has(name(key));
    let large = of("lfs.", &LFS) && !key.starts_with("lfs.customtransfer.");
    (of("http.", &HTTP) && !may_hold_a_login(setting)) || large || OTHERS.has(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// It may be asking the user, who isn't there. What else has its pipes isn't waited for either.
    #[test]
    fn a_helper_that_never_answers_is_ended() {
        let helper = Helper::Gh {
            program: "/bin/sh".into(),
        };
        let asked = |script: &str| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]);
            ask_within(&helper, command, "protocol=https", Duration::from_millis(500))
        };
        let started = std::time::Instant::now();
        for script in ["sleep 20", "sleep 20 & wait"] {
            let Err(refused) = asked(script) else {
                panic!("{script}")
            };
            assert!(refused.contains("no answer"), "{refused}");
        }
        assert!(matches!(asked("sleep 20 & echo password=x"), Ok(Outcome::Login(login)) if login == "x"));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn an_address_as_git_gives_it_to_ssh() {
        for (url, destination, port, path) in [
            ("git@github.com:me/app.git", "git@github.com", None, "me/app.git"),
            ("work:app", "work", None, "app"),
            ("git@[::1]:me/app", "git@::1", None, "me/app"),
            ("work:a[b]:c", "work", None, "a[b]:c"),
            (
                "ssh://git@example.com:2222/me/my%20app",
                "git@example.com",
                Some("2222"),
                "/me/my app",
            ),
            ("ssh://git@[::1]:22/app", "git@::1", Some("22"), "/app"),
            ("ssh://example.com/~me/app", "example.com", None, "~me/app"),
        ] {
            let found = ssh_address(url);
            assert_eq!(
                (found.destination.as_str(), found.port.as_deref(), found.path.as_str()),
                (destination, port, path),
                "{url}"
            );
        }
    }

    #[test]
    fn each_setting_is_sorted_by_what_it_names() {
        crate::project::passed_on::check(&HTTP, &["useragent", "followredirects"]);
        crate::project::passed_on::check(&LFS, &[]);
        crate::project::passed_on::check(&OTHERS, &[]);
    }

    #[test]
    fn only_settings_without_a_login_pass() {
        let set = |key: &str| Setting {
            key: key.into(),
            value: Some("me:x@y".into()),
        };
        for passed in [
            "http.https://x.invalid/.sslverify",
            "lfs.concurrenttransfers",
            "protocol.version",
        ] {
            assert!(passes(&set(passed)), "{passed}");
        }
        for other in [
            "http.extraheader",
            "http.cookiefile",
            "http.proxy",
            "lfs.url",
            "core.sshcommand",
            "core.gitproxy",
            "credential.helper",
            "lfs.customtransfer.x.path",
            "lfs.standalonetransferagent",
            "lfs.extension.x.clean",
            "filter.lfs.process",
        ] {
            assert!(!passes(&set(other)), "{other}");
        }
    }
}
