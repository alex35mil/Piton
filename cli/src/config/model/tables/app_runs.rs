//! `[app_runs.<name>]`: a project's apps, each by how it's prepared, seeded, started, reloaded, reset, and stopped
//! (`crate::app_runs`). Files merge per key; a definition is checked whole once every file is merged
//! ([`AppRunsTable::definitions`]), since one file may hold only a part of it.
//!
//! A committed definition grants nothing: it runs in the sandbox the session already has, and `needs_host` only makes
//! a start ask the user. No key allows the host.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use serde::{Deserialize, Serialize};

use super::{Merge, TableValue, nearer};
use crate::config::model::{
    duration::ConfigDuration,
    key::{Issue, Key},
};

/// The project's app runs by name.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct AppRunsTable(BTreeMap<String, AppRunTable>);

/// How one of the project's apps runs. Every command runs in the checkout's top folder with `PITON_SEED` (the seed's
/// path, when a start gave one), `PITON_APP_RUN` (a name unique to the run, for a database of its own), and `ports`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AppRunTable {
    /// Run once before the first seed: installing dependencies, building.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepare: Option<String>,
    /// Puts the app's data in the state `PITON_SEED` describes, before every start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<String>,
    /// Starts the app. Required.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    /// How Piton tells that the app is ready: `url` (its `url` answers), `exit` (`start` finished, and what it launched
    /// keeps running; needs `stop`), or `{ output = "text" }` (`start` printed the text). Default: `url` when there is
    /// one, else `exit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<Ready>,
    /// Makes the running app take changed code, for an app that doesn't by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reload: Option<String>,
    /// Puts the running app back to its seed. Default: the app is stopped, seeded, and started again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<String>,
    /// Stops what Piton can't end by itself (an app macOS launched), and removes what the run made (its database).
    /// Piton then ends every process the run started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<String>,
    /// Environment variables that each get a free port, so runs of several workers don't collide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ports: Option<Vec<String>>,
    /// The app's address on this Mac, `http` or `https`; it may name a variable of `ports` (`http://localhost:$PORT`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// A Mac app's bundle in the checkout, which Open opens while the run is on the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Whether it works only on the host, outside the sandbox. A start then asks you, unless you always allowed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_host: Option<bool>,
    /// Where only one can run at a time: `checkout` (the default) or `mac` (this project's run once per Mac).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub once_per: Option<OncePer>,
    /// How long each step may take, the app getting ready included. Default: `"10m"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<ConfigDuration>,
}

/// How a started app is found ready.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Ready {
    /// Its `url` answers.
    Url,
    /// `start` finished successfully; what it launched keeps running until `stop`.
    Exit,
    /// `start` printed this text.
    Output(String),
}

crate::config::model::schema::described!(Ready, "AppRunReady", {
    "description": "How Piton tells that the app is ready: `url`, `exit`, or `{ output = \"text\" }`.",
    "oneOf": [
        { "type": "string", "enum": ["url", "exit"] },
        {
            "type": "object",
            "additionalProperties": false,
            "required": ["output"],
            "properties": {
                "output": { "type": "string", "minLength": 1, "description": "The text `start` prints once the app is ready." }
            }
        }
    ]
});

/// Where a run can exist once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OncePer {
    /// Once per checkout.
    #[default]
    Checkout,
    /// Once per Mac.
    Mac,
}

/// `timeout` when no file sets it.
const DEFAULT_TIMEOUT: ConfigDuration = ConfigDuration::from_millis(600_000);

/// The longest name a run may have, in characters.
const NAME_MAX: usize = 40;

/// A run's definition, merged and checked: what the user is shown and allows, and what the daemon runs. Two
/// definitions are the same only when every part is.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct AppRunDefinition {
    pub prepare: Option<String>,
    pub seed: Option<String>,
    pub start: String,
    pub ready: Ready,
    pub reload: Option<String>,
    pub reset: Option<String>,
    pub stop: Option<String>,
    pub ports: Vec<String>,
    pub url: Option<String>,
    pub app: Option<String>,
    pub needs_host: bool,
    pub once_per: OncePer,
    pub timeout: ConfigDuration,
}

impl AppRunDefinition {
    /// `url` with its variables replaced by `ports`.
    pub fn address(&self, ports: &BTreeMap<String, u16>) -> Option<String> {
        self.url
            .as_deref()
            .and_then(|url| expand(url, |name| ports.get(name).copied()).ok())
    }

    /// Its commands, each under its key, in the order they run.
    pub fn commands(&self) -> Vec<(&'static str, &str)> {
        [
            ("prepare", self.prepare.as_deref()),
            ("seed", self.seed.as_deref()),
            ("start", Some(self.start.as_str())),
            ("reload", self.reload.as_deref()),
            ("reset", self.reset.as_deref()),
            ("stop", self.stop.as_deref()),
        ]
        .into_iter()
        .filter_map(|(key, command)| command.map(|command| (key, command)))
        .collect()
    }
}

impl AppRunsTable {
    /// Every run whole, by name, or the first problem.
    pub fn definitions(&self) -> Result<BTreeMap<String, AppRunDefinition>, Issue> {
        self.0
            .iter()
            .map(|(name, table)| Ok((name.clone(), table.definition(name)?)))
            .collect()
    }
}

fn key(name: &str, field: &str) -> Key {
    Key::of(&["app_runs", name, field])
}

impl AppRunTable {
    fn definition(&self, name: &str) -> Result<AppRunDefinition, Issue> {
        let start = self
            .start
            .clone()
            .ok_or_else(|| Issue::new(key(name, "start"), "missing: the command that starts the app"))?;
        let ports = self.ports.clone().unwrap_or_default();
        if let Some(url) = &self.url {
            check_url(url, &ports).map_err(|reason| Issue::new(key(name, "url"), reason))?;
        }
        let ready = self.ready.clone().unwrap_or(match self.url {
            Some(_) => Ready::Url,
            None => Ready::Exit,
        });
        match &ready {
            Ready::Url if self.url.is_none() => {
                return Err(Issue::new(key(name, "ready"), "`url` needs the run's `url`"));
            }
            Ready::Exit if self.stop.is_none() => {
                return Err(Issue::new(
                    key(name, "stop"),
                    "missing: a run that's ready once `start` finishes needs a command that stops what it launched \
                     (for an app `start` keeps running, set `url` or `ready = { output = \"…\" }`)",
                ));
            }
            Ready::Url | Ready::Exit | Ready::Output(_) => {}
        }
        Ok(AppRunDefinition {
            prepare: self.prepare.clone(),
            seed: self.seed.clone(),
            start,
            ready,
            reload: self.reload.clone(),
            reset: self.reset.clone(),
            stop: self.stop.clone(),
            ports,
            url: self.url.clone(),
            app: self.app.clone(),
            needs_host: self.needs_host.unwrap_or(false),
            once_per: self.once_per.unwrap_or_default(),
            timeout: self.timeout.unwrap_or(DEFAULT_TIMEOUT),
        })
    }

    /// What's wrong with this file's part, whatever the other files say.
    fn check(&self, name: &str) -> Result<(), Issue> {
        let issue = |field: &str, reason: String| Err(Issue::new(key(name, field), reason));
        for (field, command) in [
            ("prepare", &self.prepare),
            ("seed", &self.seed),
            ("start", &self.start),
            ("reload", &self.reload),
            ("reset", &self.reset),
            ("stop", &self.stop),
        ] {
            if command.as_ref().is_some_and(|command| command.trim().is_empty()) {
                return issue(field, "is empty: leave it out instead".into());
            }
        }
        if self.ready == Some(Ready::Output(String::new())) {
            return issue("ready", "the text to wait for is empty".into());
        }
        let mut seen = BTreeSet::new();
        for (index, port) in self.ports.iter().flatten().enumerate() {
            let reason = if !is_variable(port) {
                "isn't a variable's name (letters, digits, and `_`, not starting with a digit)"
            } else if port.starts_with("PITON_") {
                "is Piton's own"
            } else if !seen.insert(port) {
                "is listed twice"
            } else {
                continue;
            };
            return Err(Issue::new(
                key(name, "ports").index(index),
                format!("{port:?} {reason}"),
            ));
        }
        if let Some(app) = &self.app {
            crate::project::validate_relative(app).or_else(|reason| issue("app", format!("{app:?}: {reason}")))?;
            if Path::new(app).extension().is_none_or(|extension| extension != "app") {
                return issue("app", format!("{app:?} isn't a Mac app (`….app`)"));
            }
        }
        Ok(())
    }
}

fn is_variable(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `text` with each `$NAME` and `${NAME}` replaced; fails naming a variable `value` doesn't have.
fn expand(text: &str, value: impl Fn(&str) -> Option<u16>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let (name, next) = match after.strip_prefix('{').and_then(|braced| braced.split_once('}')) {
            Some((name, next)) => (name, next),
            None => {
                let end = after
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(after.len());
                after.split_at(end)
            }
        };
        let port = value(name).ok_or_else(|| format!("`${name}` isn't one of the run's `ports`"))?;
        out.push_str(&port.to_string());
        rest = next;
    }
    out.push_str(rest);
    Ok(out)
}

/// An address on this Mac: the daemon, outside any sandbox, connects to it to see whether the app is ready.
fn check_url(url: &str, ports: &[String]) -> Result<(), String> {
    let expanded = expand(url, |name| ports.iter().any(|port| port == name).then_some(1))?;
    let parsed = reqwest::Url::parse(&expanded).map_err(|e| format!("{url:?} isn't an address: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("{url:?} must start with http:// or https://"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!("{url:?} can't have a user name or password"));
    }
    let here = parsed.host_str().is_some_and(|host| {
        matches!(host, "localhost" | "127.0.0.1" | "[::1]")
            || host.strip_suffix(".localhost").is_some_and(|name| !name.is_empty())
    });
    match here {
        true => Ok(()),
        false => Err(format!(
            "{url:?} must be on this Mac: localhost, a name ending in .localhost, 127.0.0.1, or [::1]"
        )),
    }
}

impl TableValue for AppRunsTable {
    fn check(&self) -> Result<(), Issue> {
        for (name, table) in &self.0 {
            let valid = !name.is_empty()
                && name.len() <= NAME_MAX
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
            if !valid {
                return Err(Issue::new(
                    Key::of(&["app_runs", name]),
                    format!("a run's name is letters, digits, `-`, and `_`, at most {NAME_MAX}"),
                ));
            }
            table.check(name)?;
        }
        Ok(())
    }
}

impl Merge for AppRunsTable {
    fn merge(&mut self, n: Self) {
        for (name, table) in n.0 {
            let base = self.0.entry(name).or_default();
            nearer(&mut base.prepare, table.prepare);
            nearer(&mut base.seed, table.seed);
            nearer(&mut base.start, table.start);
            nearer(&mut base.ready, table.ready);
            nearer(&mut base.reload, table.reload);
            nearer(&mut base.reset, table.reset);
            nearer(&mut base.stop, table.stop);
            nearer(&mut base.ports, table.ports);
            nearer(&mut base.url, table.url);
            nearer(&mut base.app, table.app);
            nearer(&mut base.needs_host, table.needs_host);
            nearer(&mut base.once_per, table.once_per);
            nearer(&mut base.timeout, table.timeout);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn parse(text: &str) -> AppRunsTable {
        toml::from_str(text).unwrap()
    }

    /// The run `web` that `text` defines.
    pub(crate) fn definition(text: &str) -> Result<AppRunDefinition, Issue> {
        let table = parse(text);
        table.check()?;
        Ok(table.definitions()?.remove("web").unwrap())
    }

    const WEB: &str =
        "[web]\nstart = 'pnpm dev --port \"$PORT\"'\nports = ['PORT']\nurl = 'http://localhost:$PORT/a'\n";

    #[test]
    fn files_merge_per_key_and_are_checked_whole() {
        let mut table = parse(WEB);
        table.merge(parse("[web]\ntimeout = '20m'\n[other]\nseed = 'x'\n"));
        let issue = table.definitions().unwrap_err();
        assert_eq!(issue.key.to_string(), "app_runs.other.start");
        table.merge(parse("[other]\nstart = 'run'\nstop = 'halt'\n"));
        let definitions = table.definitions().unwrap();
        assert_eq!(definitions["web"].ready, Ready::Url, "its url tells when it's ready");
        assert_eq!(definitions["web"].timeout.get().as_secs(), 1200);
        assert_eq!(definitions["other"].ready, Ready::Exit);
    }

    #[test]
    fn an_address_takes_the_run_s_ports() {
        let web = definition(WEB).unwrap();
        let ports = BTreeMap::from([("PORT".to_string(), 5173)]);
        assert_eq!(web.address(&ports).as_deref(), Some("http://localhost:5173/a"));
        assert_eq!(expand("a${PORT}b$PORT", |_| Some(1)).unwrap(), "a1b1");
    }

    /// The daemon connects to it from outside the sandbox: only this Mac.
    #[test]
    fn an_address_is_on_this_mac() {
        let with = |url: &str| definition(&format!("[web]\nstart = 'x'\nports = ['PORT']\nurl = '{url}'\n"));
        for good in [
            "http://localhost:$PORT",
            "https://app.localhost:3000/x",
            "http://127.0.0.1:1",
            "http://[::1]:${PORT}",
        ] {
            assert!(with(good).is_ok(), "{good}: {:?}", with(good));
        }
        for bad in [
            "http://example.com",
            "http://169.254.169.254/latest",
            "http://localhost.example.com",
            "http://localhost@example.com",
            "http://u:p@localhost",
            "file:///etc/passwd",
            "http://localhost:$OTHER",
            "localhost:3000",
        ] {
            assert_eq!(with(bad).unwrap_err().key.to_string(), "app_runs.web.url", "{bad}");
        }
    }

    #[test]
    fn what_cant_work_is_refused_where_it_is() {
        for (text, at) in [
            ("[web]\nstart = 'x'\n", "app_runs.web.stop"),
            ("[web]\nstart = 'x'\nstop = 'y'\nready = 'url'\n", "app_runs.web.ready"),
            ("[web]\nstart = ' '\n", "app_runs.web.start"),
            ("[web]\nstart = 'x'\nready = { output = '' }\n", "app_runs.web.ready"),
            ("[web]\nports = ['1A']\n", "app_runs.web.ports[0]"),
            ("[web]\nports = ['A', 'A']\n", "app_runs.web.ports[1]"),
            ("[web]\nports = ['PITON_SEED']\n", "app_runs.web.ports[0]"),
            ("[web]\napp = '../X.app'\n", "app_runs.web.app"),
            ("[web]\napp = 'build/x'\n", "app_runs.web.app"),
            ("['a b']\nstart = 'x'\n", "app_runs.\"a b\""),
        ] {
            assert_eq!(definition(text).unwrap_err().key.to_string(), at, "{text}");
        }
        assert_eq!(
            definition("[web]\nstart = 'x'\nready = { output = 'Listening' }\n")
                .unwrap()
                .ready,
            Ready::Output("Listening".into())
        );
    }

    /// No key allows the host, whichever file has it.
    #[test]
    fn a_definition_grants_nothing() {
        assert!(TableValue::grants(&parse("[web]\nstart = 'x'\nneeds_host = true\n")).is_empty());
        assert!(toml::from_str::<AppRunsTable>("[web]\nruntime = 'host'\n").is_err());
    }
}
