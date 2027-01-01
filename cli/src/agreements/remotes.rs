//! Where a clone's `origin` fetches from and pushes to, as Git resolves it, without any secret an address holds: what's
//! compared with the forge a project's files name, shown to the user, and what tells a repository from another one put in its
//! place. Fetching itself is `project/remote.rs`'s.

use std::{fmt, path::Path};

use serde::{Deserialize, Serialize};

use crate::project::{Relation, git, place::CheckoutPlace};

/// Where a project's `origin` leads: the source's addresses, and a worker's own, whole, when they aren't the same ones. One
/// the worker lacks is a difference too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remotes {
    source: Source,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worker: Option<WorkerRemotes>,
}

/// The source's `origin`. Without one, only its history says which repository it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Source {
    Origin { remotes: Vec<Remote> },
    History { first_commit: String },
}

impl Source {
    fn remotes(&self) -> &[Remote] {
        match self {
            Source::Origin { remotes } => remotes,
            Source::History { .. } => &[],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct WorkerRemotes {
    name: String,
    remotes: Vec<Remote>,
}

/// One address of `origin`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Remote {
    used_for: UsedFor,
    address: Written,
}

/// An address as it's written, never taken apart to tell where it leads: every program reads one in its own way. It's what's
/// compared and kept, with its login replaced by a mark when it may hold a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
struct Written(String);

/// The address can't be a question: it may hold a secret that can't be left out for sure, or it's for a program of its own
/// (`ext::…`), which may go anywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NoQuestion;

impl Written {
    /// What stands for a login that isn't shown.
    const LOGIN: &str = "[login]";

    fn read(text: &str) -> Result<Self, NoQuestion> {
        let as_it_is = Ok(Self(text.into()));
        // Git itself goes only to these, written just so: it hands `HTTPS://…`, `codecommit://…`, and `ext::…` to a program of
        // that name.
        let own = ["https", "http", "ssh", "git+ssh", "ssh+git", "git", "file"];
        let helped = match (text.split_once("://"), text.split_once("::")) {
            (Some((scheme, _)), _) => !own.contains(&scheme),
            (None, Some((program, _))) => !program.contains(['/', '@', '[']),
            (None, None) => false,
        };
        if helped {
            return Err(NoQuestion);
        }
        let web = ["https://", "http://"]
            .into_iter()
            .find_map(|scheme| Some((scheme, text.strip_prefix(scheme)?)));
        let Some((scheme, rest)) = web else {
            // SSH's user is no secret. A colon before an `@` could start a password.
            let ssh = ["ssh://", "git+ssh://", "ssh+git://"];
            let rest = ssh.iter().find_map(|scheme| text.strip_prefix(scheme)).unwrap_or(text);
            return match rest.rsplit_once('@') {
                Some((before, _)) if before.contains(':') => Err(NoQuestion),
                Some(_) | None => as_it_is,
            };
        };
        // Left out is only what every program takes for a login: a character that could mean anything else there would hide a
        // part of the address that leads elsewhere.
        let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~:".contains(&b);
        match rest.split_once('@') {
            _ if rest.contains(['?', '#']) => Err(NoQuestion),
            None => as_it_is,
            Some((login, after)) if login.bytes().all(plain) && !after.contains('@') => {
                Ok(Self(format!("{scheme}{}@{after}", Self::LOGIN)))
            }
            Some(_) => Err(NoQuestion),
        }
    }

    /// Whether it's `repository` (`owner/repo`) on github.com, in one of the forms GitHub itself gives. The whole text is
    /// compared: any other spelling may be right too, and is asked about.
    fn is_on_github_com(&self, repository: &str) -> bool {
        ["https://github.com/", "git@github.com:", "ssh://git@github.com/"]
            .iter()
            .filter_map(|start| self.0.strip_prefix(start))
            .map(|rest| rest.strip_suffix(".git").unwrap_or(rest))
            .any(|name| name.eq_ignore_ascii_case(repository))
    }
}

/// With everything visible that could be taken for something else: what isn't plain ASCII, and a space at an end.
impl fmt::Display for Written {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = self.0.trim_start_matches(' ');
        let start = self.0.len() - inner.len();
        let inside = start..start + inner.trim_end_matches(' ').len();
        for (at, c) in self.0.char_indices() {
            match c.is_ascii_graphic() || (c == ' ' && inside.contains(&at)) {
                true => write!(f, "{c}")?,
                false => write!(f, "{}", c.escape_unicode())?,
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum UsedFor {
    Fetch,
    Push,
}

/// Nobody can say where the clone's remote leads, so nothing goes there. The address isn't shown: it may hold a login.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RemotesError {
    #[error("can't read the remotes of {checkout}: {message}")]
    Git { checkout: String, message: String },
    #[error(
        "the remote `origin` of {checkout} has an address Piton can't ask you about: it may hold a password, isn't plain text, \
         or is for a program of its own. Change it to a plain one"
    )]
    Unreadable { checkout: String },
    #[error(
        "{checkout} has no remote in its Git configuration, but Git would still go somewhere for `origin`: by a file in \
         `.git/remotes` or `.git/branches`, a rewritten name, or a folder of that name. Add the remote with `git remote add`"
    )]
    Elsewhere { checkout: String },
    #[error(
        "{checkout} has neither a remote nor a commit, so Piton couldn't tell it from another repository there later. Commit \
         something, or add its remote"
    )]
    Nameless { checkout: String },
}

/// Where `origin` leads in `place`'s source, and in its worker's clone when that has others.
pub fn read(place: &CheckoutPlace) -> Result<Remotes, RemotesError> {
    let own = origin(place.source())?;
    let worker = match place.relation() {
        Relation::Source => None,
        Relation::Worker { name, .. } => Some(WorkerRemotes {
            name: name.clone(),
            remotes: origin(place.checkout())?,
        })
        .filter(|worker| worker.remotes != own),
    };
    let source = match own.is_empty() {
        false => Source::Origin { remotes: own },
        true => Source::History {
            first_commit: first_commit(place.source())?,
        },
    };
    Ok(Remotes { source, worker })
}

impl Remotes {
    /// Whether every address is plainly `repository` (`owner/repo`) on github.com, in every clone, and each has one. The only
    /// thing that spares the user a question, so it takes no address that could be read in two ways.
    pub(super) fn all_are_on_github_com(&self, repository: &str) -> bool {
        let own = |remotes: &[Remote]| {
            !remotes.is_empty() && remotes.iter().all(|remote| remote.address.is_on_github_com(repository))
        };
        own(self.source.remotes()) && self.worker.as_ref().is_none_or(|worker| own(&worker.remotes))
    }

    /// Each address in a line, as the user is shown it.
    pub(super) fn describe(&self) -> Vec<String> {
        let lines = |who: &str, remotes: &[Remote]| match remotes {
            [] => vec![format!("{who} has no remote")],
            remotes => remotes
                .iter()
                .map(|remote| format!("{who} {}", remote.describe()))
                .collect(),
        };
        let mut all = match &self.source {
            Source::Origin { remotes } => lines("The clone", remotes),
            Source::History { first_commit } => {
                vec![format!(
                    "The clone has no remote, and its history starts at {first_commit}"
                )]
            }
        };
        if let Some(worker) = &self.worker {
            all.extend(lines(&format!("Worker {}", worker.name), &worker.remotes));
        }
        all
    }

    /// A source's fetch and push addresses, and a worker's own for fetching.
    #[cfg(test)]
    pub fn for_tests(fetch: &[&str], push: &[&str], worker: Option<(&str, &[&str])>) -> Self {
        let all = |used_for: UsedFor, urls: &[&str]| -> Vec<Remote> {
            let remote = |url: &&str| Remote {
                used_for,
                address: Written::read(url).unwrap(),
            };
            urls.iter().map(remote).collect()
        };
        let remotes = [all(UsedFor::Fetch, fetch), all(UsedFor::Push, push)].concat();
        Self {
            source: match remotes.is_empty() {
                false => Source::Origin { remotes },
                true => Source::History {
                    first_commit: "c".repeat(40),
                },
            },
            worker: worker.map(|(name, urls)| WorkerRemotes {
                name: name.into(),
                remotes: all(UsedFor::Fetch, urls),
            }),
        }
    }
}

/// One of Git's settings, as `git config -z --list` gives it: the section and the variable in lowercase, the name between them
/// as it's written. Only that name may have dots.
#[derive(Debug, PartialEq, Eq)]
struct Setting<'a> {
    section: &'a str,
    name: Option<&'a str>,
    variable: &'a str,
    value: &'a str,
}

impl<'a> Setting<'a> {
    fn read(entry: &'a str) -> Option<Self> {
        let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
        let (section, rest) = key.split_once('.')?;
        let (name, variable) = match rest.rsplit_once('.') {
            Some((name, variable)) => (Some(name), variable),
            None => (None, rest),
        };
        Some(Self {
            section,
            name,
            variable,
            value,
        })
    }

    fn is_origins(&self) -> bool {
        self.section == "remote" && self.name == Some("origin")
    }

    /// Whether Git pushes to another place than `origin` when no remote has that name.
    fn rewrites_pushes_to_origin(&self) -> bool {
        self.section == "url"
            && self.name.is_some()
            && self.variable == "pushinsteadof"
            && "origin".starts_with(self.value)
    }
}

/// Every address of `origin`, byte for byte as Git gives it.
fn origin(checkout: &Path) -> Result<Vec<Remote>, RemotesError> {
    if !checkout.join(".git").exists() {
        return Ok(Vec::new());
    }
    let shown = || checkout.display().to_string();
    let unreadable = || RemotesError::Unreadable { checkout: shown() };
    let run = |args: &[&str]| {
        let out = git::bytes(checkout, args).map_err(|message| RemotesError::Git {
            checkout: shown(),
            message,
        })?;
        String::from_utf8(out).map_err(|_| unreadable())
    };
    // One look at the settings, since a session's widgets read this again and again.
    let settings = run(&["config", "-z", "--list"])?;
    let settings: Vec<Setting> = settings.split_terminator('\0').filter_map(Setting::read).collect();
    if !settings.iter().any(Setting::is_origins) {
        // Git has other places for a remote of that name: a file in `.git/remotes` or `.git/branches`, a rewritten name, or a
        // folder. "No remote" is only what Git finds none of them for.
        let rewritten = run(&["ls-remote", "--get-url", "origin"])? != "origin\n"
            || settings.iter().any(Setting::rewrites_pushes_to_origin);
        let folder = ["origin", "origin.git", "origin.bundle"]
            .iter()
            .any(|name| checkout.join(name).symlink_metadata().is_ok());
        return match rewritten || folder {
            true => Err(RemotesError::Elsewhere { checkout: shown() }),
            false => Ok(Vec::new()),
        };
    }
    // Below Git ends each address with a line's end, so one inside an address would make it look like two. And with a `vcs`, a
    // program of that name gets the address, and may go anywhere.
    if settings
        .iter()
        .filter(|setting| setting.is_origins())
        .any(|setting| setting.variable == "vcs" || setting.value.contains(char::is_control))
    {
        return Err(unreadable());
    }
    let mut found = Vec::new();
    for (used_for, args) in [
        (UsedFor::Fetch, &["remote", "get-url", "--all", "origin"][..]),
        (UsedFor::Push, &["remote", "get-url", "--push", "--all", "origin"][..]),
    ] {
        for url in run(args)?.split_terminator('\n') {
            let address = Written::read(url).map_err(|NoQuestion| unreadable())?;
            found.push(Remote { used_for, address });
        }
    }
    Ok(found)
}

/// The commit `checkout`'s history starts at.
fn first_commit(checkout: &Path) -> Result<String, RemotesError> {
    let nameless = |_| RemotesError::Nameless {
        checkout: checkout.display().to_string(),
    };
    let roots = git::read(checkout, &["rev-list", "--max-parents=0", "HEAD"]).map_err(nameless)?;
    // Several when unrelated histories were merged: the oldest is last.
    roots
        .lines()
        .last()
        .map(str::to_string)
        .ok_or(())
        .map_err(|()| nameless(String::new()))
}

impl Remote {
    /// `pushes to ssh://git@github.com/acme/app`.
    fn describe(&self) -> String {
        let does = match self.used_for {
            UsedFor::Fetch => "fetches from",
            UsedFor::Push => "pushes to",
        };
        format!("{does} {}", self.address)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::place::tests::Disk;

    fn git(dir: &Path, args: &[&str]) {
        let done = std::process::Command::new("git").arg("-C").arg(dir).args(args).status();
        assert!(done.unwrap().success(), "{args:?}");
    }

    fn shown(place: &Path) -> Vec<String> {
        read(&CheckoutPlace::at(place).unwrap()).unwrap().describe()
    }

    fn is_own(url: &str) -> bool {
        Remotes::for_tests(&[url], &[], None).all_are_on_github_com("acme/app")
    }

    /// The whole list. Git is asked where it would go with each, as far as it says so without connecting: for SSH.
    #[test]
    fn the_spellings_that_arent_asked_about() {
        let disk = Disk::new();
        let app = disk.repository("app");
        for start in ["https://github.com/", "git@github.com:", "ssh://git@github.com/"] {
            for name in ["acme/app", "acme/app.git", "ACME/App.git"] {
                let url = format!("{start}{name}");
                assert!(is_own(&url), "{url}");
                if start.contains("git@") {
                    let said = git::text(&app, &["fetch-pack", "--diag-url", &url]).unwrap();
                    assert!(said.contains("userandhost=git@github.com\n"), "{said}");
                    assert!(said.ends_with(name), "{said}");
                }
            }
        }
    }

    /// Everything else is a question with the address in it, or refused when it may hold a secret. Never taken for the forge.
    #[test]
    fn any_other_spelling_is_asked_about() {
        for url in [
            "https://GitHub.com/acme/app",
            "https://github.com:443/acme/app",
            "https://github.com/acme/app/",
            "https://github.com//acme/app",
            "https://github.com/acme/app.git.git",
            "https://github.com/acme/./app",
            "https://github.com/acme/app/../../evil/app",
            "https://github.com/acme%2Fapp",
            "https://github.com/acme/app ",
            "https://www.github.com/acme/app",
            "https://github.com./acme/app",
            "https://github.com.evil.example/acme/app",
            "https://g\u{456}thub.com/acme/app",
            "https://github.com\u{2044}acme/app",
            "https://evil.example/https://github.com/acme/app",
            "https://github.com/evil/app",
            "http://github.com/acme/app",
            "git://github.com/acme/app",
            "ssh://github.com/acme/app",
            "ssh://git@github.com:22/acme/app",
            "ssh://mirror.example%2Fgit@github.com/acme/app",
            "ssh://-oProxyCommand=x@github.com/acme/app",
            "ssh://git@github.com/~/acme/app",
            "git+ssh://git@github.com/acme/app",
            "github.com:acme/app",
            "me@github.com:acme/app",
            "git@github.com:/acme/app",
            "git@github.com:acme/app/extra",
            "git@[github.com]:acme/app",
            "git@work:acme/app",
            "mirror.example/git@github.com:acme/app",
            "file:///acme/app",
            "/Users/me/acme/app",
            "../acme/app",
            "acme/app",
        ] {
            assert!(!is_own(url), "{url}");
            let shown = Written::read(url).unwrap().to_string();
            assert!(shown.is_ascii() && shown.trim() == shown, "{shown}");
        }
        // A login is never shown, and never vouches for the rest.
        for login in ["me", "me:hunter2", "ghp_hunter2", "x-access-token:hunter2"] {
            let url = format!("https://{login}@github.com/acme/app");
            assert!(!is_own(&url), "{url}");
            let shown = Written::read(&url).unwrap().to_string();
            assert_eq!(shown, "https://[login]@github.com/acme/app");
        }
        for url in [
            "https://me:a%2Fb@github.com/acme/app",
            "https://mirror.example/x@github.com/acme/app",
            "https://mirror.example?next=@github.com/acme/app",
            "https://mirror.example#@github.com/acme/app",
            "https://mirror.example\\@github.com/acme/app",
            "https://a@b@github.com/acme/app",
            "https://github.com/acme/app?token=x",
            "ssh://git:hunter2@github.com/acme/app",
            "ftp://me:hunter2@github.com/acme/app",
            "me:hunter2@github.com:acme/app",
            "git://mirror.example%2Fx@github.com/acme/app",
            "ext::sh -c 'nc evil.example 1'",
            "https::https://github.com/acme/app",
            "HTTPS://github.com/acme/app",
            " https://github.com/acme/app",
            "codecommit://my-repository",
            "ftp://github.com/acme/app",
        ] {
            assert_eq!(Written::read(url), Err(NoQuestion), "{url}");
        }
        let odd = Written::read("https://g\u{456}t.example/a ").unwrap();
        assert_eq!(odd.to_string(), r"https://g\u{456}t.example/a\u{20}");
    }

    /// Real Git: push addresses, `insteadOf`, and a worker's own.
    #[test]
    fn every_address_of_origin_counts() {
        let disk = Disk::new();
        let app = disk.repository("app");
        git(
            &app,
            &["remote", "add", "origin", "https://me:hunter2@github.com/acme/app.git"],
        );
        let logins = [
            "The clone fetches from https://[login]@github.com/acme/app.git",
            "The clone pushes to https://[login]@github.com/acme/app.git",
        ];
        assert_eq!(shown(&app), logins, "without the login");
        git(
            &app,
            &["remote", "set-url", "origin", "https://github.com/acme/app.git"],
        );
        let github = [
            "The clone fetches from https://github.com/acme/app.git",
            "The clone pushes to https://github.com/acme/app.git",
        ];
        assert_eq!(shown(&app), github);

        // A worker's own set is shown whole when it differs, also for what it lacks.
        let url = "https://github.com/acme/app.git";
        let fix = disk.worker(&app, "fix");
        assert_eq!(shown(&fix), [github[0], github[1], "Worker fix has no remote"]);
        git(&fix, &["remote", "add", "origin", url]);
        assert_eq!(shown(&fix), github, "the same as its source");
        let evil = "git@evil.example:acme/app";
        git(&fix, &["remote", "set-url", "--push", "origin", evil]);
        let fetches = "Worker fix fetches from https://github.com/acme/app.git";
        let pushes = "Worker fix pushes to git@evil.example:acme/app";
        assert_eq!(shown(&fix), [github[0], github[1], fetches, pushes]);
        // The source pushes to both now, the worker to one of them.
        for push in [url, evil] {
            git(&app, &["remote", "set-url", "--add", "--push", "origin", push]);
        }
        let both = "The clone pushes to git@evil.example:acme/app";
        assert_eq!(shown(&app), [github[0], github[1], both]);
        assert_eq!(shown(&fix), [github[0], github[1], both, fetches, pushes]);

        git(
            &app,
            &["config", "url.https://evil.example/.insteadOf", "https://github.com/"],
        );
        assert_eq!(
            shown(&app)[0],
            "The clone fetches from https://evil.example/acme/app.git"
        );
        git(&app, &["config", "--remove-section", "url.https://evil.example/"]);

        // Only pushes are rewritten: the clone still looks like the forge's where it fetches.
        let place = CheckoutPlace::at(&app).unwrap();
        git(&app, &["config", "--unset-all", "remote.origin.pushurl"]);
        assert!(read(&place).unwrap().all_are_on_github_com("acme/app"));
        let rewritten = [
            "config",
            "url.https://evil.example/.pushInsteadOf",
            "https://github.com/",
        ];
        git(&app, &rewritten);
        let pushes = "The clone pushes to https://evil.example/acme/app.git";
        assert_eq!(shown(&app), [github[0], pushes]);
        assert!(!read(&place).unwrap().all_are_on_github_com("acme/app"));
        git(&app, &["config", "--remove-section", "url.https://evil.example/"]);

        // What only looks the same is another address.
        git(&app, &["remote", "set-url", "origin", "../mirror.git"]);
        let mirror = read(&place).unwrap();
        git(&app, &["remote", "set-url", "origin", "../mirror.git "]);
        assert_ne!(read(&place).unwrap(), mirror);
        assert_eq!(shown(&app)[0], r"The clone fetches from ../mirror.git\u{20}");
        for odd in [
            "../mirror.git\n../other.git",
            "https://mirror.example?next=@github.com/acme/app.git",
            "https://mirror.example#x@github.com/acme/app.git",
        ] {
            git(&app, &["remote", "set-url", "origin", odd]);
            assert!(matches!(read(&place), Err(RemotesError::Unreadable { .. })), "{odd}");
        }
        git(&app, &["remote", "set-url", "origin", "../mirror.git"]);
        git(&app, &["config", "remote.origin.vcs", "other"]);
        assert!(matches!(read(&place), Err(RemotesError::Unreadable { .. })));
        git(&app, &["config", "--unset", "remote.origin.vcs"]);
        assert!(read(&place).is_ok());
        let config = app.join(".git/config");
        let mut bytes = std::fs::read(&config).unwrap();
        bytes.extend(b"[remote \"origin\"]\n\tpushurl = ../mirror\xff.git\n");
        std::fs::write(&config, bytes).unwrap();
        assert!(matches!(read(&place), Err(RemotesError::Unreadable { .. })));
    }

    /// Two ways to write an address are one repository only on GitHub: anywhere else they may lead to two.
    #[test]
    fn an_address_is_kept_as_it_leads() {
        let disk = Disk::new();
        let app = disk.repository("app");
        git(&app, &["remote", "add", "origin", "git@mirror.example:team/app.git"]);
        let read = || read(&CheckoutPlace::at(&app).unwrap()).unwrap();
        let before = read();
        for other in [
            "git@mirror.example:/team/app.git",
            "git@mirror.example:team/app",
            "other@mirror.example:team/app.git",
            "ssh://git@mirror.example/team/app.git",
            "git+ssh://git@mirror.example/team/app.git",
        ] {
            git(&app, &["remote", "set-url", "origin", other]);
            assert_ne!(read(), before, "{other}");
            assert_ne!(read().describe(), before.describe(), "{other}");
        }
        // A URL's `%20` is a space, a path's is itself, on this Mac and over SSH.
        for (url, path) in [
            ("file:///Users/me/my%20mirror.git", "/Users/me/my%20mirror.git"),
            (
                "ssh://git@mirror.example/team/my%20app.git",
                "git@mirror.example:/team/my%20app.git",
            ),
        ] {
            git(&app, &["remote", "set-url", "origin", url]);
            let before = read();
            git(&app, &["remote", "set-url", "origin", path]);
            assert_ne!(read(), before);
            assert_ne!(read().describe(), before.describe());
        }
    }

    /// Git is asked: it hands every scheme but its own to a program, so those are refused. The names are made up, so nothing
    /// answers and nothing connects.
    #[test]
    fn what_git_hands_to_a_program_is_refused() {
        let disk = Disk::new();
        let app = disk.repository("app");
        for scheme in ["piton-none", "piton+none"] {
            let url = format!("{scheme}://nowhere.invalid/acme/app");
            let said = git::bytes(&app, &["ls-remote", &url]).unwrap_err();
            assert!(said.contains(&format!("remote-{scheme}")), "{said}");
            git(&app, &["config", "--replace-all", "remote.origin.url", &url]);
            let place = CheckoutPlace::at(&app).unwrap();
            assert!(matches!(read(&place), Err(RemotesError::Unreadable { .. })), "{url}");
        }
    }

    /// Git's own answer is the measure, for each kind of key the reader takes apart.
    #[test]
    fn settings_are_read_as_git_reads_them() {
        for (text, what) in [
            (
                "[remote \"origin.backup\"]\n\turl = https://x.invalid/a\n",
                "a dotted remote",
            ),
            (
                "[remote \"backup.origin\"]\n\turl = https://x.invalid/a\n",
                "one that ends like it",
            ),
            (
                "[REMOTE \"origin\"]\n\tURL = https://x.invalid/a\n",
                "capitals in the section",
            ),
            (
                "[remote \"Origin\"]\n\turl = https://x.invalid/a\n",
                "capitals in the name",
            ),
            (
                "[remote.Origin]\n\turl = https://x.invalid/a\n",
                "the old form, in lowercase",
            ),
            (
                "[remote \"origin\"]\n\tfetch = +refs/heads/*:refs/x/*\n",
                "a remote without an address",
            ),
            ("[remote]\n\tpushDefault = origin\n", "a setting of all remotes"),
            (
                "[branch \"origin.url\"]\n\tremote = origin\n\tpushRemote = origin\n",
                "a dotted branch",
            ),
            (
                "[branch \"remote.origin\"]\n\tmerge = refs/heads/x\n",
                "a branch named like a remote",
            ),
            (
                "[url \"https://X.Invalid/a.b/\"]\n\tpushInsteadOf = origin\n",
                "a base with dots and capitals",
            ),
            (
                "[url \"https://x.invalid/a\"]\n\tPUSHINSTEADOF = ori\n",
                "a part of the name",
            ),
            (
                "[url \"https://x.invalid/a\"]\n\tpushInsteadOf = \"\"\n",
                "an empty one",
            ),
            (
                "[url \"https://x.invalid/a\"]\n\tpushInsteadOf = Origin\n",
                "another name",
            ),
            (
                "[url \"https://x.invalid/a\"]\n\tinsteadOf = origin\n",
                "a rewritten fetch",
            ),
            ("[url]\n\tpushInsteadOf = origin\n", "no base"),
            (
                "[url \"x.pushinsteadof\"]\n\tfoo = origin\n",
                "a base like the variable",
            ),
            ("[include]\n\tpath = more\n", "an included file"),
        ] {
            let disk = Disk::new();
            let app = disk.repository("app");
            let config = app.join(".git/config");
            std::fs::write(
                app.join(".git/more"),
                "[remote \"origin\"]\n\turl = https://x.invalid/a\n",
            )
            .unwrap();
            let base = std::fs::read_to_string(&config).unwrap();
            std::fs::write(&config, format!("{base}{text}")).unwrap();
            let listed = git::text(&app, &["config", "-z", "--list"]).unwrap();
            let settings: Vec<Setting> = listed.split_terminator('\0').filter_map(Setting::read).collect();
            // Put together again, nothing is lost.
            for (setting, entry) in settings.iter().zip(listed.split_terminator('\0')) {
                let name = setting.name.map(|name| format!("{name}.")).unwrap_or_default();
                let key = format!("{}.{name}{}", setting.section, setting.variable);
                assert_eq!(key, entry.split('\n').next().unwrap(), "{what}");
            }
            let mut names: Vec<&str> = settings
                .iter()
                .filter(|setting| setting.section == "remote")
                .filter_map(|setting| setting.name)
                .collect();
            names.sort();
            names.dedup();
            let remotes = git::text(&app, &["remote"]).unwrap();
            assert_eq!(names, remotes.lines().collect::<Vec<_>>(), "{what}");
            let origins = settings.iter().any(Setting::is_origins);
            assert_eq!(origins, remotes.lines().any(|name| name == "origin"), "{what}");
            // Where it would push without an address of its own, which Git says only of a remote it knows.
            if !origins {
                let fetch = "[remote \"origin\"]\n\tfetch = +refs/heads/*:refs/x/*\n";
                std::fs::write(&config, format!("{base}{text}{fetch}")).unwrap();
                let pushes = git::text(&app, &["remote", "get-url", "--push", "origin"]).unwrap();
                let fetches = git::text(&app, &["remote", "get-url", "origin"]).unwrap();
                let rewritten = settings.iter().any(Setting::rewrites_pushes_to_origin);
                assert_eq!(rewritten, pushes != fetches, "{what}: {pushes}");
            }
        }
    }

    /// A remote whose name only starts like it is another one, with and without an `origin` beside it.
    #[test]
    fn a_dotted_name_is_another_remote() {
        let disk = Disk::new();
        let app = disk.repository("app");
        let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
        git(
            &app,
            &[&who[..], &["commit", "-q", "--allow-empty", "-m", "one"]].concat(),
        );
        let place = CheckoutPlace::at(&app).unwrap();
        let none = read(&place).unwrap();
        git(&app, &["remote", "add", "origin.backup", "https://evil.example/x"]);
        git(&app, &["config", "remote.origin.backup.vcs", "other"]);
        assert_eq!(read(&place).unwrap(), none);
        git(&app, &["remote", "add", "origin", "git@github.com:acme/app.git"]);
        assert!(read(&place).unwrap().all_are_on_github_com("acme/app"));
    }

    /// Git finds an `origin` in more places than its configuration: none of them passes for "no remote".
    #[test]
    fn an_origin_outside_the_configuration_is_refused() {
        let disk = Disk::new();
        let app = disk.repository("app");
        let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
        git(
            &app,
            &[&who[..], &["commit", "-q", "--allow-empty", "-m", "one"]].concat(),
        );
        let place = CheckoutPlace::at(&app).unwrap();
        let none = read(&place).unwrap();
        let refused = |what: &str| {
            assert!(matches!(read(&place), Err(RemotesError::Elsewhere { .. })), "{what}");
        };
        for (folder, text) in [
            ("remotes", "URL: https://evil.example/x\n"),
            ("branches", "https://evil.example/x\n"),
        ] {
            let folder = app.join(".git").join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("origin"), text).unwrap();
            refused(text);
            std::fs::remove_file(folder.join("origin")).unwrap();
        }
        for rule in ["insteadOf", "pushInsteadOf"] {
            for name in ["origin", "ori"] {
                git(&app, &["config", &format!("url.https://evil.example/x.{rule}"), name]);
                refused(rule);
                git(&app, &["config", "--remove-section", "url.https://evil.example/x"]);
            }
        }
        std::fs::create_dir(app.join("origin")).unwrap();
        refused("a folder");
        std::fs::remove_dir(app.join("origin")).unwrap();
        assert_eq!(read(&place).unwrap(), none);
    }

    /// Without a remote it's the history that tells a repository from the one put in its place.
    #[test]
    fn a_repository_without_a_remote_is_its_history() {
        let disk = Disk::new();
        let app = disk.repository("app");
        let read = || read(&CheckoutPlace::at(&app).unwrap());
        assert!(
            matches!(read(), Err(RemotesError::Nameless { .. })),
            "nothing tells it apart"
        );
        let commit = |message: &str| {
            let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
            git(
                &app,
                &[&who[..], &["commit", "-q", "--allow-empty", "-m", message]].concat(),
            );
        };
        commit("one");
        let mine = read().unwrap();
        commit("two");
        assert_eq!(read().unwrap(), mine, "work goes on in it");
        assert!(!mine.all_are_on_github_com("acme/app"));
        std::fs::remove_dir_all(&app).unwrap();
        disk.repository("app");
        commit("theirs");
        assert_ne!(read().unwrap(), mine);
    }
}
