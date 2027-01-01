//! Closing the user's Git logins to what the daemon runs in a clone: its end of a transfer, a checkout, and the hook
//! before a push. All of it may run what an agent wrote, and the daemon signs in itself (`project/depot`).

use std::path::{Path, PathBuf};

use super::{Access, Effect, PitonArea, Policy, Rule, Source, Target, rules::Apps};
use crate::launch::Env;

/// Where the user's Git logins are on this Mac, besides the keychain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitLogins {
    /// Sockets that sign in for whoever connects: SSH agents, and Git's credential cache.
    sockets: Vec<PathBuf>,
    /// Files and folders that hold logins: Git's credential store, and the forges' tools'.
    files: Vec<PathBuf>,
}

impl GitLogins {
    /// The usual places, seen from `home` and each of `environments`, with the other sockets (`named`) and
    /// `files` the user's own settings name.
    pub fn of(home: &Path, environments: &[&Env], named: &[PathBuf], files: &[PathBuf]) -> Self {
        let folder = |variable: &str, usual: &str| {
            let set = environments
                .iter()
                .filter_map(|env| env.get(variable))
                .map(PathBuf::from);
            let mut folders: Vec<PathBuf> = set.filter(|f| f.is_absolute()).collect();
            folders.push(home.join(usual));
            folders
        };
        let mut sockets: Vec<PathBuf> = environments
            .iter()
            .filter_map(|env| env.get("SSH_AUTH_SOCK"))
            .filter(|socket| !socket.is_empty())
            .map(PathBuf::from)
            .collect();
        sockets.extend_from_slice(named);
        sockets.push(home.join(".git-credential-cache"));
        sockets.extend(
            folder("XDG_CACHE_HOME", ".cache")
                .iter()
                .map(|f| f.join("git/credential")),
        );
        let mut closed = vec![home.join(".git-credentials"), home.join(".netrc")];
        closed.extend(folder("GH_CONFIG_DIR", ".config/gh"));
        closed.extend(folder("GLAB_CONFIG_DIR", ".config/glab-cli"));
        closed.push(home.join("Library/Application Support/glab-cli"));
        for config in folder("XDG_CONFIG_HOME", ".config") {
            closed.extend(["git/credentials", "gh", "glab-cli"].map(|name| config.join(name)));
        }
        closed.extend_from_slice(files);
        Self {
            sockets: with_real(sockets),
            files: with_real(closed),
        }
    }

    /// `policy` with the logins closed last, so no entry reopens them. Apps are closed too: what they start runs outside
    /// the sandbox.
    pub fn close(&self, policy: &Policy) -> Policy {
        let mut closed = policy.clone();
        let deny = |path: &PathBuf, access: Vec<Access>| Rule {
            effect: Effect::Deny,
            access,
            target: Target::Subpath { path: path.clone() },
            source: Source::Piton {
                area: PitonArea::GitLogin,
            },
        };
        let sockets = self.sockets.iter().map(|path| deny(path, vec![Access::Connect]));
        let files = self
            .files
            .iter()
            .map(|path| deny(path, vec![Access::Read, Access::Write]));
        closed.rules.extend(sockets.chain(files));
        closed.keychain = false;
        closed.apps = Apps::Closed;
        closed
    }
}

/// Each path, and where it really is: Seatbelt checks the real one.
fn with_real(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = Vec::new();
    for path in paths {
        let real = crate::agent::canonical_target(&path);
        for path in [path, real] {
            if path.is_absolute() && !all.contains(&path) {
                all.push(path);
            }
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever names a login for the daemon's Git is closed here.
    #[test]
    fn every_variable_that_names_a_login_is_closed() {
        for name in crate::project::depot::variables_naming_logins() {
            let env: Env = [(name.to_string(), "/me/place".to_string())].into();
            let logins = GitLogins::of(Path::new("/me"), &[&env], &[], &[]);
            let closed = logins.files.iter().chain(&logins.sockets);
            assert!(closed.into_iter().any(|path| path == Path::new("/me/place")), "{name}");
        }
    }
}
