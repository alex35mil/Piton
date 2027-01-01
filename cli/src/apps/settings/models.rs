//! The model settings (`sessions.defaults.models`, `[models.profiles]`) as the apps show and change them: complete model
//! choices, as the apps' model control takes them, never the files' `provider/id:level` text. This is where the two forms
//! meet, and where a change that would leave the defaults naming a profile no file has is refused: every new session
//! would fail to start.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{SetError, catalog_key, file_value};
use crate::{
    config::{
        EntryChange, EntryShape, Paths, Scope, Sharing, global_entries,
        tables::{models::Profile, sessions::Selection},
    },
    pi::models::ModelChoice,
};

/// The catalog's key for the defaults' models.
pub(super) const MODELS: &str = "sessions.defaults.models";
/// The catalog's key for the profiles.
pub(super) const PROFILES: &str = "models.profiles";

/// The defaults' models: a profile by its name, or models of their own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum DefaultModels {
    /// `choice` is what the profile sets, for showing it. A change may leave it out: only the name is written.
    Profile {
        name: String,
        #[serde(default)]
        choice: ModelChoice,
    },
    Own {
        choice: ModelChoice,
    },
}

/// `selection` for the apps, with the choice it resolves to.
pub(super) fn shown(selection: &Selection, choice: ModelChoice) -> Value {
    json!(match selection {
        Selection::Named(name) => DefaultModels::Profile {
            name: name.clone(),
            choice,
        },
        Selection::Inline(_) => DefaultModels::Own { choice },
    })
}

/// The apps' models in the file's form.
pub(super) fn written(value: &Value) -> Result<Value, SetError> {
    match DefaultModels::deserialize(value) {
        Ok(DefaultModels::Profile { name, .. }) => Ok(json!(name)),
        Ok(DefaultModels::Own { choice }) => Ok(file_value(&Profile::of(&choice)?)),
        Err(e) => Err(SetError::WrongModels {
            key: MODELS.into(),
            expected: "a profile's name or a model choice",
            reason: e.to_string(),
        }),
    }
}

/// A profile as a file writes it, for the apps; `None` for one the file's own check refuses.
pub(super) fn shown_profile(value: &Value) -> Option<Value> {
    let profile = Profile::deserialize(value).ok()?;
    profile.choice(&[]).ok().map(|choice| json!(choice))
}

/// The apps' profile in the file's form.
pub(super) fn written_profile(value: &Value) -> Result<Value, SetError> {
    let choice = ModelChoice::deserialize(value).map_err(|e| SetError::WrongModels {
        key: PROFILES.into(),
        expected: "a model choice",
        reason: e.to_string(),
    })?;
    Ok(file_value(&Profile::of(&choice)?))
}

/// Each profile's name in each global file.
fn profiles(paths: &Paths) -> Vec<(Sharing, String)> {
    global_entries(paths, Scope::Project, &catalog_key(PROFILES), EntryShape::Map)
        .into_iter()
        .map(|(sharing, name, _)| (sharing, name))
        .collect()
}

/// Refuses the defaults' models, in the file's form, when they name a profile neither global file has.
pub(super) fn check_models(paths: &Paths, value: &Value) -> Result<(), SetError> {
    match value.as_str() {
        Some(name) if !profiles(paths).iter().any(|(_, profile)| profile == name) => {
            Err(SetError::UnknownProfile { name: name.into() })
        }
        Some(_) | None => Ok(()),
    }
}

/// Refuses a profile's change that takes its last definition away while a global file's defaults name it. Either file's
/// defaults count: one the local file overrides here is in effect on the other hosts that share it.
pub(super) fn check_profile(paths: &Paths, name: &str, file: Sharing, change: &EntryChange) -> Result<(), SetError> {
    match change {
        EntryChange::Set(_) | EntryChange::Move => return Ok(()),
        EntryChange::Rename(to) if to == name => return Ok(()),
        EntryChange::Rename(_) | EntryChange::Remove => {}
    }
    let elsewhere = profiles(paths)
        .iter()
        .any(|(sharing, profile)| *sharing != file && profile == name);
    let named = crate::config::global_sessions(paths)
        .into_iter()
        .filter_map(|sessions| sessions.defaults.models)
        .any(|models| match models {
            Selection::Named(profile) => profile == name,
            Selection::Inline(_) => false,
        });
    match named && !elsewhere {
        true => Err(SetError::ProfileInUse { name: name.into() }),
        false => Ok(()),
    }
}
