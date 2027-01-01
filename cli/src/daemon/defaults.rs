//! Resolve the same trusted new-session choices for the app project flow and direct CLI requests.
use std::{collections::BTreeMap, path::Path};

use serde::Serialize;

use super::{Daemon, route::RouteError};
use crate::{
    config::{
        Resolved,
        tables::sessions::{Checkout, Selection},
    },
    launch::SessionRuntime,
    pi::models::ModelChoice,
    project::place::CheckoutPlace,
    session::{NewCheckout, gates::Gates},
};

#[derive(Debug, Clone, Serialize)]
pub struct SessionDefaults {
    pub checkout: NewCheckout,
    pub runtime: SessionRuntime,
    pub choice: ModelChoice,
    pub gates: Gates,
    #[serde(skip)]
    pub profiles: BTreeMap<String, ModelChoice>,
}

fn failed(error: impl std::fmt::Display) -> RouteError {
    RouteError::Project {
        message: error.to_string(),
    }
}

#[cfg(test)]
impl Default for SessionDefaults {
    fn default() -> Self {
        Self {
            checkout: NewCheckout::NewWorker,
            runtime: SessionRuntime::Sandbox,
            choice: ModelChoice::default(),
            gates: Gates::default(),
            profiles: BTreeMap::new(),
        }
    }
}

impl SessionDefaults {
    pub fn resolve(config: &Resolved) -> Result<Self, RouteError> {
        let defaults = &config.sessions.as_ref().map_err(failed)?.defaults;
        let mut profiles = BTreeMap::new();
        for (name, profile) in &config.models.as_ref().map_err(failed)?.profiles {
            profiles.insert(
                name.clone(),
                profile
                    .choice(&["models", "profiles", name])
                    .map_err(|e| failed(e.reason))?,
            );
        }
        let choice = match &defaults.models {
            None => ModelChoice::default(),
            Some(Selection::Named(name)) => profiles
                .get(name)
                .ok_or_else(|| failed(format!("unknown profile {name:?}")))?
                .clone(),
            Some(Selection::Inline(profile)) => profile
                .choice(&["sessions", "defaults", "models"])
                .map_err(|e| failed(e.reason))?,
        };
        let checkout = match defaults.checkout {
            None | Some(Checkout::NewWorker) => NewCheckout::NewWorker,
            Some(Checkout::Source) => NewCheckout::Source,
        };
        Ok(Self {
            checkout,
            runtime: defaults.runtime.unwrap_or(SessionRuntime::Sandbox),
            choice,
            gates: defaults.gates.resolve(),
            profiles,
        })
    }
}

impl Daemon {
    pub(super) fn session_defaults(&self, project: &Path) -> Result<SessionDefaults, RouteError> {
        self.defaults_at(&self.project_source(project)?)
    }

    /// [`Daemon::session_defaults`] of the project whose checkout was found at `place`: its source's, under the trust that has.
    pub(super) fn defaults_at(&self, place: &CheckoutPlace) -> Result<SessionDefaults, RouteError> {
        let place = self.source_place(place)?;
        let workspace = place.workspace();
        let trust = self.place_trust(&place).map_err(failed)?;
        let config = crate::config::resolve(
            &workspace,
            &self.config().paths,
            SessionRuntime::Sandbox,
            &trust.filter(),
        )
        .map_err(failed)?;
        SessionDefaults::resolve(&config)
    }
}
