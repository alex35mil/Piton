//! The daemon's own repositories, one for each project ("depot"): the only place its Git talks to a remote from, with the
//! login the user's Git has. Commits move between a depot and a clone through Git's own two ends, the clone's in the
//! clone's sandbox and without a login ([`CloneEnd`]), so nothing an agent wrote in a clone runs where the login is.
//!
//! A depot is a cache in the daemon's state folder, which every sandbox is closed to: it can go, and is made again. Beside
//! it is the address Piton remembered for the project (`remembered.rs`), which stays.

mod address;
mod bringing;
mod large_files;
mod login;
mod partial;
mod programs;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "submitting through the daemon (#1171) is its caller")
)]
pub mod push;
mod remembered;
mod settings;
mod setups;
mod ssh;
mod submodules;

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use setups::Kind;

pub use self::{
    address::{Address, AddressRefusal},
    bringing::{Bringing, Failed},
    login::{Login, Operation, Reachable},
    partial::is_partial,
    remembered::Addresses,
    settings::SettingsRefusal,
    setups::SetupRefusal,
};
use super::{git, place::PlaceRefusal, repository::Repository, update::GitRunner, variables};
use crate::launch::Env;

/// The variables the depot's Git gets of its own (`git::own`).
pub const OWN_VARIABLES: [&str; 6] = [
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_NOSYSTEM",
    "GIT_TERMINAL_PROMPT",
    "GIT_NO_LAZY_FETCH",
    "GIT_NO_REPLACE_OBJECTS",
    "LC_ALL",
];

/// The daemon's `env` for the project's code in a clone, its environment tools first: only variables that are known to be
/// for no login.
pub fn for_the_project(env: &Env, login: &Login) -> Env {
    let mut env = variables::for_the_project(env, login.answers());
    // Uploading takes a login: Git LFS's own hook before a push leaves it to the depot.
    env.insert("GIT_LFS_SKIP_PUSH".into(), "1".into());
    env
}

/// The variables that name where a login is.
#[cfg(test)]
pub fn variables_naming_logins() -> &'static [&'static str] {
    variables::PASSED_ON.logins
}

/// `env` with what the project's tools set (`tools`) on top: they had no login to put there, but may have one of their own.
pub fn with_the_tools(mut env: Env, tools: &Env, login: &Login) -> Env {
    env.extend(variables::without_tokens(tools, login.answers()));
    env
}

/// The clone's end of a transfer (`git upload-pack`, `git receive-pack`): the command Git starts for it, which runs it in
/// the clone's sandbox, and the environment of the depot's Git while it does. Neither has a login.
#[derive(Debug, Clone)]
pub struct CloneEnd {
    /// For a shell: Git adds the repository's path.
    pub command: String,
    pub env: Env,
}

/// Why a project has no depot to talk to its remote from.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DepotRefusal {
    #[error("{} has no remote called origin in its own Git settings", checkout.display())]
    NoOrigin { checkout: PathBuf },
    #[error(transparent)]
    Address(#[from] AddressRefusal),
    #[error("the submodule {name}, by `submodule.{name}.url` in the checkout's Git settings: {refusal}")]
    Submodule { name: String, refusal: AddressRefusal },
    #[error(transparent)]
    Settings(#[from] SettingsRefusal),
    #[error(transparent)]
    Setup(#[from] SetupRefusal),
    /// The user's settings, Git's or ssh's, are in a file this project's agents may write.
    #[error("{}", Kind::AgentsMayWrite.message(&format!("{}, which has settings you sign in with,", file.display())))]
    WritableSettings { file: PathBuf },
    #[error("{}", Kind::AgentsMayWrite.message(&format!("{}, which {by} runs,", file.display())))]
    WritableProgram { by: String, file: PathBuf },
    /// A version manager's own program under the name of another.
    #[error("{}", Kind::StandIn.message(&format!("{}", file.display())))]
    StandIn { file: PathBuf },
    /// What Git uses in the source isn't what its own `origin` says: another setting or an included file changes it.
    #[error(
        "Git in {} doesn't use the address its `origin` has: other settings of the checkout change it (`insteadOf`, or an \
         included file). Piton uses only the checkout's own `origin` and your own Git settings. Set the address you want \
         with `git remote set-url origin`. Piton then asks you to confirm a changed one",
        checkout.display()
    )]
    Redirected { checkout: PathBuf },
    /// Lists all of them, since removing the record accepts every address that's there.
    #[error(
        "the Git settings of {} have other addresses than Piton remembered, and agents may have changed them: {}. If all of \
         these are yours, remove {} and try again: Piton then takes every address that's there",
        checkout.display(),
        differences.iter().map(ToString::to_string).collect::<Vec<_>>().join("; "),
        record.display()
    )]
    Changed {
        checkout: PathBuf,
        record: PathBuf,
        differences: Vec<remembered::Difference>,
    },
    #[error(transparent)]
    Reachable(#[from] Reachable),
    /// Another repository was put in the source's place meanwhile: nothing of it is read, remembered, or signed in for.
    #[error(transparent)]
    Place(#[from] PlaceRefusal),
    #[error("can't prepare Piton's repository for {}: {message}", checkout.display())]
    Failed { checkout: PathBuf, message: String },
}

/// What a depot is made from.
pub struct Origin<'a> {
    /// The repository in the project's source checkout, as it was found: no other one that comes to its path.
    pub source: &'a Repository,
    /// The project's folder in the daemon's state folder.
    pub home: &'a Path,
    /// The daemon's own environment, never the project's.
    pub env: &'a Env,
    /// Whether an agent working in the source may write a file.
    pub writable: &'a dyn Fn(&Path) -> bool,
}

/// The project's addresses, and the submodules whose address isn't the remembered one, each with what to say once it would
/// be fetched.
pub struct Confirmed {
    pub addresses: Addresses,
    pub refused: std::collections::BTreeMap<String, DepotRefusal>,
}

/// Whether a project's addresses are remembered already, in its folder `home`: they stay until the user removes them.
pub fn is_remembered(home: &Path) -> bool {
    home.join(remembered::FILE).symlink_metadata().is_ok()
}

/// Whether the source surely has no remote, without asking Git: its settings are one file that doesn't have the word. Git
/// takes a section's name only as it's written, in any case. Whatever else is there is for Git to read.
pub fn surely_no_remote(source: &Path) -> bool {
    let git = source.join(".git");
    let config = git.join("config");
    let is = |path: &Path, kind: fn(&std::fs::Metadata) -> bool| path.symlink_metadata().is_ok_and(|meta| kind(&meta));
    // With `commondir` the settings are in another folder.
    let elsewhere = git.join("commondir").symlink_metadata();
    let only_here = elsewhere.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    is(&git, std::fs::Metadata::is_dir)
        && only_here
        && is(&config, std::fs::Metadata::is_file)
        && std::fs::read(&config).is_ok_and(|text| !text.to_ascii_lowercase().windows(6).any(|word| word == b"remote"))
}

/// Whether agents may write `file`, as it's named, where it really is, or a link on the way.
fn may_write(writable: &dyn Fn(&Path) -> bool, file: &Path) -> bool {
    programs::on_the_way(file).iter().any(|path| writable(path))
}

/// Which tags a fetch brings (`remote.origin.tagOpt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tags {
    /// Those on the history it brings.
    Followed,
    All,
    None,
}

impl Tags {
    fn of(option: Option<&str>) -> Self {
        match option {
            Some("--no-tags") => Tags::None,
            Some("--tags") => Tags::All,
            Some(_) | None => Tags::Followed,
        }
    }
}

/// A project's depot, ready to use. The caller holds the project's lock, so one operation runs in it at a time.
#[derive(Debug)]
pub struct Depot {
    source: Repository,
    repository: PathBuf,
    /// The file with the user's settings, without the rewriting of addresses: they're settled when the depot is opened.
    settings: PathBuf,
    env: Env,
    /// The user's Git, and their Git LFS: none when there is none, or why it isn't run.
    git: PathBuf,
    git_lfs: Result<Option<PathBuf>, DepotRefusal>,
    /// The user's settings, and where each is.
    users: Vec<settings::Setting>,
    listed: Vec<settings::Listed>,
    /// The `ssh` they name, and the `PATH` by which the user's Git finds programs.
    named: ssh::Named,
    found_by: Env,
    /// Whether their `ssh` may go through a connection that's open already, which Piton doesn't use.
    shares: bool,
    /// The user's files it signs in with: settings and programs, each with what to say when an agent may write it.
    relied_on: Vec<DepotRefusal>,
    /// Where Git fetches from, and where it pushes to.
    origin: Address,
    push: Vec<Address>,
    tags: Tags,
    submodules: submodules::Submodules,
    large_files: large_files::LargeFiles,
    /// Its hashes, as Git names them (`sha1`).
    format: String,
}

/// What a clone is given from the depot.
enum Given {
    Ref {
        object: String,
        name: String,
        /// Whether it may replace another object under that name.
        replaces: bool,
    },
    /// Every ref the depot has below this, which ends in `/`, under the same names.
    Below(&'static str),
}

/// Where the source's commits are kept until the first fetch has used them.
const SEED: &str = "refs/piton/seed";

/// One look at the source's settings, with the Git that was found for it.
struct Look<'a> {
    repository: &'a Repository,
    /// Its path.
    source: &'a Path,
    home: &'a Path,
    env: &'a Env,
    writable: &'a dyn Fn(&Path) -> bool,
    /// The user's, closed to agents.
    git: PathBuf,
}

impl Origin<'_> {
    /// Finds the user's Git, once for everything that follows: refused when agents may change it.
    fn look(&self) -> Result<Look<'_>, DepotRefusal> {
        let git = programs::git(self.env, self.writable).map_err(|refusal| match refusal {
            programs::GitRefusal::NotFound(message) => DepotRefusal::Failed {
                checkout: self.source.path().to_path_buf(),
                message,
            },
            programs::GitRefusal::Refused(refusal) => refusal,
        })?;
        Ok(Look {
            repository: self.source,
            source: self.source.path(),
            home: self.home,
            env: self.env,
            writable: self.writable,
            git,
        })
    }

    /// The addresses in the source's settings. Remembered the first time they're seen, as soon as the project is known, so
    /// there's little time before it. From then on another one is refused, whoever changed it: an agent's command the user
    /// approved may write there in any project. Nothing is written while something differs.
    pub fn addresses(&self) -> Result<Confirmed, DepotRefusal> {
        self.look()?.addresses()
    }

    /// Opens the project's depot, making what's missing.
    pub fn open(&self) -> Result<Depot, DepotRefusal> {
        self.look()?.open()
    }
}

impl Look<'_> {
    fn failed(&self, message: impl std::fmt::Display) -> DepotRefusal {
        DepotRefusal::Failed {
            checkout: self.source.to_path_buf(),
            message: message.to_string(),
        }
    }

    /// Refuses once another repository is where the source was: what was read since may be that one's.
    fn still(&self) -> Result<(), DepotRefusal> {
        still(self.repository)
    }

    /// `git <args>` in the source, for its settings only: nothing of the checkout runs.
    fn read(&self, args: &[&str]) -> Result<Option<String>, DepotRefusal> {
        // Nothing signs in here, so nothing to sign in with is passed on.
        let mut command = git::settings(&self.git, self.source, &variables::for_reading(self.env));
        let out = crate::processes::output::output(command.args(args)).map_err(|e| self.failed(e))?;
        match out.status.success() {
            true => Ok(Some(String::from_utf8_lossy(&out.stdout).into_owned())),
            false => Ok(None),
        }
    }

    /// [`Origin::addresses`].
    fn addresses(&self) -> Result<Confirmed, DepotRefusal> {
        // In one look: this runs at every launch.
        let own = self.own(ADDRESSES)?;
        let all = |wanted: &str| -> Vec<String> {
            let found = own.iter().filter(|(key, _)| key == wanted);
            found.map(|(_, value)| value.clone()).collect()
        };
        let large = |key: &str| key.starts_with("lfs.") || key.starts_with("remote.origin.lfs");
        let addresses = Addresses {
            fetch: all("remote.origin.url"),
            push: all("remote.origin.pushurl"),
            submodules: named(&own, ".url").into_iter().collect(),
            large_files: own.iter().filter(|(key, _)| large(key)).cloned().collect(),
        };
        if addresses.fetch.is_empty() {
            return Err(DepotRefusal::NoOrigin {
                checkout: self.source.to_path_buf(),
            });
        }
        // Each before any is written down: one with a login in it never is.
        let large = addresses.large_files.iter().map(|(_, url)| url);
        for url in addresses.fetch.iter().chain(&addresses.push).chain(large) {
            address::check_login(url)?;
        }
        for (name, url) in &addresses.submodules {
            address::check_login(url).map_err(|refusal| DepotRefusal::Submodule {
                name: name.clone(),
                refusal,
            })?;
        }
        // A first address is taken for good: only this repository's.
        self.still()?;
        let record = self.home.join(remembered::FILE);
        private_folder(self.home).map_err(|e| self.failed(e))?;
        let Some(known) = remembered::or_remember(&record, &addresses).map_err(|e| self.failed(e))? else {
            return Ok(Confirmed {
                addresses,
                refused: Default::default(),
            });
        };
        let differences = known.differences(&addresses);
        let changed = || DepotRefusal::Changed {
            checkout: self.source.to_path_buf(),
            record: record.clone(),
            differences: differences.all(),
        };
        match differences.project.is_empty() {
            true => Ok(Confirmed {
                refused: differences
                    .submodules
                    .keys()
                    .map(|name| (name.clone(), changed()))
                    .collect(),
                addresses,
            }),
            false => Err(changed()),
        }
    }

    /// The source's own settings whose key matches, in no file it includes.
    fn own(&self, pattern: &str) -> Result<Vec<(String, String)>, DepotRefusal> {
        let own = self.own_settings(pattern)?.into_iter();
        Ok(own.filter_map(|s| Some((s.key, s.value?))).collect())
    }

    /// The same in Git's order, with those written without a value.
    fn own_settings(&self, pattern: &str) -> Result<Vec<settings::Setting>, DepotRefusal> {
        let out = self.read(&["config", "--local", "--no-includes", "-z", "--get-regexp", pattern])?;
        let setting = |entry: &str| match entry.split_once('\n') {
            Some((key, value)) => settings::Setting {
                key: key.to_string(),
                value: Some(value.to_string()),
            },
            None => settings::Setting {
                key: entry.to_string(),
                value: None,
            },
        };
        let out = out.unwrap_or_default();
        Ok(out.split('\0').filter(|entry| !entry.is_empty()).map(setting).collect())
    }

    /// `key` (in lowercase) in the source's own settings, else in the user's.
    fn setting(&self, users: &[settings::Setting], key: &str) -> Result<Option<Option<String>>, DepotRefusal> {
        let own = self.read(&["config", "--local", "--no-includes", "--get", key])?;
        Ok(match own {
            Some(own) => Some(Some(own.trim().to_string())),
            None => users.iter().rev().find(|s| s.key == key).map(|s| s.value.clone()),
        })
    }

    /// The user's settings as Git resolves them for the source, and the files they're in. Refused when an agent may have
    /// written one.
    fn users_settings(&self) -> Result<(Vec<settings::Listed>, Vec<DepotRefusal>), DepotRefusal> {
        let listed = self
            .read(&["config", "--list", "--show-scope", "--show-origin", "-z"])?
            .ok_or_else(|| self.failed("its Git settings can't be read"))?;
        let listed = settings::parse(&listed, &self.git)?;
        let mut relied_on = Vec::new();
        for one in &listed {
            match (one.scope, &one.file) {
                (settings::Scope::User, Some(file)) => relied_on.push(DepotRefusal::WritableSettings {
                    file: self.source.join(file),
                }),
                (settings::Scope::User, None) | (settings::Scope::Repository, _) => {}
            }
        }
        relied_on.dedup();
        check_closed(&relied_on, self.writable)?;
        Ok((settings::listed_by_the_user(listed, self.source), relied_on))
    }

    /// The `ssh` the user's Git runs, in the order it looks.
    fn named(&self, users: &[settings::Setting], listed: &[settings::Listed]) -> ssh::Named {
        let variable = |name: &str| self.env.get(name).filter(|value| !value.is_empty()).cloned();
        let own = users.iter().rev().find(|s| s.key == "core.sshcommand");
        let own = own.and_then(|s| Some((s, s.value.clone().filter(|value| !value.is_empty())?)));
        match (variable("GIT_SSH_COMMAND"), own, variable("GIT_SSH")) {
            (Some(text), _, _) => ssh::Named::Command {
                setting: "GIT_SSH_COMMAND",
                text,
                place: setups::Place::Variable,
            },
            (None, Some((setting, text)), _) => ssh::Named::Command {
                setting: "core.sshCommand",
                text,
                place: settings::place(listed, setting),
            },
            (None, None, Some(text)) => ssh::Named::Program { text },
            (None, None, None) => ssh::Named::Nothing,
        }
    }

    /// [`Origin::open`].
    fn open(&self) -> Result<Depot, DepotRefusal> {
        let Confirmed { addresses, refused } = self.addresses()?;
        let (listed, mut relied_on) = self.users_settings()?;
        // Git, and what it starts itself to reach a remote, from its own folder of programs.
        let git = self.git.clone();
        relied_on.extend(programs::relied_on("Piton", &git));
        let own = self.read(&["--exec-path"])?.unwrap_or_default();
        let own = PathBuf::from(own.trim());
        for name in ["git", "git-remote-http", "git-remote-https"] {
            let file = own.join(name);
            match programs::kind(&file) {
                programs::Kind::Compiled => relied_on.extend(programs::relied_on("Git", &file)),
                programs::Kind::Apples | programs::Kind::Other => return Err(DepotRefusal::StandIn { file }),
            }
        }
        check_closed(&relied_on, self.writable)?;
        // Looked for as Git does: in its own folder first.
        let git_lfs = match programs::first(&own.join("git-lfs").to_string_lossy(), self.env) {
            Some(file) => programs::judged("git-lfs", file, self.writable).map(Some),
            None => programs::found("git-lfs", self.env, self.writable),
        };
        if let Ok(Some(file)) = &git_lfs {
            relied_on.extend(programs::relied_on("Git", file));
        }
        let users = settings::of_the_user(&listed);
        // Nothing that signs in: that's added once it's looked at ([`Depot::login`]).
        let settled: Vec<_> = users.iter().filter(|s| login::passes(s)).cloned().collect();
        let settings = self.home.join("settings");
        let write = |file: &Path, settings: &[settings::Setting]| -> Result<(), DepotRefusal> {
            let text = settings::render(settings)?;
            remembered::private(file, text.as_bytes()).map_err(|e| self.failed(e))
        };
        write(&settings, &settled)?;
        let mut env = variables::signing(self.env, &|folder| may_write(self.writable, folder));
        // As Git does for what it starts: a helper that looks for `git` finds this one.
        let path = env.entry("PATH".into()).or_default();
        *path = format!("{}:{path}", own.display());
        let format = self.read(&["rev-parse", "--show-object-format"])?.unwrap_or_default();
        let mut depot = Depot {
            source: self.repository.clone(),
            repository: self.home.join("origin.git"),
            settings,
            env,
            git,
            git_lfs,
            named: self.named(&users, &listed),
            found_by: self
                .env
                .get_key_value("PATH")
                .map(|(k, v)| (k.clone(), v.clone()))
                .into_iter()
                .collect(),
            shares: false,
            listed,
            relied_on,
            // Nowhere, until it's settled below: as it's written, it may be one only the user's settings make sense of.
            origin: Address::Folder {
                path: self.home.join("origin.git"),
            },
            push: Vec::new(),
            tags: Tags::of(self.setting(&users, "remote.origin.tagopt")?.flatten().as_deref()),
            submodules: submodules::Submodules::default(),
            large_files: large_files::LargeFiles::default(),
            format: match format.trim() {
                "" => "sha1".into(),
                format => format.into(),
            },
            users: users.clone(),
        };
        // Once more from nothing when it can't be: damaged, or locked by a Git that was ended.
        let set_up = || {
            depot.prepare()?;
            depot.set_remote(&addresses.fetch, &addresses.push)
        };
        set_up()
            .or_else(|reason| {
                crate::log!("{}: making it again: {reason}", depot.repository.display());
                depot.remake()?;
                set_up()
            })
            .map_err(|e| self.failed(e))?;

        // Each address as Git comes to it with the user's settings (`insteadOf`), once: from here on it isn't rewritten.
        let rewriting = self.home.join("rewriting");
        let rules: Vec<_> = users.iter().filter(|s| s.key.starts_with("url.")).cloned().collect();
        write(&rewriting, &rules)?;
        let rewritten = |args: &[&str]| -> Result<Vec<Address>, DepotRefusal> {
            let mut command = git::own(&depot.git, &depot.repository, &rewriting, &depot.env);
            command.args(args);
            let out = output(command).map_err(|e| self.failed(e))?;
            Ok(out
                .lines()
                .map(|url| Address::parse(url, self.source))
                .collect::<Result<_, _>>()?)
        };
        let one = |url: &str| -> Result<Address, DepotRefusal> {
            let mut found = rewritten(&["ls-remote", "--get-url", "--", url])?;
            found
                .pop()
                .ok_or_else(|| self.failed("Git doesn't say what an address is"))
        };
        let fetch = rewritten(&["remote", "get-url", "--all", "origin"])?;
        let push = rewritten(&["remote", "get-url", "--push", "--all", "origin"])?;
        self.check_redirects(&fetch, &push)?;
        let submodules = self.submodules(&users, &addresses, refused, &one)?;
        let large_files = self.large_files(&users, &addresses, &one)?;
        // Git fetches from the first of several.
        depot.origin = fetch
            .into_iter()
            .next()
            .ok_or_else(|| self.failed("Git doesn't say where it fetches from"))?;
        depot.push = push;
        (depot.submodules, depot.large_files) = (submodules, large_files);
        depot
            .set_remote(&[depot.origin.url()], &[])
            .map_err(|e| self.failed(e))?;
        // Its other settings were read after its addresses.
        self.still()?;
        Ok(depot)
    }

    /// Git in the source and in the depot have to come to the same addresses.
    fn check_redirects(&self, fetch: &[Address], push: &[Address]) -> Result<(), DepotRefusal> {
        for (args, ours) in [
            (&["remote", "get-url", "--all", "origin"][..], fetch),
            (&["remote", "get-url", "--push", "--all", "origin"], push),
        ] {
            let theirs = self.read(args)?.unwrap_or_default();
            let theirs: Vec<Address> = theirs
                .lines()
                .map(|url| Address::parse(url, self.source))
                .collect::<Result<_, _>>()?;
            if theirs != ours {
                return Err(DepotRefusal::Redirected {
                    checkout: self.source.to_path_buf(),
                });
            }
        }
        Ok(())
    }

    fn submodules(
        &self,
        users: &[settings::Setting],
        addresses: &Addresses,
        mut refused: std::collections::BTreeMap<String, DepotRefusal>,
        rewritten: &dyn Fn(&str) -> Result<Address, DepotRefusal>,
    ) -> Result<submodules::Submodules, DepotRefusal> {
        use submodules::Recurse;
        let mut found = submodules::Submodules::default();
        // As Git reads them: the user's, then the source's, and the last one counts. `submodule.recurse` says the same as
        // `fetch.recurseSubmodules`, as a boolean. Git fails on a value it doesn't know, and so does this.
        for settings::Setting { key, value } in users.iter().chain(&self.own_settings(RECURSION)?) {
            let parsed = Recurse::parse(value.as_deref());
            let one = key
                .strip_prefix("submodule.")
                .and_then(|rest| rest.strip_suffix(".fetchrecursesubmodules"));
            let known = match (key.as_str(), one, parsed) {
                ("fetch.recursesubmodules", _, Some(recurse))
                | ("submodule.recurse", _, Some(recurse @ (Recurse::Always | Recurse::Never))) => {
                    found.fetch = Some(recurse);
                    true
                }
                ("fetch.recursesubmodules" | "submodule.recurse", _, _) => false,
                (_, Some(name), Some(recurse)) if value.is_some() => {
                    found.fetch_one.insert(name.to_string(), recurse);
                    true
                }
                (_, Some(_), _) => false,
                (_, None, _) => true,
            };
            if !known {
                return Err(self.failed(format!("`{key}` in the Git settings has a value Git doesn't know")));
            }
        }
        for (name, url) in &addresses.submodules {
            match found.set_for(name) {
                // Never fetched, so how it would be reached doesn't matter.
                Some(Recurse::Never) => {}
                Some(Recurse::OnDemand | Recurse::Always) | None => {
                    let address = match refused.remove(name).map_or_else(|| rewritten(url), Err) {
                        Ok(address) => Ok(address),
                        Err(e @ DepotRefusal::Changed { .. }) => Err(e),
                        // Whether it's fetched at all, the branch says later.
                        Err(DepotRefusal::Address(refusal)) => Err(DepotRefusal::Address(refusal)),
                        Err(e) => return Err(e),
                    };
                    found.addresses.insert(name.clone(), address);
                }
            }
        }
        Ok(found)
    }

    /// How the project's checkouts use Git LFS: by the user's settings, or by what `git lfs install --local` set here.
    fn large_files(
        &self,
        users: &[settings::Setting],
        addresses: &Addresses,
        rewritten: &dyn Fn(&str) -> Result<Address, DepotRefusal>,
    ) -> Result<large_files::LargeFiles, DepotRefusal> {
        let own = self.own(r"^filter\.lfs\.(process|smudge|clean)$")?;
        let own = own.into_iter().map(|(key, value)| settings::Setting {
            key,
            value: Some(value),
        });
        let all: Vec<settings::Setting> = users.iter().cloned().chain(own).collect();
        // The user's own, where the source says nothing. One with a login in it never gets as far as Git.
        let mut places = addresses.large_files.clone();
        for key in ["lfs.url", "lfs.pushurl"] {
            let own = places.iter().any(|(set, _)| set == key);
            let users = users.iter().rev().find(|s| s.key == key).and_then(|s| s.value.clone());
            if let Some(url) = users.filter(|_| !own) {
                address::check_login(&url)?;
                places.push((key.into(), url));
            }
        }
        let address = |(key, url): &(String, String)| Ok((key.clone(), rewritten(url)?.url()));
        Ok(large_files::LargeFiles {
            at_checkout: large_files::at_checkout(&all),
            include: self.setting(users, "lfs.fetchinclude")?.flatten(),
            exclude: self.setting(users, "lfs.fetchexclude")?.flatten(),
            addresses: places.iter().map(address).collect::<Result<_, DepotRefusal>>()?,
        })
    }
}

/// The settings about which submodules a fetch takes along.
const RECURSION: &str = r"^(fetch\.recursesubmodules|submodule\.recurse|submodule\..*\.fetchrecursesubmodules)$";

/// The settings with an address: the remote's, the submodules', and Git LFS's.
const ADDRESSES: &str =
    r"^(remote\.origin\.(push)?url|submodule\..*\.url|lfs\.(push)?url|remote\.origin\.lfs(push)?url)$";

/// The submodules' settings among `own` whose key has this ending, by the submodule's name.
fn named(own: &[(String, String)], ending: &str) -> Vec<(String, String)> {
    let name = |key: &str| Some(key.strip_prefix("submodule.")?.strip_suffix(ending)?.to_string());
    own.iter()
        .filter_map(|(key, value)| Some((name(key)?, value.clone())))
        .collect()
}

/// Refuses once another repository is at the path `source` was found at.
fn still(source: &Repository) -> Result<(), DepotRefusal> {
    match source.is_at(source.path()) {
        true => Ok(()),
        false => Err(PlaceRefusal::Replaced {
            path: source.path().into(),
        }
        .into()),
    }
}

/// Refuses the first of `relied_on` whose file agents may write.
fn check_closed(relied_on: &[DepotRefusal], writable: &dyn Fn(&Path) -> bool) -> Result<(), DepotRefusal> {
    let open = relied_on.iter().find(|refusal| match refusal {
        DepotRefusal::WritableSettings { file } | DepotRefusal::WritableProgram { file, .. } => {
            may_write(writable, file)
        }
        DepotRefusal::NoOrigin { .. }
        | DepotRefusal::Address(_)
        | DepotRefusal::Submodule { .. }
        | DepotRefusal::Settings(_)
        | DepotRefusal::Setup(_)
        | DepotRefusal::StandIn { .. }
        | DepotRefusal::Redirected { .. }
        | DepotRefusal::Changed { .. }
        | DepotRefusal::Reachable(_)
        | DepotRefusal::Place(_)
        | DepotRefusal::Failed { .. } => false,
    });
    match open {
        Some(refusal) => Err(refusal.clone()),
        None => Ok(()),
    }
}

/// Makes `folder` when it isn't there, and closes it to other users either way.
fn private_folder(folder: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))
}

impl Depot {
    /// Whether what it signs in with is still closed to agents, by a sandbox resolved since: the project's tools may have
    /// changed what's open.
    pub fn check_closed(&self, login: &Login, writable: &dyn Fn(&Path) -> bool) -> Result<(), DepotRefusal> {
        check_closed(&self.relied_on, writable)?;
        check_closed(&login.relied_on, writable)
    }

    /// `git <args>` in the depot with `env`, the user's settings, and none of the checkout's.
    fn command(&self, args: &[&str], env: &Env) -> Command {
        let mut command = git::own(&self.git, &self.repository, &self.settings, env);
        command.args(args);
        command
    }

    /// A command that stays on this Mac: its stdout, or what it said.
    fn local(&self, args: &[&str]) -> Result<String, String> {
        output(self.command(args, &self.env))
    }

    /// Makes the repository when it isn't there.
    fn prepare(&self) -> Result<(), String> {
        std::fs::create_dir_all(&self.repository).map_err(|e| e.to_string())?;
        if self.repository.join("HEAD").exists() {
            return self.local(&["rev-parse", "--git-dir"]).map(drop);
        }
        let format = format!("--object-format={}", self.format);
        self.local(&["init", "-q", "--bare", &format])?;
        // Nothing here is ever checked out, and tools that read a repository's HEAD find none.
        self.local(&["symbolic-ref", "HEAD", "refs/piton/none"]).map(drop)
    }

    fn set_remote(&self, fetch: &[String], push: &[String]) -> Result<(), String> {
        for (key, urls) in [("remote.origin.url", fetch), ("remote.origin.pushurl", push)] {
            // It exits 5 when there's nothing to remove.
            let _ = self.local(&["config", "--unset-all", key]);
            for url in urls {
                self.local(&["config", "--add", key, url])?;
            }
        }
        Ok(())
    }

    /// Makes the repository anew, whatever is there: everything in it comes from the remote again.
    fn remake(&self) -> Result<(), String> {
        match std::fs::remove_dir_all(&self.repository) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", self.repository.display())),
        }
        self.prepare()?;
        self.set_remote(&[self.origin.url()], &[])
    }

    /// Makes the repository anew when it's damaged: a lock left by a Git that was ended, or an object that's missing or
    /// broken. Asked after a failure; whether it was.
    pub fn repaired(&self) -> bool {
        let locked = locks(&self.repository);
        if !locked && self.local(&["rev-list", "--objects", "--all", "--quiet"]).is_ok() {
            return false;
        }
        crate::log!("{}: damaged; making it again", self.repository.display());
        match self.remake() {
            Ok(()) => true,
            Err(e) => {
                crate::log!("{}: can't make it again: {e}", self.repository.display());
                false
            }
        }
    }

    /// `git <subcommand> <args>` for the remote at `address`. One on this Mac needs no login, and its hooks may be an
    /// agent's: its end runs where `end` says, given as `flag` (`--upload-pack`).
    fn remote(&self, address: &Address, subcommand: &str, flag: &str, end: &CloneEnd, args: &[&str]) -> Command {
        match address {
            Address::Network { .. } => self.command(&[&[subcommand], args].concat(), &self.env),
            Address::Folder { .. } => {
                let end_at = format!("{flag}={}", end.command);
                self.command(&[&[subcommand, end_at.as_str()], args].concat(), &end.env)
            }
        }
    }

    /// Prints the commit the remote has for `branch`.
    pub fn list(&self, end: &CloneEnd, branch: &str) -> Command {
        let name = format!("refs/heads/{branch}");
        self.remote(&self.origin, "ls-remote", "--upload-pack", end, &["origin", &name])
    }

    /// Fetches the remote's `branch`, with the tags the project wants.
    pub fn fetch(&self, end: &CloneEnd, branch: &str) -> Command {
        self.fetch_refs(end, &[format!("+refs/heads/{branch}:refs/remotes/origin/{branch}")])
    }

    fn fetch_refs(&self, end: &CloneEnd, refs: &[String]) -> Command {
        let mut args = vec!["--progress", "--no-recurse-submodules"];
        match self.tags {
            Tags::Followed => {}
            Tags::All => args.push("--tags"),
            Tags::None => args.push("--no-tags"),
        }
        args.push("origin");
        args.extend(refs.iter().map(String::as_str));
        self.remote(&self.origin, "fetch", "--upload-pack", end, &args)
    }

    /// The server it fetches from, for the user.
    pub fn server(&self) -> String {
        self.origin.server()
    }

    /// Takes the history `clone` has of the remote, so the first fetch doesn't download it. Only a shortcut: what's
    /// taken decides nothing, and without it everything comes from the remote.
    pub fn seed(&self, runner: &dyn GitRunner, clone: &Path, end: &CloneEnd) -> Result<(), String> {
        if !self
            .local(&["for-each-ref", "--count=1", "refs/remotes/origin/"])?
            .is_empty()
        {
            return Ok(());
        }
        // It would have to download what it lacks first.
        if partial::is_partial(clone) {
            return Ok(());
        }
        self.take(runner, clone, end, &format!("+refs/remotes/origin/*:{SEED}/*"))
    }

    /// Fetches `refs` from `clone`.
    fn take(&self, runner: &dyn GitRunner, clone: &Path, end: &CloneEnd, refs: &str) -> Result<(), String> {
        let upload = format!("--upload-pack={}", end.command);
        let path = clone.to_string_lossy();
        // A shallow clone's boundary comes along, or its commits would be left out.
        let args = ["fetch", "-q", "--no-tags", "--update-shallow", &upload, &path, refs];
        runner.transfer(self.command(&args, &end.env)).map(drop)
    }

    /// Gives `clone` `commit` as the remote's `branch`, with the tags the clone lacks that a fetch would have brought.
    pub fn give(&self, runner: &dyn GitRunner, clone: &Path, branch: &str, commit: &str) -> Result<(), String> {
        let mut refs = vec![remote_branch(branch, commit)];
        let names = ["for-each-ref", TAGS];
        let tags = match self.tags {
            Tags::Followed => self.local(&[&names[..], &["--merged", commit, "refs/tags/"]].concat())?,
            Tags::All => self.local(&[&names[..], &["refs/tags/"]].concat())?,
            Tags::None => String::new(),
        };
        if !tags.is_empty() {
            let theirs = git::read(clone, &["for-each-ref", "--format=%(refname)", "refs/tags/"])?;
            refs.extend(lacking_tags(&tags, &theirs));
        }
        self.send(runner, clone, refs)
    }

    /// Records in `clone` that the remote's `branch` is at `commit`, as a push does: without tags.
    pub fn record(&self, runner: &dyn GitRunner, clone: &Path, branch: &str, commit: &str) -> Result<(), String> {
        self.send(runner, clone, vec![remote_branch(branch, commit)])
    }

    /// Forgets the tags earlier fetches brought: the next one brings those the remote still has.
    pub fn forget_tags(&self) -> Result<(), String> {
        let deletes = self.local(&["for-each-ref", "--format=delete %(refname)", "refs/tags/"])?;
        match deletes.is_empty() {
            true => Ok(()),
            false => self.fed(&["update-ref", "--stdin"], &format!("{deletes}\n")).map(drop),
        }
    }

    /// Gives the clone's `repository` these refs, with their objects.
    fn send(&self, runner: &dyn GitRunner, repository: &Path, refs: Vec<Given>) -> Result<(), String> {
        match partial::is_partial(repository) {
            true => self.send_to_partial(runner, repository, refs)?,
            false => {
                let refs: Vec<String> = refs.iter().map(refspec).collect();
                self.push_into(runner, repository, &refs)?;
            }
        }
        self.drop_seed()
    }

    /// Pushes `refs` into the clone's `repository`. Whole objects: a partial clone may lack what a smaller one builds on.
    fn push_into(&self, runner: &dyn GitRunner, repository: &Path, refs: &[String]) -> Result<(), String> {
        let end = runner.clone_end("receive-pack")?;
        let path = repository.to_string_lossy();
        let receive = format!("--receive-pack={}", end.command);
        let mut args = vec![
            "push",
            "-q",
            "--no-thin",
            "--no-follow-tags",
            "--recurse-submodules=no",
            &receive,
            &path,
        ];
        args.extend(refs.iter().map(String::as_str));
        runner.transfer(self.command(&args, &end.env)).map(drop)
    }

    fn drop_seed(&self) -> Result<(), String> {
        for name in self.local(&["for-each-ref", "--format=%(refname)", SEED])?.lines() {
            self.local(&["update-ref", "-d", name])?;
        }
        Ok(())
    }

    pub fn has_commit(&self, commit: &str) -> bool {
        self.local(&["cat-file", "-e", &format!("{commit}^{{commit}}")]).is_ok()
    }
}

/// Whether a lock file is anywhere in the repository at `folder`. One operation runs in it at a time, so it's a leftover.
fn locks(folder: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => entry.file_name() != "objects" && locks(&path),
            Ok(_) | Err(_) => path.extension().is_some_and(|ending| ending == "lock"),
        }
    })
}

/// How the depot's tags are listed for [`lacking_tags`].
const TAGS: &str = "--format=%(objectname) %(refname)";

/// The depot's `tags` whose names aren't among `theirs`, the clone's: one that's there stays as it is.
fn lacking_tags(tags: &str, theirs: &str) -> Vec<Given> {
    let theirs: std::collections::HashSet<&str> = theirs.lines().collect();
    let lacking = tags.lines().filter_map(|line| line.split_once(' '));
    let lacking = lacking.filter(|(_, tag)| !theirs.contains(tag));
    lacking
        .map(|(object, tag)| Given::Ref {
            object: object.into(),
            name: tag.into(),
            replaces: false,
        })
        .collect()
}

/// The remote's `branch` at `commit`, as a clone keeps it.
fn remote_branch(branch: &str, commit: &str) -> Given {
    Given::Ref {
        object: commit.into(),
        name: format!("refs/remotes/origin/{branch}"),
        replaces: true,
    }
}

/// `given` for `git push`.
fn refspec(given: &Given) -> String {
    match given {
        Given::Ref {
            object,
            name,
            replaces: true,
        } => format!("+{object}:{name}"),
        Given::Ref {
            object,
            name,
            replaces: false,
        } => format!("{object}:{name}"),
        Given::Below(place) => format!("+{place}*:{place}*"),
    }
}

/// Runs `command` with no input: its stdout, or what it said when it failed.
pub fn output(mut command: Command) -> Result<String, String> {
    said(crate::processes::output::output(&mut command))
}

/// The same for one whose stdin and stdout are set: they stay as they are.
pub fn given(mut command: Command) -> Result<String, String> {
    said(crate::processes::output::given(&mut command))
}

fn said(ran: std::io::Result<std::process::Output>) -> Result<String, String> {
    let out = ran.map_err(|e| format!("can't run git: {}", crate::processes::open_files::explain(&e)))?;
    match out.status.success() {
        true => Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string()),
        false => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
    }
}

#[cfg(test)]
pub mod tests;
