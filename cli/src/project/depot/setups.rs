//! The login setups Piton knows, in one list: credential helpers, settings of `ssh`, and the `ssh` programs themselves. Only
//! these are used. Anything else is refused before it runs, and [`Kind`] has what the user is told: the messages are made
//! from it, and "Git logins Piton can use" in docs/daemon.md says the same (a test compares them).

use std::path::{Path, PathBuf};

use crate::{agent::canonical_target, launch::Env, project::passed_on::PassedOn};

/// Why a setup isn't used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Helper,
    HelperAnswersAgents,
    LoginInASetting,
    LoginInTheAddress,
    OtherAddress,
    LargeFileProgram,
    ProxyCommand,
    MatchExec,
    HardwareKey,
    SshSetting,
    SshSettingsFile,
    SshCommand,
    SshProgram,
    AgentsMayWrite,
    StandIn,
    Question,
    NoLogin,
}

/// What stops while a setup is refused.
pub const MEANWHILE: &str =
    "Until then, Piton makes no new worker for this project, and doesn't update your checkout after a merge.";

impl Kind {
    /// Its name in the documentation.
    #[cfg(test)]
    pub fn title(self) -> &'static str {
        match self {
            Kind::Helper => "Another credential helper",
            Kind::HelperAnswersAgents => "A helper that answers agents too",
            Kind::LoginInASetting => "A login in a Git setting",
            Kind::LoginInTheAddress => "A login in the remote's address",
            Kind::OtherAddress => "Another kind of address",
            Kind::LargeFileProgram => "A transfer program for Git LFS",
            Kind::ProxyCommand => "`ProxyCommand`",
            Kind::MatchExec => "`Match exec`",
            Kind::HardwareKey => "A hardware key without an agent",
            Kind::SshSetting => "Another `ssh` setting",
            Kind::SshSettingsFile => "`ssh` settings Piton can't read",
            Kind::SshCommand => "Another `ssh` command",
            Kind::SshProgram => "Another `ssh` program",
            Kind::AgentsMayWrite => "Settings or programs agents can change",
            Kind::StandIn => "A version manager's stand-in",
            Kind::Question => "A server that asks a question",
            Kind::NoLogin => "No login that works by itself",
        }
    }

    /// What's wrong with it, after the setting's name and place.
    fn what(self) -> &'static str {
        match self {
            Kind::Helper => "is a credential helper Piton doesn't know",
            Kind::HelperAnswersAgents => "gives its login inside the sandbox too, where agents work",
            Kind::LoginInASetting => "has a login in it, or may have one",
            Kind::LoginInTheAddress => "has a login in it, and Git passes the address on where other programs see it",
            Kind::OtherAddress => "is an address for which Git runs another program",
            Kind::LargeFileProgram => "has Git LFS run another program",
            Kind::ProxyCommand => "runs a program Piton doesn't know",
            Kind::MatchExec => "runs a program to decide whether the section applies",
            Kind::HardwareKey => "loads a library for a hardware key",
            Kind::SshSetting => "is a setting Piton doesn't know",
            Kind::SshSettingsFile => "can't be read the way `ssh` reads it",
            Kind::SshCommand => "has an `ssh` command or option Piton doesn't know",
            Kind::SshProgram => "isn't macOS's or Homebrew's `ssh`",
            Kind::AgentsMayWrite => "can be changed by agents in this project",
            Kind::StandIn => "is a shim or a script under that name, which decides itself what it runs",
            Kind::Question => "asks something after the key, such as a one-time code, and nobody is there to answer",
            Kind::NoLogin => "refused the login, or there was none to use",
        }
    }

    /// What the user can do instead.
    pub fn instead(self) -> &'static str {
        match self {
            Kind::Helper => {
                "Use the keychain (`git config --global credential.helper osxkeychain`) or GitHub's own tool (`gh auth \
                 setup-git`). Git's `store` and `cache` work too."
            }
            Kind::HelperAnswersAgents => {
                "Use the keychain, which is closed to agents, or close the file the helper reads with a `\"deny\"` entry \
                 in `[sandbox.filesystem]`."
            }
            Kind::LoginInASetting => {
                "Take it out, and let a credential helper keep the login. A proxy has to work without one."
            }
            Kind::LoginInTheAddress => {
                "Take it out with `git remote set-url origin <address>`, and let a credential helper keep it. Piton may then ask you to \
                 confirm the changed address."
            }
            Kind::OtherAddress => {
                "Use `https://`, `http://`, `ssh://` (or `git@host:path`), or a folder on this Mac, with `git remote \
                 set-url origin <address>`. Piton then asks you to confirm the changed address."
            }
            Kind::LargeFileProgram => "Remove the setting for this project's server, so Git LFS downloads by itself.",
            Kind::ProxyCommand => {
                "Use `ProxyJump` when the way is through another SSH host. Otherwise use HTTPS, if the server offers it."
            }
            Kind::MatchExec => "Use a condition that runs nothing, such as `Match host` or `Match tagged`.",
            Kind::HardwareKey => "Add the key to an agent, which then signs with it.",
            Kind::SshSetting => {
                "Remove it, or leave this server out of its section: `Host * !<server>` applies to all others."
            }
            Kind::SshSettingsFile => {
                "Write `Include` with a plain path, and check the file with `ssh -G <server>`. Only you may be able to \
                 change it."
            }
            Kind::SshCommand => {
                "Use `ssh` with `-i`, `-F`, `-p`, `-l`, `-4`, `-6`, or `-o`, and put the rest into `~/.ssh/config`."
            }
            Kind::SshProgram => "Have `/usr/bin/ssh` or Homebrew's come first in your `PATH`.",
            Kind::AgentsMayWrite => {
                "Close the file to them with a `\"read\"` entry in `[sandbox.filesystem]`. For a program, close the folder it's in \
                 that way, and the folder of each link to it, or install it where agents can't write."
            }
            Kind::StandIn => {
                "Have the program itself come first in your `PATH`, such as Homebrew's, and not a shim or a script for it."
            }
            Kind::Question => "Use HTTPS with a credential helper, if the server offers it, or a key it accepts alone.",
            Kind::NoLogin => {
                "Check it with `git ls-remote` in a new terminal. A key with a passphrase, or on a hardware key, has to be \
                 in your SSH agent (`ssh-add`), and the server in `~/.ssh/known_hosts`. Over HTTPS, a credential helper \
                 has to have the login: one in a variable such as `GH_TOKEN` isn't used. Only your own Git settings count for \
                 this, not the checkout's `.git/config`."
            }
        }
    }

    /// `subject` (a setting with its place, or a server), what's wrong with it, and what to do.
    pub fn message(self, subject: &str) -> String {
        format!("{subject} {}. {} {MEANWHILE}", self.what(), self.instead())
    }

    #[cfg(test)]
    pub const ALL: [Kind; 17] = [
        Kind::Helper,
        Kind::HelperAnswersAgents,
        Kind::LoginInASetting,
        Kind::LoginInTheAddress,
        Kind::OtherAddress,
        Kind::LargeFileProgram,
        Kind::ProxyCommand,
        Kind::MatchExec,
        Kind::HardwareKey,
        Kind::SshSetting,
        Kind::SshSettingsFile,
        Kind::SshCommand,
        Kind::SshProgram,
        Kind::AgentsMayWrite,
        Kind::StandIn,
        Kind::Question,
        Kind::NoLogin,
    ];
}

/// Where a setting is, for the user to find it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Line {
        file: PathBuf,
        line: usize,
    },
    File(PathBuf),
    /// One of the daemon's variables.
    Variable,
}

/// A setup Piton doesn't use. Never has the setting's value, which may hold a login.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Piton can't sign in to {server}: {}", kind.message(&subject(setting, place)))]
pub struct SetupRefusal {
    pub server: String,
    pub kind: Kind,
    /// Its name, as the user wrote it or Git lists it.
    pub setting: String,
    pub place: Place,
}

fn subject(setting: &str, place: &Place) -> String {
    match place {
        Place::Line { file, line } => format!("`{setting}` in {}, line {line},", file.display()),
        Place::File(file) => format!("`{setting}` in {}", file.display()),
        Place::Variable => format!("the variable `{setting}`"),
    }
}

/// A credential helper Piton knows, with what it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Helper {
    Osxkeychain {
        program: PathBuf,
    },
    Store {
        program: PathBuf,
        file: Option<PathBuf>,
    },
    Cache {
        program: PathBuf,
        options: Vec<String>,
        socket: Option<PathBuf>,
    },
    /// GitHub's `gh`, the user's own.
    Gh {
        program: PathBuf,
    },
}

/// How a helper that was asked directly ended.
#[derive(PartialEq, Eq)]
pub enum Outcome {
    Login(String),
    None,
    /// What it reads is closed to it.
    Closed,
}

impl Helper {
    /// The helper `value` names, as Git would run it; `own` is the folder of Git's programs. None for one that isn't known.
    pub fn parse(value: &str, own: &Path, env: &Env, home: &Path) -> Option<Self> {
        let words = shell_words(value.strip_prefix('!').unwrap_or(value), home)?;
        let (first, args) = words.split_first()?;
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let program = Path::new(first);
        if program.file_name()? == "gh" && args == ["auth", "git-credential"] {
            let named = value.starts_with('!') || program.is_absolute();
            let program = super::programs::first(first, env)?;
            return named.then_some(Self::Gh { program });
        }
        // `store` is `git-credential-store`; a path counts when it's the same file.
        let name = match (value.starts_with('!'), program.is_absolute()) {
            (true, _) => return None,
            (false, true) => {
                let name = program.file_name()?.to_str()?.strip_prefix("git-credential-")?;
                let same = canonical_target(program) == canonical_target(&own.join(format!("git-credential-{name}")));
                same.then_some(name)?
            }
            (false, false) => first.as_str(),
        };
        let program = own.join(format!("git-credential-{name}"));
        program.is_file().then_some(())?;
        // `--file=<path>` and `--file <path>` alike.
        let args: Vec<&str> = args.iter().flat_map(|arg| arg.splitn(2, '=')).collect();
        let (pairs, rest) = args.as_chunks::<2>();
        rest.is_empty().then_some(())?;
        let path = |value: &str| Path::new(value).is_absolute().then(|| PathBuf::from(value));
        match name {
            "osxkeychain" => pairs.is_empty().then_some(Self::Osxkeychain { program }),
            "store" => {
                let file = match pairs {
                    [] => None,
                    [["--file", file]] => Some(path(file)?),
                    _ => return None,
                };
                Some(Self::Store { program, file })
            }
            "cache" => {
                let (mut options, mut socket) = (Vec::new(), None);
                for [option, value] in pairs {
                    match *option {
                        "--timeout" if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {}
                        "--socket" => socket = Some(path(value)?),
                        _ => return None,
                    }
                    options.push(format!("{option}={value}"));
                }
                Some(Self::Cache {
                    program,
                    options,
                    socket,
                })
            }
            _ => None,
        }
    }

    /// As the user knows it.
    pub fn name(&self) -> &'static str {
        match self {
            Helper::Osxkeychain { .. } => "osxkeychain",
            Helper::Store { .. } => "store",
            Helper::Cache { .. } => "cache",
            Helper::Gh { .. } => "gh",
        }
    }

    pub fn program(&self) -> &Path {
        match self {
            Helper::Osxkeychain { program }
            | Helper::Store { program, .. }
            | Helper::Cache { program, .. }
            | Helper::Gh { program } => program,
        }
    }

    /// Its arguments before what it's asked to do.
    pub fn args(&self) -> Vec<String> {
        match self {
            Helper::Osxkeychain { .. } => Vec::new(),
            Helper::Store { file, .. } => file.iter().map(|file| format!("--file={}", file.display())).collect(),
            Helper::Cache { options, .. } => options.clone(),
            Helper::Gh { .. } => ["auth", "git-credential"].map(String::from).to_vec(),
        }
    }

    /// The setting for the depot's Git: Piton's own text, with the full path.
    pub fn setting(&self) -> String {
        let words = std::iter::once(self.program().to_string_lossy().into_owned()).chain(self.args());
        format!("!{}", words.map(|word| quoted(&word)).collect::<Vec<_>>().join(" "))
    }

    /// What it meant by how it ended; an error for anything that isn't known of it.
    pub fn outcome(&self, status: Option<i32>, out: &str, err: &str) -> Result<Outcome, String> {
        let secret = |name: &str| {
            out.lines()
                .find_map(|line| line.strip_prefix(name))
                .filter(|s| !s.is_empty())
        };
        if let Some(login) = secret("password=").or_else(|| secret("credential=")) {
            return Ok(Outcome::Login(login.to_string()));
        }
        let refused = |says: &str| {
            let said = err.trim();
            !said.contains('\n') && said.starts_with(says) && said.ends_with(": Operation not permitted")
        };
        match (self, status) {
            (Helper::Osxkeychain { .. } | Helper::Store { .. } | Helper::Cache { .. }, Some(0)) => Ok(Outcome::None),
            (Helper::Osxkeychain { .. }, Some(128)) if err.trim() == "fatal: failed to get: -50" => Ok(Outcome::Closed),
            (Helper::Store { .. }, Some(128)) if refused("fatal: unable to open ") => Ok(Outcome::Closed),
            (Helper::Cache { .. }, Some(128)) if refused("fatal: unable to connect to cache daemon") => {
                Ok(Outcome::Closed)
            }
            (Helper::Gh { .. }, Some(1)) if out.trim().is_empty() && err.trim().is_empty() => Ok(Outcome::None),
            (Helper::Gh { .. }, Some(1)) if out.trim().is_empty() && err.trim().lines().all(gh_is_closed) => {
                Ok(Outcome::Closed)
            }
            // Its own words may name what it holds.
            (_, Some(code)) => Err(format!("it ended with {code}, which Piton doesn't know of it")),
            (_, None) => Err("it was ended".into()),
        }
    }
}

/// Whether `line` is `gh` saying that it may not open its settings, without which it knows no login (2.105.0).
fn gh_is_closed(line: &str) -> bool {
    let says = [
        "warning: failed to load config: open ",
        "failed to create root command: failed to read configuration: open ",
    ];
    says.iter().any(|says| line.starts_with(says)) && line.ends_with(": operation not permitted")
}

/// What a setting of `ssh` is to Piton.
pub enum SshSetting {
    /// Passed on as it's written.
    Allowed,
    /// Left out: it changes nothing for Git.
    LeftOut,
    /// A connection that's open already, which signs in for whoever uses it: closed to the clone, and not used.
    SharesConnection,
    Refused(Kind),
}

/// Starts no program, and holds no login.
const ALLOWED: PassedOn = PassedOn {
    nothing: &[
        "bindaddress",
        "bindinterface",
        "ipqos",
        "nohostauthenticationforlocalhost",
        "numberofpasswordprompts",
        "rekeylimit",
        "verifyhostkeydns",
        "addkeystoagent",
        "addressfamily",
        "batchmode",
        "canonicaldomains",
        "canonicalizefallbacklocal",
        "canonicalizehostname",
        "canonicalizemaxdots",
        "canonicalizepermittedcnames",
        "casignaturealgorithms",
        "checkhostip",
        "ciphers",
        "compression",
        "connecttimeout",
        "hashknownhosts",
        "hostbasedacceptedalgorithms",
        "hostkeyalgorithms",
        "hostkeyalias",
        "hostname",
        "identitiesonly",
        "ignoreunknown",
        "kbdinteractiveauthentication",
        "kexalgorithms",
        "macs",
        "passwordauthentication",
        "port",
        "preferredauthentications",
        "proxyjump",
        "pubkeyacceptedalgorithms",
        "pubkeyacceptedkeytypes",
        "pubkeyauthentication",
        "requiredrsasize",
        "serveralivecountmax",
        "serveraliveinterval",
        "stricthostkeychecking",
        "tag",
        "tcpkeepalive",
        "updatehostkeys",
        "usekeychain",
        "user",
        "warnweakcrypto",
        "connectionattempts",
    ],
    files: &["globalknownhostsfile", "userknownhostsfile"],
    logins: &["certificatefile", "identityagent", "identityfile"],
};

const LEFT_OUT: [&str; 23] = [
    "clearallforwardings",
    "dynamicforward",
    "escapechar",
    "exitonforwardfailure",
    "fingerprinthash",
    "forwardagent",
    "forwardx11",
    "forwardx11timeout",
    "forwardx11trusted",
    "gatewayports",
    "localforward",
    "loglevel",
    "permitremoteopen",
    "remoteforward",
    "requesttty",
    "sendenv",
    "setenv",
    "streamlocalbindmask",
    "streamlocalbindunlink",
    "tunnel",
    "tunneldevice",
    "visualhostkey",
    "xauthlocation",
];

/// Whether the setting `key`, in lowercase, names something to sign in with.
pub fn ssh_names_a_login(key: &str) -> bool {
    ALLOWED.logins.contains(&key)
}

/// What the setting `key`, in lowercase, is with `value`.
pub fn ssh_setting(key: &str, value: &str) -> SshSetting {
    let none = value.trim().trim_matches('"').eq_ignore_ascii_case("none");
    match key {
        key if ALLOWED.has(key) => SshSetting::Allowed,
        key if LEFT_OUT.contains(&key) => SshSetting::LeftOut,
        "controlmaster" | "controlpath" | "controlpersist" => SshSetting::SharesConnection,
        "proxycommand" | "knownhostscommand" | "pkcs11provider" if none => SshSetting::Allowed,
        "permitlocalcommand" | "gssapiauthentication" if value.trim().eq_ignore_ascii_case("no") => SshSetting::Allowed,
        "proxycommand" => SshSetting::Refused(Kind::ProxyCommand),
        "pkcs11provider" | "securitykeyprovider" => SshSetting::Refused(Kind::HardwareKey),
        _ => SshSetting::Refused(Kind::SshSetting),
    }
}

/// Whether the `ssh` at `program` is macOS's or Homebrew's.
pub fn known_ssh(program: &Path) -> bool {
    let real = canonical_target(program);
    let homebrew = ["/opt/homebrew/Cellar/openssh", "/usr/local/Cellar/openssh"];
    real == Path::new("/usr/bin/ssh") || (real.ends_with("bin/ssh") && homebrew.iter().any(|at| real.starts_with(at)))
}

/// The words of a shell command without anything but quotes, `~`, and `$HOME`; none for one that has more.
pub fn shell_words(command: &str, home: &Path) -> Option<Vec<String>> {
    let home_text = home.to_string_lossy();
    let command = command.replace("${HOME}", &home_text).replace("$HOME", &home_text);
    // Each word, and whether its start was quoted: then `~` stands for itself.
    let (mut words, mut word, mut quote) = (Vec::new(), None::<(String, bool)>, None);
    let mut letters = command.chars();
    while let Some(letter) = letters.next() {
        match (quote, letter) {
            (Some(open), letter) if letter == open => quote = None,
            (Some('\''), letter) => word.get_or_insert_default().0.push(letter),
            (_, '$' | '`') => return None,
            (None, '\'' | '"') => {
                quote = Some(letter);
                word.get_or_insert((String::new(), true));
            }
            // Between double quotes, only before what has a meaning there.
            (Some(_), '\\') => {
                let next = letters.next()?;
                if !['"', '\\', '$', '`'].contains(&next) {
                    word.get_or_insert_default().0.push('\\');
                }
                word.get_or_insert_default().0.push(next);
            }
            (None, '\\') => word.get_or_insert((String::new(), true)).0.push(letters.next()?),
            (None, ' ' | '\t') => words.extend(word.take()),
            (None, ';' | '|' | '&' | '<' | '>' | '(' | ')' | '\n' | '#' | '*' | '?' | '[' | '{') => return None,
            (_, letter) => word.get_or_insert_default().0.push(letter),
        }
    }
    if quote.is_some() {
        return None;
    }
    words.extend(word);
    let expand = |(word, quoted): (String, bool)| match quoted {
        true => word,
        false => crate::config::expand_home(&word, home).to_string_lossy().into_owned(),
    };
    Some(words.into_iter().map(expand).collect())
}

/// `word` for a shell.
pub fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The user reads the same in the documentation and in a message: what's refused, and what to do instead.
    #[test]
    fn the_documentation_has_each_refusal() {
        let docs = include_str!("../../../../docs/daemon.md");
        let (_, section) = docs.split_once("### Git logins Piton can use\n").expect("the section");
        let (_, refused) = section
            .split_once("**Refused, and what to do instead:**\n")
            .expect("the list");
        let list = refused.trim_start().split("\n\n").next().unwrap();
        let entries: Vec<String> = format!("\n{list}")
            .split("\n- ")
            .skip(1)
            .map(|entry| entry.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();
        for kind in Kind::ALL {
            let entry = format!("**{}.**", kind.title());
            let found: Vec<&String> = entries.iter().filter(|e| e.starts_with(&entry)).collect();
            assert!(
                matches!(found[..], [one] if one.ends_with(kind.instead())),
                "{kind:?}: {found:?}"
            );
        }
        assert_eq!(entries.len(), Kind::ALL.len());
        let all = section.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(all.contains(MEANWHILE));
    }

    #[test]
    fn a_message_names_the_place_and_the_way_out() {
        let refusal = SetupRefusal {
            server: "git.example.com".into(),
            kind: Kind::ProxyCommand,
            setting: "ProxyCommand".into(),
            place: Place::Line {
                file: "/me/.ssh/config".into(),
                line: 12,
            },
        };
        let said = refusal.to_string();
        assert!(
            said.starts_with(
                "Piton can't sign in to git.example.com: `ProxyCommand` in /me/.ssh/config, line 12, runs a program"
            ) && said.contains("Use `ProxyJump`")
                && said.ends_with(MEANWHILE),
            "{said}"
        );
    }

    #[test]
    fn only_known_helpers_pass() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (own, bin) = (root.join("git core"), root.join("bin"));
        for folder in [&own, &bin] {
            std::fs::create_dir(folder).unwrap();
        }
        let program = |file: PathBuf| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(&file, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        for name in ["osxkeychain", "store", "cache", "mine"] {
            program(own.join(format!("git-credential-{name}")));
        }
        for name in ["gh", "glab", "git-credential-osxkeychain"] {
            program(bin.join(name));
        }
        let env: Env = [("PATH".to_string(), bin.display().to_string())].into();
        let parse = |value: &str| Helper::parse(value, &own, &env, Path::new("/me"));
        let at = |name: &str| quoted(&own.join(name).to_string_lossy());
        let gh = quoted(&bin.join("gh").to_string_lossy());
        for (value, setting) in [
            ("osxkeychain", format!("!{}", at("git-credential-osxkeychain"))),
            ("store", format!("!{}", at("git-credential-store"))),
            (
                "store --file ~/my\\ logins",
                format!("!{} '--file=/me/my logins'", at("git-credential-store")),
            ),
            (
                "store --file='/a b'",
                format!("!{} '--file=/a b'", at("git-credential-store")),
            ),
            (
                "cache --timeout 60 --socket=/me/s",
                format!("!{} '--timeout=60' '--socket=/me/s'", at("git-credential-cache")),
            ),
            ("!gh auth git-credential", format!("!{gh} 'auth' 'git-credential'")),
        ] {
            let helper = parse(value).unwrap_or_else(|| panic!("{value}"));
            assert_eq!(helper.setting(), setting, "{value}");
        }
        let path = own
            .join("git-credential-osxkeychain")
            .to_string_lossy()
            .replace(' ', "\\ ");
        assert!(parse(&path).is_some(), "Git's own, by its path");
        for other in [
            "mine",
            "manager",
            "!glab auth git-credential",
            "gh auth git-credential",
            "!gh auth sunflower",
            "!gh auth git-credential; x",
            "!osxkeychain",
            "!f() { echo password=made-up; }; f",
            "!echo password=\"$MY_LOGIN\"",
            "osxkeychain sunflower",
            "store --file=sunflower",
            "store --file=~/x",
            "store --other=/x",
            "cache --timeout=sunflower",
            "cache --timeout",
            "/usr/local/share/gcm-core/git-credential-manager",
            &bin.join("git-credential-osxkeychain").to_string_lossy(),
        ] {
            assert_eq!(parse(other), None, "{other}");
        }
    }

    const GH_CLOSED: &str = "warning: failed to load config: open /x/config.yml: operation not permitted\nfailed to create \
                             root command: failed to read configuration: open /x/config.yml: operation not permitted\n";

    #[test]
    fn each_setting_of_ssh_is_sorted_by_what_it_names() {
        let only_sound = [
            "rekeylimit",
            "verifyhostkeydns",
            "addkeystoagent",
            "hostkeyalgorithms",
            "hostkeyalias",
            "pubkeyacceptedalgorithms",
            "pubkeyacceptedkeytypes",
            "pubkeyauthentication",
            "stricthostkeychecking",
            "updatehostkeys",
            "usekeychain",
        ];
        crate::project::passed_on::check(&ALLOWED, &only_sound);
    }

    #[test]
    fn an_unknown_outcome_is_never_no_login() {
        let (own, program) = (PathBuf::from("/git"), PathBuf::from("/bin/gh"));
        let keychain = Helper::Osxkeychain { program: own.clone() };
        let store = Helper::Store {
            program: own,
            file: None,
        };
        let gh = Helper::Gh { program };
        let is = |helper: &Helper, status, out, err| match helper.outcome(status, out, err) {
            Ok(Outcome::Login(login)) => login,
            Ok(Outcome::None) => "none".into(),
            Ok(Outcome::Closed) => "closed".into(),
            Err(_) => "unknown".into(),
        };
        for (helper, status, out, err, expected) in [
            (&keychain, Some(0), "username=u\npassword=p\n", "", "p"),
            (&keychain, Some(0), "", "", "none"),
            (&keychain, Some(128), "", "fatal: failed to get: -50\n", "closed"),
            (&keychain, Some(128), "", "fatal: failed to get: -51\n", "unknown"),
            (&store, Some(0), "", "", "none"),
            (
                &store,
                Some(128),
                "",
                "fatal: unable to open /x: Operation not permitted\n",
                "closed",
            ),
            (
                &store,
                Some(128),
                "",
                "fatal: unable to open /x: Input/output error\n",
                "unknown",
            ),
            (&store, Some(128), "", "fatal: failed to get: -50\n", "unknown"),
            (&gh, Some(1), "", "", "none"),
            (&gh, Some(0), "", "", "unknown"),
            (&gh, Some(1), "", "warning", "unknown"),
            (&gh, Some(1), "", GH_CLOSED, "closed"),
            (&gh, Some(0), "", GH_CLOSED, "unknown"),
            (
                &gh,
                Some(1),
                "",
                "warning: failed to load config: open /x: permission denied",
                "unknown",
            ),
            (&gh, Some(1), "password=p\n", "", "p"),
            (&gh, None, "", "", "unknown"),
        ] {
            assert_eq!(
                is(helper, status, out, err),
                expected,
                "{helper:?} {status:?} {out} {err}"
            );
        }
    }

    #[test]
    fn a_shells_words() {
        let words = |command: &str| shell_words(command, Path::new("/me"));
        assert_eq!(
            words("ssh -i ~/k -F '/a b' \"c \\\" d\" e\\ f").unwrap(),
            ["ssh", "-i", "/me/k", "-F", "/a b", "c \" d", "e f"]
        );
        assert_eq!(words("a '~/x' \"$HOME/y\"").unwrap(), ["a", "~/x", "/me/y"]);
        for other in ["a; b", "a $(b)", "a `b`", "a 'open", "a *", "$X"] {
            assert_eq!(words(other), None, "{other}");
        }
    }
}
