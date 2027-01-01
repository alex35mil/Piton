//! Defaults for new sessions (checkout, runtime, the complete model selection and each gate inherit independently),
//! `[sessions.permissions]`: what a session's agent may do without asking the user, and `max_working`: how
//! many sessions may be working at once before an agent's start is refused, counted in the pool of the folder that sets
//! it ([`WorkingCap`]).
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::{
    Merge, Rule, TableValue,
    models::{Profile, grant},
    nearer,
    permissions::PermissionMode,
};
use crate::{
    config::{
        Choice, GrantEntry, GrantFilter, Grants,
        model::key::{Issue, Key},
    },
    launch::SessionRuntime,
    session::gates::Gates,
};

/// Where a new session runs: the project's `source` checkout, or a `new_worker` cloned from it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Checkout {
    Source,
    NewWorker,
}

impl Checkout {
    /// Each checkout as Settings offers it.
    pub const CHOICES: [Choice; 2] = [
        Choice::titled("new_worker", "New Worker", "In a worker clone of its own"),
        Choice::described("source", "In the project's own checkout"),
    ];
}

/// A profile's name from `[models.profiles]`, or a selection written in place (`main`, `reviewer`, `titles`).
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum Selection {
    Named(String),
    Inline(Profile),
}

/// Read by its type, a text or a table, so what's wrong inside the table is said, which serde drops when it tries one form
/// after the other.
impl<'de> Deserialize<'de> for Selection {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Forms;
        impl<'de> serde::de::Visitor<'de> for Forms {
            type Value = Selection;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a profile's name, or a table of models (`main`, `reviewer`, `titles`)")
            }

            fn visit_str<E: serde::de::Error>(self, name: &str) -> Result<Selection, E> {
                Ok(Selection::Named(name.into()))
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Selection, A::Error> {
                Profile::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Selection::Inline)
            }
        }
        deserializer.deserialize_any(Forms)
    }
}

/// How new sessions start.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct SessionsTable {
    /// What the apps and `piton start` use when a new session doesn't choose; each key inherits on its own.
    pub defaults: Defaults,
    /// What a session's agent may do without asking you: each `ask` (the default), `allow`, or `deny`.
    #[serde(skip_serializing_if = "SessionPermissions::is_empty")]
    pub permissions: SessionPermissions,
    /// How many sessions may be working at once (running a turn, or being created) before an agent's start
    /// (`start_session`) is refused. Every working session counts, yours included; idle ones and ones waiting for your
    /// answer don't, and your own starts are never refused. The folder whose files set it counts on its own: its
    /// projects' sessions, but not those of a folder below it that sets its own. A repository's committed value is the
    /// team's default; its `config.local.toml` overrides it. Default: 8.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_working: Option<u32>,
}

/// `max_working` when no file sets it.
pub const DEFAULT_MAX_WORKING: u32 = 8;

/// A project's cap on working sessions: the number, and the pool it's counted in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkingCap {
    pub max: u32,
    pub pool: CapPool,
}

/// Where a cap's sessions are counted: every project whose nearest `max_working` comes from the same place.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CapPool {
    /// Nothing below the global files sets it.
    Global,
    /// The folder whose `.piton/` sets it (a parent folder, or a repository).
    Folder { path: PathBuf },
}

impl std::fmt::Display for CapPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CapPool::Global => f.write_str("all projects without a cap of their own"),
            CapPool::Folder { path } => write!(f, "{}", path.display()),
        }
    }
}

/// `[sessions.permissions]`: `"ask"` (unset), `"allow"`, or `"deny"`; the nearest level that sets it wins.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct SessionPermissions {
    /// An agent starting a session you asked for (`start_session`): any session, or a project's or an Epic's chat, in a
    /// new worker when it needs one. A repository's committed `"allow"` counts only once you trust it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_session: Option<PermissionMode>,
    /// An agent deleting a worker (`delete_worker`). One with uncommitted or unpushed work, or with sessions you flagged,
    /// asks you even when allowed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete_worker: Option<PermissionMode>,
}

/// One key of `[sessions.permissions]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionPermission {
    StartSession,
    DeleteWorker,
}

impl SessionPermission {
    pub const ALL: [SessionPermission; 2] = [SessionPermission::StartSession, SessionPermission::DeleteWorker];

    /// The key's name in `[sessions.permissions]`: the tool it's about.
    pub fn key(self) -> &'static str {
        match self {
            SessionPermission::StartSession => "start_session",
            SessionPermission::DeleteWorker => "delete_worker",
        }
    }

    /// The full dotted key, `sessions.permissions.<key>`: what an "always" answer saves.
    pub fn path(self) -> String {
        format!("sessions.permissions.{}", self.key())
    }
}

impl SessionPermissions {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The decision for `permission`: unset asks.
    pub fn get(&self, permission: SessionPermission) -> PermissionMode {
        self.slot(permission).unwrap_or(PermissionMode::Ask)
    }

    fn slot(&self, permission: SessionPermission) -> Option<PermissionMode> {
        match permission {
            SessionPermission::StartSession => self.start_session,
            SessionPermission::DeleteWorker => self.delete_worker,
        }
    }

    fn slot_mut(&mut self, permission: SessionPermission) -> &mut Option<PermissionMode> {
        match permission {
            SessionPermission::StartSession => &mut self.start_session,
            SessionPermission::DeleteWorker => &mut self.delete_worker,
        }
    }
}

/// `"allow"` loosens what an agent may do: a grant in a repository's committed file.
fn permission_grant(permission: SessionPermission, mode: PermissionMode) -> Option<GrantEntry> {
    match mode {
        PermissionMode::Allow => Some(GrantEntry::set(&permission.path(), "allow")),
        PermissionMode::Ask | PermissionMode::Deny => None,
    }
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
    /// Which workflow gates wait for you in a new session or chat: each `true` (ask you) or `false` (continue on its
    /// own). Each gate inherits on its own. A repository's committed `false` counts only once you trust it.
    pub gates: GateDefaults,
}

/// The gates' defaults: unset ones are today's behavior (`plan = false`, `submit` and `ship` `true`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct GateDefaults {
    /// Whether a Task's plan waits for your approval: `false` (the default) or `true`. An issue carrying the plan gate
    /// label always waits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<bool>,
    /// Whether submitting (commit, push, pull request) waits for you: `true` (the default) or `false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submit: Option<bool>,
    /// Whether shipping (merge, Done, cleanup) waits for you: `true` (the default) or `false`. Completing an Epic or a
    /// parent Task waits whatever this says, until you turn Ship off in its own chat.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ship: Option<bool>,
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

    fn keys(&mut self) -> [(&'static str, &mut Option<bool>); 3] {
        [
            ("sessions.defaults.gates.plan", &mut self.plan),
            ("sessions.defaults.gates.submit", &mut self.submit),
            ("sessions.defaults.gates.ship", &mut self.ship),
        ]
    }
}

/// A gate set to `false` lets the agent go on without you: a grant. `true` grants nothing.
fn gate(key: &str, waits: &bool) -> Option<GrantEntry> {
    match waits {
        false => Some(grant(key, waits)),
        true => None,
    }
}

fn models(value: &Selection) -> GrantEntry {
    grant("sessions.defaults.models", value)
}

/// The key that starts sessions outside the sandbox: a repository's file may never set it, a folder above only once the
/// user trusts it.
fn host(runtime: SessionRuntime) -> Option<GrantEntry> {
    match runtime {
        SessionRuntime::Host => Some(GrantEntry::host_runtime()),
        SessionRuntime::Sandbox => None,
    }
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
        }?;
        match self.max_working {
            Some(0) => Err(Issue::new(Key::of(&["sessions", "max_working"]), "must be more than 0")),
            Some(_) | None => Ok(()),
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
            .chain(self.defaults.runtime.and_then(host))
            .chain(
                gates
                    .keys()
                    .into_iter()
                    .filter_map(|(key, mode)| mode.as_ref().and_then(|mode| gate(key, mode))),
            )
            .chain(SessionPermission::ALL.into_iter().filter_map(|permission| {
                self.permissions
                    .slot(permission)
                    .and_then(|mode| permission_grant(permission, mode))
            }))
            .collect()
    }
    fn gated(mut self, filter: &GrantFilter) -> (Self, Vec<GrantEntry>) {
        let mut out = vec![];
        filter.retain_option(&mut self.defaults.models, |v| Some(models(v)), &mut out);
        filter.retain_option(&mut self.defaults.runtime, |runtime| host(*runtime), &mut out);
        for (key, mode) in self.defaults.gates.keys() {
            filter.retain_option(mode, |mode| gate(key, mode), &mut out);
        }
        for permission in SessionPermission::ALL {
            filter.retain_option(
                self.permissions.slot_mut(permission),
                |mode| permission_grant(permission, *mode),
                &mut out,
            );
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
        for permission in SessionPermission::ALL {
            nearer(self.permissions.slot_mut(permission), n.permissions.slot(permission));
        }
        nearer(&mut self.max_working, n.max_working);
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

    /// What's wrong in models written in place is said, as in a profile.
    #[test]
    fn a_wrong_selection_says_what_is_wrong() {
        let refused = |text: &str| toml::from_str::<SessionsTable>(text).unwrap_err().to_string();
        let wrong = refused("[defaults.models]\nreviewer=5");
        assert!(
            wrong.contains("expected a reviewer's name, or a list of names"),
            "{wrong}"
        );
        let wrong = refused("[defaults.models]\nmian='p/a'");
        assert!(wrong.contains("unknown field `mian`"), "{wrong}");
        let wrong = refused("[defaults]\nmodels=5");
        assert!(wrong.contains("a profile's name, or a table of models"), "{wrong}");
        let several: SessionsTable = toml::from_str("[defaults.models]\nreviewer=['@main', 'p/b']").unwrap();
        let issue = several.check().unwrap_err();
        assert_eq!(issue.key.to_string(), "sessions.defaults.models.reviewer");
        assert!(issue.reason.contains("name only one"), "{}", issue.reason);
    }

    /// Each gate inherits on its own; unset ones are today's behavior.
    #[test]
    fn gates_inherit_per_key() {
        let mut global: SessionsTable = toml::from_str("[defaults.gates]\nsubmit=false\nship=false").unwrap();
        let project: SessionsTable = toml::from_str("[defaults.gates]\nship=true").unwrap();
        global.merge(project);
        assert_eq!(
            global.defaults.gates.resolve(),
            Gates {
                plan: false,
                submit: false,
                ship: true,
            }
        );
        assert_eq!(GateDefaults::default().resolve(), Gates::default());
        assert!(toml::from_str::<SessionsTable>("[defaults.gates]\nmerge=true").is_err());
        assert!(toml::from_str::<SessionsTable>("[defaults.gates]\nship='wait'").is_err());
    }

    /// A committed `false` is a grant, kept only under trust; `true` never is.
    #[test]
    fn not_waiting_is_a_grant() {
        let table: SessionsTable = toml::from_str("[defaults.gates]\nplan=true\nship=false").unwrap();
        let grants: Vec<String> = table.grants().into_iter().map(|g| g.to_string()).collect();
        assert_eq!(grants, ["sessions.defaults.gates.ship = false"]);
        let (safe, out) = table.clone().gated(&GrantFilter::None);
        assert_eq!(out.len(), 1);
        assert_eq!(safe.defaults.gates.ship, None);
        assert_eq!(safe.defaults.gates.plan, Some(true));
        let (kept, out) = table.gated(&GrantFilter::All);
        assert!(out.is_empty());
        assert_eq!(kept.defaults.gates.ship, Some(false));
    }

    /// Each permission: unset asks, the nearest level wins, and a committed `allow` is a grant kept only under trust.
    #[test]
    fn a_session_asks_unless_its_permission_is_set() {
        for permission in SessionPermission::ALL {
            let key = permission.key();
            let table =
                |mode: &str| toml::from_str::<SessionsTable>(&format!("[permissions]\n{key}='{mode}'")).unwrap();
            let get = |table: &SessionsTable| table.permissions.get(permission);
            assert_eq!(get(&SessionsTable::default()), PermissionMode::Ask);
            let committed = table("allow");
            let mut global = committed.clone();
            global.merge(table("deny"));
            assert_eq!(get(&global), PermissionMode::Deny);
            let grants: Vec<String> = committed.grants().into_iter().map(|g| g.to_string()).collect();
            assert_eq!(grants, [format!("sessions.permissions.{key} = \"allow\"")]);
            let (safe, out) = committed.clone().gated(&GrantFilter::None);
            assert_eq!((get(&safe), out.len()), (PermissionMode::Ask, 1));
            let (kept, _) = committed.gated(&GrantFilter::All);
            assert_eq!(get(&kept), PermissionMode::Allow);
        }
        for gone in ["start='allow'", "start_by_agent='allow'", "delete_by_agent='allow'"] {
            assert!(toml::from_str::<SessionsTable>(&format!("[permissions]\n{gone}")).is_err());
        }
    }
}
