//! Defaults for new sessions. Checkout, runtime and the complete model selection inherit independently.
use serde::{Deserialize, Serialize};

use super::{
    Merge, Rule, TableValue,
    models::{Profile, grant},
    nearer,
};
use crate::{
    config::{
        GrantEntry, GrantFilter, Grants,
        model::key::{Issue, Key},
    },
    launch::SessionRuntime,
};

/// Where a new session runs: the project's `source` checkout, or a `new_worker` cloned from it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Checkout {
    Source,
    NewWorker,
}

/// A profile's name from `[models.profiles]`, or a selection written in place (`main`, `reviewer`, `titles`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum Selection {
    Named(String),
    Inline(Profile),
}

/// How new sessions start.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct SessionsTable {
    /// What the apps and `piton start` use when a new session doesn't choose; each key inherits on its own.
    pub defaults: Defaults,
}

/// The defaults of a new session.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct Defaults {
    /// `new_worker` (the default) or `source`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkout: Option<Checkout>,
    /// `sandbox` (the default) or `host`: no sandbox. `host` only in your own files, never a repository's committed
    /// `config.toml`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime: Option<SessionRuntime>,
    /// The models: a profile's name, or a selection written in place. The nearest level's replaces the whole
    /// selection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<Selection>,
}

fn models(value: &Selection) -> GrantEntry {
    grant("sessions.defaults.models", value)
}

impl TableValue for SessionsTable {
    fn check(&self) -> Result<(), Issue> {
        let keys = &["sessions", "defaults", "models"];
        match &self.defaults.models {
            Some(Selection::Named(name)) if name.is_empty() || name.trim() != name || name.contains(['\n', '\r']) => {
                Err(Issue::new(Key::of(keys), "invalid profile name"))
            }
            Some(Selection::Inline(profile)) => profile.choice(keys).map(drop),
            Some(Selection::Named(_)) | None => Ok(()),
        }
    }
    fn ruled_keys(&self) -> Vec<(&'static str, Rule)> {
        match self.defaults.runtime {
            Some(SessionRuntime::Host) => vec![("sessions.defaults.runtime", Rule::USERS_OWN)],
            Some(SessionRuntime::Sandbox) | None => vec![],
        }
    }
    fn grants(&self) -> Grants {
        self.defaults.models.iter().map(models).collect()
    }
    fn gated(mut self, filter: &GrantFilter) -> (Self, Vec<GrantEntry>) {
        let mut out = vec![];
        filter.retain_option(&mut self.defaults.models, |v| Some(models(v)), &mut out);
        (self, out)
    }
}
impl Merge for SessionsTable {
    fn merge(&mut self, n: Self) {
        nearer(&mut self.defaults.checkout, n.defaults.checkout);
        nearer(&mut self.defaults.runtime, n.defaults.runtime);
        nearer(&mut self.defaults.models, n.defaults.models);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selections_replace_and_trust_only_filters_models() {
        let mut far: SessionsTable = toml::from_str("[defaults]\ncheckout='source'\nmodels='work'").unwrap();
        let near: SessionsTable =
            toml::from_str("[defaults]\nruntime='sandbox'\nmodels={ reviewer='@main:high' }").unwrap();
        near.check().unwrap();
        far.merge(near);
        assert_eq!(far.defaults.checkout, Some(Checkout::Source));
        assert!(matches!(far.defaults.models, Some(Selection::Inline(_))));
        let (safe, out) = far.gated(&GrantFilter::None);
        assert_eq!(out.len(), 1);
        assert_eq!(safe.defaults.models, None);
        assert_eq!(safe.defaults.runtime, Some(SessionRuntime::Sandbox));
        for bad in ["@other", "@main:bad", "a/", ""] {
            let t: SessionsTable = toml::from_str(&format!("[defaults.models]\nreviewer={bad:?}")).unwrap();
            assert!(t.check().is_err());
        }
    }
}
