//! Where a remote is: which addresses the daemon signs in to, and which it refuses before Git sees them.

use std::path::{Path, PathBuf};

use super::setups::Kind;

/// A remote's address the depot may use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    /// On another machine: reached with the user's login.
    Network { url: String, by: Transport },
    /// A folder on this Mac: no login is needed, and its end of a transfer runs in the clone's sandbox.
    Folder { path: PathBuf },
}

/// How Git reaches another machine, and with it what signs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// `https://` and `http://`: a credential helper.
    Web,
    /// `ssh://` and `host:path`, whatever the host is called.
    Ssh,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AddressRefusal {
    #[error("the remote's address is empty")]
    Empty,
    /// Git would start the program `git-remote-<name>` for it: `<name>::…`, or a scheme it doesn't know itself.
    #[error("{}", Kind::OtherAddress.message(&format!("`{name}…`")))]
    OtherProgram { name: String },
    /// Never names the address, which has the login in it.
    #[error("{}", Kind::LoginInTheAddress.message("the remote's address"))]
    HasALogin,
}

impl Address {
    /// `url` as Git would use it, a relative folder seen from `source`.
    pub fn parse(url: &str, source: &Path) -> Result<Self, AddressRefusal> {
        if url.is_empty() {
            return Err(AddressRefusal::Empty);
        }
        if let Some(name) = helper(url) {
            return Err(AddressRefusal::OtherProgram {
                name: format!("{name}::"),
            });
        }
        check_login(url)?;
        // In Git's own case: it looks for a program for `HTTPS`.
        match url.split_once("://") {
            Some(("file", path)) => return Ok(Self::Folder { path: path.into() }),
            Some(("https" | "http", _)) => {
                return Ok(Self::Network {
                    url: url.into(),
                    by: Transport::Web,
                });
            }
            Some(("ssh", _)) => {
                return Ok(Self::Network {
                    url: url.into(),
                    by: Transport::Ssh,
                });
            }
            Some((scheme, _)) if is_scheme(scheme) => {
                return Err(AddressRefusal::OtherProgram {
                    name: format!("{scheme}://"),
                });
            }
            Some(_) | None => {}
        }
        // Git takes a colon before any slash for `host:path`.
        let host = url.split_once(':').is_some_and(|(host, _)| !host.contains('/'));
        Ok(match host {
            true => Self::Network {
                url: url.into(),
                by: Transport::Ssh,
            },
            false => Self::Folder { path: source.join(url) },
        })
    }

    /// Its server as the user knows it.
    pub fn server(&self) -> String {
        let host = self.network().and_then(crate::project::remote::host_of);
        host.unwrap_or_else(|| "the remote".into())
    }

    /// Its URL, when it's on another machine.
    pub fn network(&self) -> Option<&str> {
        match self {
            Address::Network { url, .. } => Some(url),
            Address::Folder { .. } => None,
        }
    }

    /// What Git is given for it.
    pub fn url(&self) -> String {
        match self {
            Address::Network { url, .. } => url.clone(),
            Address::Folder { path } => path.to_string_lossy().into_owned(),
        }
    }
}

/// Refuses an address with a login in it, also one that the user's settings still rewrite.
pub fn check_login(url: &str) -> Result<(), AddressRefusal> {
    let Some((scheme, rest)) = url.split_once("://") else {
        return Ok(());
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let Some((user, _)) = authority.rsplit_once('@') else {
        return Ok(());
    };
    let web = scheme.to_ascii_lowercase().contains("http");
    // A token alone, in the user's place: a name is short, and `git` or the user's own.
    let token = crate::project::variables::looks_like_a_token(user) || (web && user.len() >= 32);
    match user.contains(':') || token {
        true => Err(AddressRefusal::HasALogin),
        false => Ok(()),
    }
}

/// The name before `::`, as Git takes it: then it starts `git-remote-<name>`.
fn helper(url: &str) -> Option<&str> {
    let (name, _) = url.split_once("::")?;
    (name.is_empty() || is_scheme(name)).then_some(name)
}

fn is_scheme(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(url: &str) -> Result<Address, AddressRefusal> {
        Address::parse(url, Path::new("/me/app"))
    }

    #[test]
    fn addresses_are_told_apart() {
        for (url, by) in [
            ("git@github.com:me/app.git", Transport::Ssh),
            ("work:me/app.git", Transport::Ssh),
            ("http-mirror:me/app.git", Transport::Ssh),
            ("https:me/app.git", Transport::Ssh),
            ("https://github.com/me/app.git", Transport::Web),
            ("https://me@example.com/app.git", Transport::Web),
            ("http://example.com/app.git", Transport::Web),
            ("ssh://git@[::1]:22/me/app.git", Transport::Ssh),
        ] {
            assert_eq!(parse(url), Ok(Address::Network { url: url.into(), by }));
        }
        for (url, path) in [
            ("/srv/app.git", "/srv/app.git"),
            ("file:///srv/app.git", "/srv/app.git"),
            ("../app.git", "/me/app/../app.git"),
            ("./odd:name", "/me/app/./odd:name"),
        ] {
            assert_eq!(parse(url), Ok(Address::Folder { path: path.into() }), "{url}");
        }
    }

    #[test]
    fn what_runs_a_command_or_holds_a_login_is_refused() {
        for url in [
            "ext::sh -c evil",
            "EXT::sh",
            "fd::3",
            "::x",
            "codecommit::eu-west-1://app",
            "git://example.com/app.git",
            "HTTPS://example.com/app.git",
            "FILE:///srv/app.git",
            "s3://bucket/app",
        ] {
            let refused = parse(url);
            assert!(
                matches!(refused, Err(AddressRefusal::OtherProgram { .. })),
                "{url}: {refused:?}"
            );
        }
        let token = format!("https://ghp_{}@github.com/me/app.git", "a".repeat(36));
        for url in [
            "https://me:made-up@example.com/app.git",
            "ssh://git:made-up@example.com/app",
            token.as_str(),
        ] {
            let refused = parse(url).unwrap_err();
            assert_eq!(refused, AddressRefusal::HasALogin);
            assert!(!refused.to_string().contains("made-up") && !refused.to_string().contains("ghp_"));
        }
        assert_eq!(parse(""), Err(AddressRefusal::Empty));
    }
}
