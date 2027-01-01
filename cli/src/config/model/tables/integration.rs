//! What `[workflows.tracker]` and `[forge]` share: a table that turns its role off (`provider = "none"`) or configures one
//! provider, chosen by `provider`, and the checked values their schemas are built from.
//!
//! The nearest table replaces a farther one whole, so a repository can turn off a role a parent folder configures.
//! Project only: a global one would become the role of every repository that has none.

use std::{fmt, num::NonZeroU64};

use serde::{Deserialize, Deserializer, Serialize};
use toml::{Spanned, de::DeValue};

use super::{ReadError, Table, TableValue};
use crate::{
    address::{Scheme, Server},
    config::model::key::Issue,
};

/// The providers of one role (`[workflows.tracker]` or `[forge]`), other than `none`: each reads its own table.
pub trait Providers: Sized + Serialize {
    /// The role's table.
    const TABLE: Table;
    /// Every provider's name, for messages.
    const NAMES: &'static [&'static str];
    /// What the role is, for the schema.
    const ROLE: &'static str;
    /// The table of `provider`; `None` when there's no such provider.
    fn read(provider: &str, value: Spanned<DeValue<'_>>) -> Option<Result<Self, ReadError>>;
    /// Values the schema accepts but Piton can't use.
    fn check(&self) -> Result<(), Issue>;
}

/// `[workflows.tracker]` or `[forge]`: off, or one provider's configuration.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum RoleTable<P> {
    /// `provider = "none"`, and nothing else.
    Off(Disabled),
    On(P),
}

/// `provider = "none"`: the role is off, also over a farther level's table.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Disabled {
    /// `none`: the role is off.
    pub provider: NoneProvider,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
pub enum NoneProvider {
    #[serde(rename = "none")]
    None,
}

/// The `provider` of a table that names it: `github` for both roles' GitHub tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
pub enum GitHubProvider {
    #[serde(rename = "github")]
    GitHub,
}

impl<P: Providers> RoleTable<P> {
    fn read_table(value: Spanned<DeValue<'_>>) -> Result<Self, ReadError> {
        let span = value.span();
        let DeValue::Table(table) = value.get_ref() else {
            return Err(ReadError::at(span, "must be a table"));
        };
        let Some(provider) = table.get("provider") else {
            return Err(ReadError::at(span, "missing field `provider`"));
        };
        let provider_span = provider.span();
        let Some(name) = provider.get_ref().as_str().map(str::to_string) else {
            return Err(ReadError::at(provider_span, "`provider` must be a string"));
        };
        match name.as_str() {
            "none" => Disabled::deserialize(toml::de::ValueDeserializer::from(value))
                .map(RoleTable::Off)
                .map_err(ReadError::from),
            _ => match P::read(&name, value) {
                Some(table) => table.map(RoleTable::On),
                None => Err(ReadError::at(
                    provider_span,
                    format!(
                        "unknown provider {name:?}, expected {}",
                        std::iter::once("none")
                            .chain(P::NAMES.iter().copied())
                            .map(|name| format!("`{name}`"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                )),
            },
        }
    }
}

/// Only for `TableValue`'s bound: tables are read with [`TableValue::read`], which keeps each error's position.
impl<'de, P: Providers> Deserialize<'de> for RoleTable<P> {
    fn deserialize<D: Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
        Err(serde::de::Error::custom(format!(
            "[{}] is read from a TOML document",
            P::TABLE.name()
        )))
    }
}

impl<P: Providers> TableValue for RoleTable<P> {
    fn read(value: Spanned<DeValue<'_>>) -> Result<Self, ReadError> {
        Self::read_table(value)
    }
    // Project only, as a whole: `Table::rule`, checked before the table is read.
    fn check(&self) -> Result<(), Issue> {
        match self {
            RoleTable::Off(_) => Ok(()),
            RoleTable::On(table) => table.check(),
        }
    }
}

/// Reads one provider's table, its `provider` included.
pub fn read_provider<T: serde::de::DeserializeOwned>(value: Spanned<DeValue<'_>>) -> Result<T, ReadError> {
    T::deserialize(toml::de::ValueDeserializer::from(value)).map_err(ReadError::from)
}

/// A string with at least one character.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct Text(String);

impl Text {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        match text.is_empty() {
            true => Err(serde::de::Error::custom("must not be empty")),
            false => Ok(Self(text)),
        }
    }
}

impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A string with at least one character, on one line: a name shown in a provider.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct Line(String);

impl Line {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for Line {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        match (text.is_empty(), text.contains(['\r', '\n'])) {
            (true, _) => Err(serde::de::Error::custom("must not be empty")),
            (false, true) => Err(serde::de::Error::custom("must be one line")),
            (false, false) => Ok(Self(text)),
        }
    }
}

/// The registered MCP server a role's calls go through: letters, digits, `_`, `.`, and `-`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct McpServerName(String);

impl McpServerName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for McpServerName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        let valid = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
        match valid {
            true => Ok(Self(name)),
            false => Err(serde::de::Error::custom(
                "must be an MCP server name: letters, digits, `_`, `.`, and `-`",
            )),
        }
    }
}

/// A GitHub repository.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Repository {
    /// The user or organization that owns it.
    pub owner: RepositoryPart,
    /// The repository's name.
    pub repo: RepositoryPart,
}

/// An owner's or a repository's name, with only the characters GitHub allows: one can't mislead where it's shown.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct RepositoryPart(String);

impl RepositoryPart {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for RepositoryPart {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        let valid = !matches!(name.as_str(), "" | "." | "..")
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
        match valid {
            true => Ok(Self(name)),
            false => Err(serde::de::Error::custom(
                "must be a GitHub name: letters, digits, `_`, `.`, and `-`",
            )),
        }
    }
}

/// The server a GitHub role is on: github.com, or a company's own GitHub Enterprise. A name, lowercase, with a port when
/// it isn't HTTPS's own. Never anything that could be read as another address: no scheme, user, path, or letters
/// outside ASCII.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GitHubHost(Server);

/// A text that isn't a server's name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("must be a server's name, like `github.com` or `ghe.example.com`, with an optional port and nothing else")]
pub struct NotAHost;

impl GitHubHost {
    const GITHUB_COM: &'static str = "github.com";

    pub fn parse(text: &str) -> Result<Self, NotAHost> {
        Server::parse(Scheme::Https, text).map(Self).map_err(|_| NotAHost)
    }

    /// What answers there: its website, and unless it's in GitHub's cloud its API.
    pub fn server(&self) -> &Server {
        &self.0
    }

    pub fn is_github_com(&self) -> bool {
        self.0.host() == Self::GITHUB_COM && self.0.other_port().is_none()
    }

    /// A company's own subdomain of GitHub's cloud (`acme.ghe.com`), whose API is at `api.` in front of it.
    fn on_ghe_com(&self) -> bool {
        let company = self.0.host().strip_suffix(".ghe.com");
        self.0.other_port().is_none() && company.is_some_and(|company| !company.contains('.'))
    }

    /// The host its API answers at: what a proxy's rule names.
    pub fn api_host(&self) -> String {
        match self.is_github_com() || self.on_ghe_com() {
            true => format!("api.{}", self.0),
            false => self.0.host().to_string(),
        }
    }

    /// Its GraphQL endpoint.
    pub fn graphql(&self) -> String {
        match self.is_github_com() || self.on_ghe_com() {
            true => format!("https://api.{}/graphql", self.0),
            false => format!("https://{}/api/graphql", self.0),
        }
    }

    /// The root of its REST API.
    pub fn rest(&self) -> String {
        match self.is_github_com() || self.on_ghe_com() {
            true => format!("https://api.{}", self.0),
            false => format!("https://{}/api/v3", self.0),
        }
    }
}

impl Default for GitHubHost {
    fn default() -> Self {
        Self::parse(Self::GITHUB_COM).expect("it's a server's name")
    }
}

impl Serialize for GitHubHost {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl fmt::Display for GitHubHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl<'de> Deserialize<'de> for GitHubHost {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse(&String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// A whole number from 1.
pub type Number = NonZeroU64;

use crate::config::model::schema::described;

described!(Text, "Text", { "type": "string", "minLength": 1 });
described!(Line, "Line", { "type": "string", "minLength": 1, "pattern": "^[^\r\n]+$" });
described!(RepositoryPart, "RepositoryPart", { "type": "string", "pattern": "^[A-Za-z0-9_.-]+$" });
described!(GitHubHost, "GitHubHost", {
    "type": "string",
    "pattern": "^[A-Za-z0-9.-]+(:[0-9]+)?$",
    "description": "A GitHub server's name: `github.com`, or a company's own, like `ghe.example.com`."
});
described!(McpServerName, "McpServerName", {
    "type": "string",
    "pattern": "^[A-Za-z0-9_.-]+$",
    "description": "The name of a registered MCP server (letters, digits, `_`, `.`, `-`), as in the project's mcp.json."
});

impl<P: Providers + schemars::JsonSchema> schemars::JsonSchema for RoleTable<P> {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        format!("{:?}Table", P::TABLE).into()
    }
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let off = generator.subschema_for::<Disabled>();
        let on = generator.subschema_for::<P>();
        let description = format!(
            "{} One provider's table ({}), or `provider = \"none\"` to turn it off. Project only: a repository's or a \
             parent folder's .piton/, never the global tier. The nearest level's table replaces a farther one whole.",
            P::ROLE,
            P::NAMES.join(", ")
        );
        schemars::json_schema!({ "description": description, "oneOf": [off, on] })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_host_has_its_own_addresses() {
        for (host, api_host, graphql, rest) in [
            (
                "GitHub.com",
                "api.github.com",
                "https://api.github.com/graphql",
                "https://api.github.com",
            ),
            (
                "ghe.acme.com:443",
                "ghe.acme.com",
                "https://ghe.acme.com/api/graphql",
                "https://ghe.acme.com/api/v3",
            ),
            (
                "ghe.acme.com:8443",
                "ghe.acme.com",
                "https://ghe.acme.com:8443/api/graphql",
                "https://ghe.acme.com:8443/api/v3",
            ),
            (
                "acme.ghe.com",
                "api.acme.ghe.com",
                "https://api.acme.ghe.com/graphql",
                "https://api.acme.ghe.com",
            ),
        ] {
            let host = GitHubHost::parse(host).unwrap();
            assert_eq!(
                (host.api_host().as_str(), host.graphql().as_str(), host.rest().as_str()),
                (api_host, graphql, rest)
            );
        }
        assert!(GitHubHost::default().is_github_com());
    }

    /// What looks like github.com is another server, or no server at all.
    #[test]
    fn a_lookalike_is_never_github_com() {
        for other in [
            "github.com.evil.example",
            "api.github.com",
            "www.github.com",
            "github.com:8443",
            "xgithub.com",
        ] {
            assert!(!GitHubHost::parse(other).unwrap().is_github_com(), "{other}");
        }
        for bad in [
            "",
            "github.com.",
            ".github.com",
            "github.com@evil.example",
            "evil.example/github.com",
            "https://github.com",
            "github.com#x",
            "github.com?x",
            "github.com\\evil",
            "github.com\n",
            " github.com",
            "g\u{456}thub.com",
            "github.com:",
            "github.com:0",
            "github.com:0443",
            "github.com:+443",
            "github.com:99999",
            "a:b@c:1",
            "[::1]",
        ] {
            assert_eq!(GitHubHost::parse(bad), Err(NotAHost), "{bad:?}");
        }
    }

    #[test]
    fn a_repository_has_a_plain_name() {
        let read = |owner: &str| {
            serde_json::from_value::<Repository>(serde_json::json!({"owner": owner, "repo": "app"})).is_ok()
        };
        assert!(read("me") && read("My_Org-1.x"));
        for bad in ["", "..", "a/b", "a b", "a\nServer: github.com", "\u{202e}moc"] {
            assert!(!read(bad), "{bad:?}");
        }
    }
}
