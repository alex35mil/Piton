//! The user's kinds of flags (`[sessions.flags]`) as the apps change them: a kind is added by its name, and its key is
//! made here, since sessions and shortcuts keep naming it by that key when it's renamed.

use serde::Deserialize;
use serde_json::Value;

use super::{SetError, catalog_key, file_value};
use crate::{
    config::{EntryShape, Paths, Scope, global_entries},
    session::flag::{FlagKey, FlagKind},
};

/// The catalog's key for them.
pub(super) const FLAGS: &str = "sessions.flags";

/// A kind the apps send, in the file's form.
pub(super) fn written(value: &Value) -> Result<Value, SetError> {
    let wrong = |expected| SetError::WrongType {
        key: FLAGS.into(),
        expected,
    };
    let kind = FlagKind::deserialize(value).map_err(|_| wrong("a flag's name and one of the listed colors"))?;
    kind.check().map_err(|_| wrong("a flag's name of 1 to 40 characters"))?;
    Ok(file_value(&kind))
}

/// The key of a new kind called `name`: one neither global file has.
pub(super) fn new_key(paths: &Paths, name: &str) -> String {
    let taken = global_entries(paths, Scope::Host, &catalog_key(FLAGS), EntryShape::Map);
    FlagKey::named(name, |key| {
        taken.iter().any(|(_, entry, _)| entry.as_str() == key.as_str())
    })
    .to_string()
}
