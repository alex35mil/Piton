//! A tracker's or forge's credential: the variable its MCP registration authorizes with (`Authorization: Bearer ${VAR}`, as
//! the pi package reads it, or a local GitHub server's `env`), and that variable's value. For github.com and Linear, it's
//! what a session in the workspace would send:
//!
//! - behind fnox, when a `[[proxy.rules]]` secret rule for the tracker's API host fills the variable, the secret's
//!   value from `fnox get`, run as the launch runs fnox (the daemon's base environment, in the workspace);
//! - otherwise, the variable from the environment a sandboxed session gets there (the login shell's and the
//!   workspace's mise environment).
//!
//! A variable that only holds a placeholder for the API (rules for other hosts, or a lease) is an error naming the rule
//! that's missing: the daemon can't send a placeholder.
//!
//! For a server the user agreed to, the value is found only in their own setup ([`own`]): the project's files could make
//! the variable they agreed to stand for another secret.

use std::path::PathBuf;

use crate::{
    agreements::Agreed,
    config::{Approval, ResolvedMcp},
    integrations::{self, Integration},
    launch::{
        self, Prepared, SessionRuntime,
        basis::Basis,
        fnox::{FnoxError, ProxyRule, RuleSource},
        folder_check::FolderCheck,
    },
    project::place::CheckoutPlace,
    trust::WorkspaceTrust,
};

/// A credential's value. Never printed: `Debug` shows only its length.
pub struct Secret(String);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// `text` without it, in any case.
    pub fn hide(&self, text: &str) -> String {
        let (secret, lower) = (self.0.to_ascii_lowercase(), text.to_ascii_lowercase());
        if secret.is_empty() {
            return text.to_string();
        }
        let mut shown = String::with_capacity(text.len());
        let mut at = 0;
        for (start, _) in lower.match_indices(&secret) {
            shown.push_str(&text[at..start]);
            shown.push_str("[token]");
            at = start + secret.len();
        }
        shown.push_str(&text[at..]);
        shown
    }

    #[cfg(test)]
    pub fn for_tests(value: &str) -> Self {
        Secret(value.into())
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Secret({} bytes)", self.0.len())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("the MCP server {server:?} isn't registered in the workspace's mcp.json files")]
    NotRegistered { server: String },
    #[error(
        "the MCP server {server:?} doesn't name the variable that holds its token: an `Authorization: Bearer ${{VAR}}` \
         header, or for a local GitHub server `env.{GITHUB_TOKEN} = \"${{VAR}}\"`"
    )]
    NoVariable { server: String },
    #[error(
        "{variable} holds a placeholder for fnox's proxy, but no [[proxy.rules]] secret rule sends it to {host}; add \
         one (secret = the secret, domain = {host:?}, env = {variable:?}) so the tracker can be read"
    )]
    NoRuleForHost { variable: String, host: String },
    #[error("{variable} isn't set in the environment of a session in {workspace}")]
    Missing { variable: String, workspace: String },
    #[error(
        "{variable} isn't in your own setup. For {host}, Piton takes it only from your login shell or your own fnox \
         configuration, since a project's files could make it another secret"
    )]
    NotOwn { variable: String, host: String },
    #[error(
        "{file}, which fnox loads in your home folder, is in a Git repository or leads into one. The token for {host} comes \
         only from your own files: put it in fnox's global configuration"
    )]
    NotOwnFile { file: PathBuf, host: String },
    #[error("can't read your login shell's environment, where the token for {host} is looked up")]
    NoShell { host: String },
    #[error(transparent)]
    Fnox(#[from] FnoxError),
    #[error(transparent)]
    Launch(#[from] launch::LaunchError),
    #[error(transparent)]
    Integration(#[from] crate::integrations::Unavailable),
}

/// What a client signs in to, and with which variable.
#[derive(Debug, Clone)]
pub enum Access {
    GitHub(Agreed),
    Linear { variable: String },
}

/// The variable GitHub's own local MCP server reads its token from.
const GITHUB_TOKEN: &str = "GITHUB_PERSONAL_ACCESS_TOKEN";

/// How the variable's value is found, decided from the proxy's rules.
#[derive(Debug, PartialEq, Eq)]
enum Source<'a> {
    /// A secret rule for the API host fills it: fnox resolves that secret.
    Fnox { secret: &'a str },
    /// Rules fill it, but none sends a secret to the API host: only a placeholder.
    PlaceholderOnly,
    /// No rule fills it: the session's environment holds the value.
    Environment,
}

/// The variable `text` refers to: `before`, then `${VAR}`.
fn reference(text: &str, before: &str) -> Option<String> {
    text.strip_prefix(before)?
        .strip_prefix("${")?
        .strip_suffix('}')
        .filter(|var| {
            let mut chars = var.chars();
            chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
        .map(str::to_string)
}

/// The variable a GitHub `server`'s registration authorizes with: a remote one's header, or for one started by a command
/// what its `env` gives GitHub's own variable, which it inherits when `env` doesn't name it.
pub fn github_variable(servers: &ResolvedMcp, server: &str) -> Result<String, CredentialError> {
    let registration = registration(servers, server)?;
    if registration.get("command").is_none() {
        return variable(servers, server);
    }
    match registration.get("env").and_then(|env| env.get(GITHUB_TOKEN)) {
        None => Ok(GITHUB_TOKEN.into()),
        Some(value) => value
            .as_str()
            .and_then(|value| reference(value, ""))
            .ok_or_else(|| CredentialError::NoVariable { server: server.into() }),
    }
}

fn registration<'a>(
    servers: &'a ResolvedMcp,
    server: &str,
) -> Result<&'a serde_json::Map<String, serde_json::Value>, CredentialError> {
    servers
        .servers
        .iter()
        .find(|s| s.name == server)
        .map(|s| &s.config)
        .ok_or_else(|| CredentialError::NotRegistered { server: server.into() })
}

/// The variable `server`'s registration authorizes with in its header.
pub fn variable(servers: &ResolvedMcp, server: &str) -> Result<String, CredentialError> {
    let authorization = registration(servers, server)?
        .get("headers")
        .and_then(|h| h.get("Authorization"))
        .and_then(serde_json::Value::as_str);
    authorization
        .and_then(|a| reference(a, "Bearer "))
        .ok_or_else(|| CredentialError::NoVariable { server: server.into() })
}

/// Whether a rule's domain (exact, or `*.` and one label) covers `host`.
fn covers(domain: &str, host: &str) -> bool {
    match domain.strip_prefix("*.") {
        Some(rest) => host
            .split_once('.')
            .is_some_and(|(label, tail)| !label.is_empty() && tail.eq_ignore_ascii_case(rest)),
        None => domain.eq_ignore_ascii_case(host),
    }
}

fn source<'a>(rules: &'a [ProxyRule], variable: &str, host: &str) -> Source<'a> {
    let mut placeholder = false;
    for rule in rules.iter().filter(|r| r.variable == variable) {
        placeholder = true;
        match &rule.source {
            RuleSource::Secret { name } if covers(&rule.domain, host) => return Source::Fnox { secret: name },
            RuleSource::Secret { .. } | RuleSource::Lease { .. } => {}
        }
    }
    match placeholder {
        true => Source::PlaceholderOnly,
        false => Source::Environment,
    }
}

/// The value of `access`'s variable: a session's in `place` for github.com and Linear, else the user's own.
pub async fn resolve(
    context: &super::Context<'_>,
    place: &CheckoutPlace,
    lookups: &Lookups,
    access: &Access,
) -> Result<Secret, CredentialError> {
    match access {
        Access::Linear { variable } => sessions(context, place, lookups, variable, super::linear::HOST).await,
        Access::GitHub(agreed) => match agreed.host().is_github_com() {
            true => {
                let host = agreed.host().api_host();
                sessions(context, place, lookups, agreed.variable(), &host).await
            }
            false => own(context, lookups, agreed).await,
        },
    }
}

/// What a request's two roles look up once between them, when one first needs it: each starts programs.
pub struct Lookups {
    /// The trust in the workspace's settings files, as the request read it.
    files: WorkspaceTrust,
    /// What a launch there follows, which fnox is asked for.
    launch: std::sync::OnceLock<WorkspaceTrust>,
    /// The environment of the user's own login shell, whose files can take a second.
    shell: tokio::sync::OnceCell<Option<launch::Env>>,
}

impl Lookups {
    pub fn of(files: WorkspaceTrust) -> Self {
        Self {
            files,
            launch: std::sync::OnceLock::new(),
            shell: tokio::sync::OnceCell::new(),
        }
    }

    fn launch(
        &self,
        context: &super::Context<'_>,
        place: &CheckoutPlace,
    ) -> Result<&WorkspaceTrust, launch::LaunchError> {
        if let Some(known) = self.launch.get() {
            return Ok(known);
        }
        let follows = (context.launch_trust)(place, self.files.clone())?;
        Ok(self.launch.get_or_init(|| follows))
    }

    async fn shell(&self, home: &std::path::Path) -> Option<&launch::Env> {
        self.shell.get_or_init(|| launch::own_shell_env(home)).await.as_ref()
    }
}

/// The value the user's own setup has for the variable they agreed to: their fnox configuration's or their login shell's,
/// both read in their home folder, with nothing of a project.
async fn own(context: &super::Context<'_>, lookups: &Lookups, agreed: &Agreed) -> Result<Secret, CredentialError> {
    let (variable, host) = (agreed.variable().to_string(), agreed.host().api_host());
    let home = &context.config.paths.home;
    let shell = match context.config.env.login_shell {
        true => Some(
            lookups
                .shell(home)
                .await
                .ok_or_else(|| CredentialError::NoShell { host: host.clone() })?,
        ),
        // The user turned it off: only fnox can say.
        false => None,
    };
    let env = shell.cloned().unwrap_or_else(|| launch::bare_env(home));
    // The program too is the one the user's own shell finds.
    let fnox = integrations::resolve(Integration::Fnox, context.config, &env);
    let proxy = match fnox.optional()? {
        Some(program) => {
            let place = launch::fnox_files::Place {
                workspace: home,
                checkout: home,
                home,
            };
            // A yes to a repository's fnox files is for its sessions, never for this token.
            let daemon = &context.integrations.fnox_daemon;
            match launch::fnox::prepare(program, daemon, &env, place, &Approval::Own).await {
                Ok(found) => found.proxy,
                Err(FnoxError::NotAlone { file, .. }) => return Err(CredentialError::NotOwnFile { file, host }),
                Err(e) => return Err(e.into()),
            }
        }
        None => None,
    };
    let rules = proxy.as_ref().map_or(&[][..], |p| p.rules.as_slice());
    match (source(rules, &variable, &host), &proxy) {
        (Source::Fnox { secret }, Some(proxy)) => match proxy.get_own(secret).await {
            Ok(value) => Ok(Secret(value)),
            Err(FnoxError::NotAlone { file, .. }) => Err(CredentialError::NotOwnFile { file, host }),
            Err(e) => Err(e.into()),
        },
        (Source::PlaceholderOnly, _) => Err(CredentialError::NoRuleForHost { variable, host }),
        (Source::Environment, _) | (Source::Fnox { .. }, None) => shell
            .and_then(|env| env.get(&variable))
            .filter(|value| !value.trim().is_empty())
            .map(|value| Secret(value.clone()))
            .ok_or(CredentialError::NotOwn { variable, host }),
    }
}

/// The value a session in `place` would send to `host`, under the trust read for it. Refused once another repository is
/// there: its files would decide it.
async fn sessions(
    context: &super::Context<'_>,
    place: &CheckoutPlace,
    lookups: &Lookups,
    variable: &str,
    host: &str,
) -> Result<Secret, CredentialError> {
    let (variable, workspace) = (variable.to_string(), &place.workspace());
    launch::check_workspace_links(&workspace.path)?;
    let trust = lookups.launch(context, place)?;
    let filter = &trust.filter();
    let folder = FolderCheck::of(place, trust, &context.config.paths.home).map_err(launch::LaunchError::from)?;
    // fnox's rules first (milliseconds): a rule that supplies the variable needs no environment preparation.
    let proxy = match context.integrations.fnox.optional()? {
        Some(program) => {
            let place = launch::fnox_files::Place {
                workspace: &workspace.path,
                checkout: &workspace.checkout,
                home: &context.config.paths.home,
            };
            launch::fnox::prepare(
                program,
                &context.integrations.fnox_daemon,
                context.base_env,
                place,
                &filter.fnox,
            )
            .await?
            .proxy
        }
        None => None,
    };
    let rules = proxy.as_ref().map_or(&[][..], |p| p.rules.as_slice());
    match (source(rules, &variable, host), &proxy) {
        (Source::Fnox { secret }, Some(proxy)) => {
            let basis = Basis::of(place, trust, folder, Some(proxy.clone()));
            Ok(Secret(proxy.get(secret, &basis).await?))
        }
        (Source::PlaceholderOnly, _) => Err(CredentialError::NoRuleForHost {
            variable,
            host: host.into(),
        }),
        (Source::Environment, _) | (Source::Fnox { .. }, None) => {
            let launch_config = launch::resolve_config(context.config, workspace, filter)?;
            let prepared = launch::prepare(
                context.config,
                context.integrations,
                &launch_config,
                context.base_env,
                &workspace.path,
                SessionRuntime::Sandbox,
                &Basis::before_fnox(place, trust, &context.config.paths.home)?,
            )
            .await?;
            Basis::of(place, trust, folder, proxy).stands()?;
            let env = match prepared {
                Prepared::Sandbox(sandboxed) => sandboxed.env,
                Prepared::Host { env, .. } => env,
            };
            env.get(&variable)
                .filter(|v| !v.trim().is_empty())
                .map(|v| Secret(v.clone()))
                .ok_or_else(|| CredentialError::Missing {
                    variable,
                    workspace: workspace.path.display().to_string(),
                })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(source: RuleSource, domain: &str, variable: &str) -> ProxyRule {
        ProxyRule {
            source,
            domain: domain.into(),
            variable: variable.into(),
        }
    }

    fn secret(name: &str) -> RuleSource {
        RuleSource::Secret { name: name.into() }
    }

    #[test]
    fn the_rule_for_the_api_host_decides() {
        let rules = [
            rule(secret("GH"), "api.githubcopilot.com", "GITHUB_TOKEN"),
            rule(secret("GH"), "api.github.com", "GITHUB_TOKEN"),
            rule(secret("RENAMED"), "api.linear.app", "LINEAR_API_KEY"),
            rule(secret("MCP_ONLY"), "mcp.linear.app", "LINEAR_MCP"),
            rule(RuleSource::Lease { name: "forge".into() }, "api.github.com", "LEASED"),
            rule(secret("ANY"), "*.example.com", "WILD"),
        ];
        assert_eq!(
            source(&rules, "GITHUB_TOKEN", "api.github.com"),
            Source::Fnox { secret: "GH" }
        );
        // A rule's `env` can name another variable than its secret.
        assert_eq!(
            source(&rules, "LINEAR_API_KEY", "api.linear.app"),
            Source::Fnox { secret: "RENAMED" }
        );
        // Filled for another host only, or by a lease: a placeholder the API would reject.
        assert_eq!(source(&rules, "LINEAR_MCP", "api.linear.app"), Source::PlaceholderOnly);
        assert_eq!(source(&rules, "LEASED", "api.github.com"), Source::PlaceholderOnly);
        assert_eq!(source(&rules, "OTHER", "api.github.com"), Source::Environment);
        assert_eq!(source(&[], "GITHUB_TOKEN", "api.github.com"), Source::Environment);
        assert_eq!(
            source(&rules, "WILD", "api.example.com"),
            Source::Fnox { secret: "ANY" }
        );
        assert_eq!(source(&rules, "WILD", "example.com"), Source::PlaceholderOnly);
        assert_eq!(source(&rules, "WILD", "a.b.example.com"), Source::PlaceholderOnly);
    }

    fn servers(json: serde_json::Value) -> ResolvedMcp {
        let serde_json::Value::Object(servers) = json else {
            unreachable!()
        };
        ResolvedMcp {
            servers: servers
                .into_iter()
                .map(|(name, config)| {
                    let serde_json::Value::Object(config) = config else {
                        unreachable!()
                    };
                    crate::config::McpServer {
                        name,
                        config,
                        origin: crate::config::McpOrigin::File {
                            path: "/g/mcp.json".into(),
                            level: crate::config::LevelKind::Global,
                        },
                    }
                })
                .collect(),
            auto_enable_codemode: None,
        }
    }

    #[test]
    fn the_registration_names_the_variable() {
        let servers = servers(serde_json::json!({
            "github": {"url": "https://api.githubcopilot.com/mcp/", "headers": {"Authorization": "Bearer ${GITHUB_PERSONAL_ACCESS_TOKEN}"}},
            "plain": {"url": "https://x", "headers": {"Authorization": "Bearer abc"}},
            "none": {"command": "x"},
        }));
        assert_eq!(variable(&servers, "github").unwrap(), "GITHUB_PERSONAL_ACCESS_TOKEN");
        assert!(matches!(
            variable(&servers, "plain"),
            Err(CredentialError::NoVariable { .. })
        ));
        assert!(matches!(
            variable(&servers, "none"),
            Err(CredentialError::NoVariable { .. })
        ));
        assert!(matches!(
            variable(&servers, "linear"),
            Err(CredentialError::NotRegistered { .. })
        ));
    }

    #[test]
    fn a_local_github_server_names_its_variable_in_env() {
        let servers = servers(serde_json::json!({
            "remote": {"url": "https://x", "headers": {"Authorization": "Bearer ${REMOTE}"}},
            "named": {"command": "docker", "env": {"GITHUB_PERSONAL_ACCESS_TOKEN": "${GHE_TOKEN}"}},
            "inherits": {"command": "github-mcp-server", "env": {"GITHUB_HOST": "https://ghe.acme.com"}},
            "literal": {"command": "docker", "env": {"GITHUB_PERSONAL_ACCESS_TOKEN": "ghp_x"}},
        }));
        assert_eq!(github_variable(&servers, "remote").unwrap(), "REMOTE");
        assert_eq!(github_variable(&servers, "named").unwrap(), "GHE_TOKEN");
        assert_eq!(github_variable(&servers, "inherits").unwrap(), GITHUB_TOKEN);
        let literal = github_variable(&servers, "literal").unwrap_err();
        assert!(matches!(literal, CredentialError::NoVariable { .. }));
        assert!(!literal.to_string().contains("ghp_x"), "{literal}");
    }

    #[test]
    fn a_secret_never_prints_its_value() {
        assert_eq!(format!("{:?}", Secret::for_tests("ghp_x")), "Secret(5 bytes)");
    }
}
