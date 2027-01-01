//! An address on a server, and which server it leads to: the only place that takes one apart where it decides which of the
//! servers the user agreed to gets a project's text. A Git remote's address is never taken apart (`agreements/remotes.rs`). Two addresses lead to one server when their scheme, host, and port are the same, the
//! scheme's own port filled in. What isn't written exactly is refused, never tidied up: a tidied address may lead elsewhere
//! than the one it was read from.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scheme {
    Https,
    Http,
}

impl Scheme {
    fn port(self) -> u16 {
        match self {
            Scheme::Https => 443,
            Scheme::Http => 80,
        }
    }
}

/// A server: what answers at a host's port. The host is lowercase, and only ASCII letters, digits, dots, and hyphens.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Server {
    scheme: Scheme,
    host: String,
    port: u16,
}

/// A public website whose `www.` and plain `http` are known to lead to the same place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Website {
    GitHub,
    Linear,
}

/// A text that isn't exactly a server or an address on one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("isn't exactly a server's address")]
pub struct NotExact;

impl Server {
    /// `host[:port]`, and nothing else: no user, no path, no other spelling of a number.
    pub fn parse(scheme: Scheme, text: &str) -> Result<Self, NotExact> {
        let (host, port) = match text.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (text, None),
        };
        let label = |label: &str| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        };
        if host.len() > 253 || !host.split('.').all(label) {
            return Err(NotExact);
        }
        // A host that ends in a number is read as an IPv4 address, which has many spellings: only the plain one is taken.
        let last = host.rsplit('.').next().unwrap_or(host).to_ascii_lowercase();
        let number = last.bytes().all(|b| b.is_ascii_digit()) || last.starts_with("0x");
        if number
            && !host
                .parse::<std::net::Ipv4Addr>()
                .is_ok_and(|ip| ip.to_string() == host)
        {
            return Err(NotExact);
        }
        let port = match port {
            None => scheme.port(),
            Some(text) => text
                .parse::<u16>()
                .ok()
                .filter(|port| *port > 0 && port.to_string() == text)
                .ok_or(NotExact)?,
        };
        Ok(Self {
            scheme,
            host: host.to_ascii_lowercase(),
            port,
        })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// The port, when it isn't the scheme's own.
    pub fn other_port(&self) -> Option<u16> {
        Some(self.port).filter(|port| *port != self.scheme.port())
    }

    /// Which public website it is.
    pub fn website(&self) -> Option<Website> {
        let web = self.other_port().is_none();
        match self.host.strip_prefix("www.").unwrap_or(&self.host) {
            "github.com" if web => Some(Website::GitHub),
            "linear.app" if web => Some(Website::Linear),
            _ => None,
        }
    }
}

/// `host`, with the port when it isn't the scheme's own.
impl fmt::Display for Server {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.other_port() {
            Some(port) => write!(f, "{}:{port}", self.host),
            None => f.write_str(&self.host),
        }
    }
}

/// A place on a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub server: Server,
    /// All that follows the server, as it's written: two ways to write a path may be two places.
    pub path: String,
}

impl Address {
    /// A web page's address, whole: `https://` when it names no scheme, as people type it. A login in it is refused.
    pub fn web(text: &str) -> Result<Self, NotExact> {
        if text.contains(|c: char| c.is_control() || c.is_whitespace()) {
            return Err(NotExact);
        }
        let (scheme, rest) = match text.split_once("://") {
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") => (Scheme::Https, rest),
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => (Scheme::Http, rest),
            // One further on is in the path or the query, and the server's name before it.
            Some(_) | None => (Scheme::Https, text),
        };
        let (server, path) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
        Ok(Self {
            server: Server::parse(scheme, server)?,
            path: path.into(),
        })
    }
}

/// Which of a project's servers a text is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Named<'a> {
    /// None of them, or there's only one.
    Nobody,
    One(&'a Server),
    /// Several, or one that isn't written exactly.
    Unclear,
}

/// Which of `servers` the words in `text` name, alone or in an address, so that none of them is told of another's. In doubt
/// it's unclear: the name of one is in there, but not as exactly that server.
pub fn named<'a>(text: &str, servers: &'a [Server]) -> Named<'a> {
    if servers.iter().all(|server| *server == servers[0]) {
        return Named::Nobody;
    }
    // Everything that a server's name, port, or login can be written with; all beyond ASCII, since a browser may read it as
    // ASCII.
    let part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '@' | '%') || !c.is_ascii();
    let mut found: Vec<&Server> = Vec::new();
    // The text without what was found.
    let mut rest = String::new();
    let mut at = 0;
    while let Some(start) = text[at..].find(part).map(|start| at + start) {
        rest.push_str(&text[at..start]);
        let end = text[start..].find(|c| !part(c)).map_or(text.len(), |end| start + end);
        at = end;
        // A sentence's own punctuation, unless the address goes on.
        let run = match text[end..].starts_with(['/', '?', '#']) {
            true => &text[start..end],
            false => text[start..end].trim_end_matches(['.', ':', '-']),
        };
        let scheme = [("https://", Scheme::Https), ("http://", Scheme::Http)]
            .into_iter()
            .find_map(|(written, scheme)| {
                let before = text.get(start.checked_sub(written.len())?..start)?;
                before.eq_ignore_ascii_case(written).then_some(scheme)
            });
        match Server::parse(scheme.unwrap_or(Scheme::Https), run) {
            Ok(server) => {
                let same =
                    |own: &&Server| server == **own || server.website().is_some_and(|site| own.website() == Some(site));
                match servers.iter().find(same) {
                    Some(own) => {
                        found.push(own);
                        rest.push(' ');
                    }
                    None => rest.push_str(&text[start..end]),
                }
            }
            Err(NotExact) if scheme.is_some() => return Named::Unclear,
            Err(NotExact) => rest.push_str(&text[start..end]),
        }
    }
    rest.push_str(&text[at..]);
    let rest = decoded(rest).to_lowercase();
    if servers.iter().any(|server| has_name(&rest, server.host())) {
        return Named::Unclear;
    }
    match found.as_slice() {
        [] => Named::Nobody,
        [first, others @ ..] => match others.iter().all(|other| other == first) {
            true => Named::One(first),
            false => Named::Unclear,
        },
    }
}

/// Whether `host` is in `text` as a whole name, not a part of a longer one.
fn has_name(text: &str, host: &str) -> bool {
    text.match_indices(host).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let mut after = text[at + host.len()..].chars();
        let next = after.next();
        let in_a_name = |c: char| c.is_ascii_alphanumeric() || c == '-';
        let longer = before.is_some_and(|c| in_a_name(c) || c == '.')
            || next.is_some_and(in_a_name)
            || next == Some('.') && after.next().is_some_and(in_a_name);
        !longer
    })
}

/// `text` without its percent signs' encoding, however often it was encoded.
fn decoded(mut text: String) -> String {
    loop {
        let bytes = text.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut at = 0;
        while at < bytes.len() {
            let code = bytes
                .get(at + 1..at + 3)
                .filter(|_| bytes[at] == b'%')
                .filter(|digits| digits.iter().all(u8::is_ascii_hexdigit))
                .and_then(|digits| u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok());
            out.push(code.unwrap_or(bytes[at]));
            at += if code.is_some() { 3 } else { 1 };
        }
        let shorter = String::from_utf8_lossy(&out).into_owned();
        if out.len() == text.len() {
            return text;
        }
        text = shorter;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn https(text: &str) -> Server {
        Server::parse(Scheme::Https, text).unwrap()
    }

    /// The scheme's own port is the same server, written or not; every other difference is another one.
    #[test]
    fn a_server_is_its_scheme_host_and_port() {
        assert_eq!(https("GHE.acme.com:443"), https("ghe.acme.com"));
        for other in ["ghe.acme.com:8443", "www.ghe.acme.com", "acme.com"] {
            assert_ne!(https(other), https("ghe.acme.com"), "{other}");
        }
        assert_ne!(
            Server::parse(Scheme::Http, "ghe.acme.com:443").unwrap(),
            https("ghe.acme.com")
        );
        for bad in [
            "ghe.acme.com:0443",
            "ghe.acme.com.",
            " ghe.acme.com",
            "me@ghe.acme.com",
            "ghe.acme.com/",
            "g%68e.acme.com",
            "127.1",
            "127.0.0.01",
            "2130706433",
            "0x7f000001",
        ] {
            assert_eq!(Server::parse(Scheme::Https, bad), Err(NotExact), "{bad:?}");
        }
        assert_eq!(https("127.0.0.1:80").to_string(), "127.0.0.1:80");
    }

    #[test]
    fn a_web_address() {
        let address = Address::web("HTTPS://ghe.acme.com:443/o/r?next=http://x").unwrap();
        assert_eq!(
            (address.server, address.path.as_str()),
            (https("ghe.acme.com"), "/o/r?next=http://x")
        );
        assert_eq!(
            Address::web("ghe.acme.com?x=https://github.com").unwrap().server,
            https("ghe.acme.com")
        );
        for bad in [
            "https://me@ghe.acme.com/o",
            "https://ghe.acme.com@evil.example/o",
            "https://ghe.acme.com /o",
            "https://ghe.acme.com\\@evil.example/o",
            "ssh://ghe.acme.com/o",
            "",
        ] {
            assert_eq!(Address::web(bad), Err(NotExact), "{bad:?}");
        }
    }

    /// Only a text that names one of them exactly goes to it, and only one without any of their names to all.
    #[test]
    fn the_server_a_text_names() {
        let servers = ["ghe.acme.com", "ghe.acme.com:9443", "github.com"].map(https);
        let of = |text: &str| named(text, &servers);
        for (text, server) in [
            ("https://ghe.acme.com/o/r/wiki/Secret-plan", 0),
            ("see https://GHE.acme.com:443/o/r/wiki.", 0),
            ("GHE.acme.com: it's down", 0),
            ("https://ghe.acme.com:9443/x and ghe.acme.com:9443", 1),
            ("(www.github.com/a/b/wiki)", 2),
            ("http://github.com/a/b", 2),
        ] {
            assert_eq!(of(text), Named::One(&servers[server]), "{text}");
        }
        for text in [
            "https://ghe.acme.com:7443/x",
            "http://ghe.acme.com/x",
            "https://me@ghe.acme.com/x",
            "https://ghe.acme.com./x",
            "https://ghe.acme.com:09443/x",
            "https://\u{ff47}he.acme.com/x",
            "https://ghe\u{3002}acme.com/x",
            "https%3A%2F%2Fghe.acme.com%2Fx",
            "https%253A%252F%252Fghe.acme.com%252Fx",
            "git@ghe.acme.com:o/r.git",
            "https://ghe.acme.com/x like https://github.com/a/b",
        ] {
            assert_eq!(of(text), Named::Unclear, "{text}");
        }
        for text in [
            "fix the login: again",
            "#12",
            "https://example.com/issues/1",
            "https://ghe.acme.com.example/x",
            "notgithub.com",
            "caf\u{e9} 100% done",
        ] {
            assert_eq!(of(text), Named::Nobody, "{text}");
        }
        assert_eq!(named("https://me@ghe.acme.com/x", &servers[..1]), Named::Nobody);
        assert_eq!(named("x", &[]), Named::Nobody);
    }
}
