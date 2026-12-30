//! The user's kinds of flags (`[sessions.flags]`) as the apps change them: a kind is added by its name, and its key is
//! made here, since sessions and shortcuts keep naming it by that key when it's renamed.

use serde::Deserialize;
use serde_json::Value;

use super::{SetError, catalog_key, file_value};
use crate::{
    config::{EntryShape, Paths, Scope, global_entries},
    session::flag::{FlagKey, FlagSetting},
};

/// The catalog's key for them.
pub(super) const FLAGS: &str = "sessions.flags";

/// An entry the apps send, in the file's form: a kind, or `false`.
pub(super) fn written(value: &Value) -> Result<Value, SetError> {
    let wrong = |expected| SetError::WrongType {
        key: FLAGS.into(),
        expected,
    };
    let setting = FlagSetting::deserialize(value)
        .map_err(|_| wrong("a flag's name, one of the listed colors and priorities, or false"))?;
    setting
        .check()
        .map_err(|_| wrong("a flag's name of 1 to 40 characters and a short one of 1 to 16"))?;
    Ok(file_value(&setting))
}

/// The key of a new kind called `name`: one neither global file nor a default has.
pub(super) fn new_key(paths: &Paths, name: &str) -> String {
    let taken = global_entries(paths, Scope::Host, &catalog_key(FLAGS), EntryShape::Map);
    FlagKey::named(name, |key| {
        taken.iter().any(|(_, entry, _)| entry.as_str() == key.as_str())
    })
    .to_string()
}
