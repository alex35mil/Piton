//! Defaults for new sessions. Checkout, runtime, the complete model selection and each gate inherit independently.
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
    session::gates::{GateMode, Gates},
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
    /// Which workflow gates wait for you in a new session or chat: each `wait` (ask you) or `proceed` (continue on its
    /// own). Each gate inherits on its own. A repository's committed `proceed` counts only once you trust it.
    pub gates: GateDefaults,
}

/// The gates' defaults: unset ones are today's behavior (`plan = "proceed"`, `submit` and `ship` `"wait"`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct GateDefaults {
    /// A Task's plan approval: `proceed` (the default) or `wait`. An issue carrying the plan gate label always waits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<GateMode>,
    /// Submitting (commit, push, pull request): `wait` (the default) or `proceed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submit: Option<GateMode>,
    /// Shipping (merge, Done, cleanup): `wait` (the default) or `proceed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ship: Option<GateMode>,
}

impl GateDefaults {
    /// The gates these defaults give, unset ones at their built-in value.
    pub fn resolve(&self) -> Gates {
        let built_in = Gates::default();
        Gates {
            plan: self.plan.unwrap_or(built_in.plan),
            submit: self.submit.unwrap_or(built_in.submit),
            ship: self.ship.unwrap_or(built_in.ship),
        }
    }

    fn keys(&mut self) -> [(&'static str, &mut Option<GateMode>); 3] {
        [
            ("sessions.defaults.gates.plan", &mut self.plan),
            ("sessions.defaults.gates.submit", &mut self.submit),
            ("sessions.defaults.gates.ship", &mut self.ship),
        ]
    }
}

/// A gate set to `proceed` lets the agent go on without you: a grant. `wait` grants nothing.
fn gate(key: &str, mode: &GateMode) -> Option<GrantEntry> {
    match mode {
        GateMode::Proceed => Some(grant(key, mode)),
        GateMode::Wait => None,
    }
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
        let mut gates = self.defaults.gates.clone();
        self.defaults
            .models
            .iter()
            .map(models)
            .chain(
                gates
                    .keys()
                    .into_iter()
                    .filter_map(|(key, mode)| mode.as_ref().and_then(|mode| gate(key, mode))),
            )
            .collect()
    }
    fn gated(mut self, filter: &GrantFilter) -> (Self, Vec<GrantEntry>) {
        let mut out = vec![];
        filter.retain_option(&mut self.defaults.models, |v| Some(models(v)), &mut out);
        for (key, mode) in self.defaults.gates.keys() {
            filter.retain_option(mode, |mode| gate(key, mode), &mut out);
        }
        (self, out)
    }
}
impl Merge for SessionsTable {
    fn merge(&mut self, n: Self) {
        nearer(&mut self.defaults.checkout, n.defaults.checkout);
        nearer(&mut self.defaults.runtime, n.defaults.runtime);
        nearer(&mut self.defaults.models, n.defaults.models);
        nearer(&mut self.defaults.gates.plan, n.defaults.gates.plan);
        nearer(&mut self.defaults.gates.submit, n.defaults.gates.submit);
        nearer(&mut self.defaults.gates.ship, n.defaults.gates.ship);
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

    /// Each gate inherits on its own; unset ones are today's behavior.
    #[test]
    fn gates_inherit_per_key() {
        let mut global: SessionsTable = toml::from_str("[defaults.gates]\nsubmit='proceed'\nship='proceed'").unwrap();
        let project: SessionsTable = toml::from_str("[defaults.gates]\nship='wait'").unwrap();
        global.merge(project);
        assert_eq!(
            global.defaults.gates.resolve(),
            Gates {
                plan: GateMode::Proceed,
                submit: GateMode::Proceed,
                ship: GateMode::Wait,
            }
        );
        assert_eq!(GateDefaults::default().resolve(), Gates::default());
        assert!(toml::from_str::<SessionsTable>("[defaults.gates]\nmerge='wait'").is_err());
        assert!(toml::from_str::<SessionsTable>("[defaults.gates]\nship='yes'").is_err());
    }

    /// A committed `proceed` is a grant, kept only under trust; `wait` never is.
    #[test]
    fn proceed_is_a_grant() {
        let table: SessionsTable = toml::from_str("[defaults.gates]\nplan='wait'\nship='proceed'").unwrap();
        let grants: Vec<String> = table.grants().into_iter().map(|g| g.to_string()).collect();
        assert_eq!(grants, ["sessions.defaults.gates.ship = \"proceed\""]);
        let (safe, out) = table.clone().gated(&GrantFilter::None);
        assert_eq!(out.len(), 1);
        assert_eq!(safe.defaults.gates.ship, None);
        assert_eq!(safe.defaults.gates.plan, Some(GateMode::Wait));
        let (kept, out) = table.gated(&GrantFilter::All);
        assert!(out.is_empty());
        assert_eq!(kept.defaults.gates.ship, Some(GateMode::Proceed));
    }
}
