//! A setting the global pair merges entry by entry (a `[sandbox]` map, the presets, `workers.clone.skipped_paths`, the model profiles), listed and changed
//! one entry at a time, each in the file that holds it. Writing such a value whole would copy one file's entries into
//! the other and leave a removed entry in effect where the other file still sets it, so `settings.set` refuses it and
//! `settings.entry` changes one entry of one file.
//!
//! A key in both files is two entries: a map's or `workers.clone.skipped_paths`'s local one is in effect and the shared one is
//! overridden whole. A preset in both files is one preset whose options come from the nearer file that sets each
//! (`Preset::merge`), so only the options the local entry sets override the shared entry's.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{CatalogEntry, SetError, ValueType, catalog_entry, catalog_key, flags, models};
use crate::config::{EntryChange, EntryShape, ListChoice, Paths, Scope, Sharing};

/// One entry of one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EntryInfo {
    /// The map key, or the list item's name.
    pub entry: String,
    /// As the file writes it: a map's value, or the list item (its name, or a table with its name and options).
    pub value: Value,
    pub placement: Sharing,
    pub overridden: Overridden,
    /// A list item's options: each option of its choice, with the value in effect and where it comes from.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<EffectiveOption>,
}

/// Whether a nearer entry overrides this one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Overridden {
    No,
    /// The local file sets the same entry: this one isn't in effect.
    Whole,
    /// The local entry of the same preset sets these options.
    Options {
        keys: Vec<String>,
    },
}

/// One option of a list item, as sessions get it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EffectiveOption {
    pub key: &'static str,
    /// What this entry sets, if it sets it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub set: Option<String>,
    /// The value in effect.
    pub value: String,
    pub source: OptionSource,
}

/// Where an option's value in effect comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionSource {
    Shared,
    Local,
    Default,
}

/// Every entry of `entry`'s value in the global pair, local before shared for the same entry. `current` is the merged
/// value, which a list's order follows.
pub(super) fn read(paths: &Paths, entry: &CatalogEntry, shape: EntryShape, current: &Value) -> Vec<EntryInfo> {
    let mut found = crate::config::global_entries(paths, entry.scope, &catalog_key(entry.key), shape);
    let choices: &[ListChoice] = match entry.value_type {
        ValueType::ChoiceList { choices } => choices,
        // The apps get each profile's choice, not its text.
        ValueType::ModelProfiles => {
            found = found
                .into_iter()
                .filter_map(|(sharing, name, value)| Some((sharing, name, models::shown_profile(&value)?)))
                .collect();
            &[]
        }
        ValueType::Bool
        | ValueType::Text
        | ValueType::CommandLine
        | ValueType::TextList { .. }
        | ValueType::Integer { .. }
        | ValueType::IntegerOrWord { .. }
        | ValueType::Duration { .. }
        | ValueType::Choice { .. }
        | ValueType::Map { .. }
        | ValueType::TextPairs { .. }
        | ValueType::Models
        | ValueType::Flags { .. }
        | ValueType::SessionWidgets { .. }
        | ValueType::Token { .. } => &[],
    };
    let set_in = |sharing: Sharing, name: &str| {
        found
            .iter()
            .find(|(s, n, _)| *s == sharing && n == name)
            .map(|(_, _, v)| v)
    };
    // Names in order: a list's as merged, a map's by key, but the flags', which are offered in the file's.
    let mut names: Vec<String> = match shape {
        EntryShape::List => current
            .as_array()
            .map(|items| items.iter().filter_map(item_name).map(str::to_string).collect())
            .unwrap_or_default(),
        EntryShape::Map => Vec::new(),
    };
    for (_, name, _) in &found {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    match (shape, entry.value_type) {
        (EntryShape::List, _) | (EntryShape::Map, ValueType::Flags { .. }) => {}
        (EntryShape::Map, _) => names.sort(),
    }
    let mut out = Vec::new();
    for name in names {
        let local = set_in(Sharing::Local, &name);
        let shared = set_in(Sharing::Shared, &name);
        let choice = choices.iter().find(|c| c.choice.name == name);
        for (sharing, value) in [(Sharing::Local, local), (Sharing::Shared, shared)] {
            let Some(value) = value else { continue };
            let options = choice.map(|c| options(c, sharing, local, shared)).unwrap_or_default();
            let overridden = match (sharing, local, choice) {
                (Sharing::Local, _, _) | (Sharing::Shared, None, _) => Overridden::No,
                (Sharing::Shared, Some(_), None) => Overridden::Whole,
                (Sharing::Shared, Some(local), Some(choice)) => {
                    let keys: Vec<String> = choice
                        .options
                        .iter()
                        .filter(|o| option_value(local, o.key).is_some() && option_value(value, o.key).is_some())
                        .map(|o| o.key.to_string())
                        .collect();
                    match keys.is_empty() {
                        true => Overridden::No,
                        false => Overridden::Options { keys },
                    }
                }
            };
            out.push(EntryInfo {
                entry: name.clone(),
                value: value.clone(),
                placement: sharing,
                overridden,
                options,
            });
        }
    }
    out
}

/// A list item's name: the string, or a table's `name`.
fn item_name(item: &Value) -> Option<&str> {
    item.as_str().or_else(|| item.get("name").and_then(Value::as_str))
}

fn option_value<'a>(item: &'a Value, key: &str) -> Option<&'a str> {
    item.get(key).and_then(Value::as_str)
}

/// Each option of `choice` for the entry in `sharing`: what it sets, and the value in effect, from the nearer file that
/// sets it, else the default.
fn options(
    choice: &ListChoice,
    sharing: Sharing,
    local: Option<&Value>,
    shared: Option<&Value>,
) -> Vec<EffectiveOption> {
    let this = match sharing {
        Sharing::Local => local,
        Sharing::Shared => shared,
    };
    choice
        .options
        .iter()
        .map(|option| {
            let (value, source) = match (
                local.and_then(|v| option_value(v, option.key)),
                shared.and_then(|v| option_value(v, option.key)),
            ) {
                (Some(v), _) => (v.to_string(), OptionSource::Local),
                (None, Some(v)) => (v.to_string(), OptionSource::Shared),
                (None, None) => (option.default.to_string(), OptionSource::Default),
            };
            EffectiveOption {
                key: option.key,
                set: this.and_then(|v| option_value(v, option.key)).map(str::to_string),
                value,
                source,
            }
        })
        .collect()
}

/// `settings.entry`: one entry of a per-entry setting, in one file.
#[derive(Debug, Clone, Deserialize)]
pub struct EntryRequest {
    pub scope: Scope,
    pub key: String,
    /// The map key, or the list item's name; for `Add`, the name the new entry's key is made from.
    pub entry: String,
    /// Where the entry is, or, for a new one, where it goes.
    pub file: Sharing,
    pub change: EntryChangeRequest,
}

/// What happens to the entry, as the apps send it.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EntryChangeRequest {
    Set {
        value: Value,
    },
    /// A new entry whose key the daemon makes: a kind of flag's.
    Add {
        value: Value,
    },
    Rename {
        to: String,
    },
    Remove,
    Move,
}

/// A checked entry change.
#[derive(Debug)]
pub struct EntryEdit {
    scope: Scope,
    key: &'static str,
    shape: EntryShape,
    entry: EditedEntry,
    file: Sharing,
    change: EntryChange,
}

/// The entry a change is about.
#[derive(Debug)]
enum EditedEntry {
    Named(String),
    /// A new kind of flag, by its name: its key is made when it's written, from the ones the files have then.
    NewFlag(String),
}

/// Checks an entry change: the key is a per-entry setting the apps may change, the entry's name and value have its
/// type. The file's own check runs when it's written.
pub fn validate_entry(request: EntryRequest) -> Result<EntryEdit, SetError> {
    let entry = catalog_entry(request.scope, &request.key).ok_or_else(|| SetError::Unknown {
        scope: request.scope,
        key: request.key.clone(),
    })?;
    let shape = entry
        .value_type
        .shape()
        .ok_or(SetError::Whole { key: entry.key.into() })?;
    let wrong = |expected| SetError::WrongType {
        key: entry.key.into(),
        expected,
    };
    let name_ok = |name: &str| !name.trim().is_empty() && name.trim() == name;
    if !name_ok(&request.entry) {
        return Err(wrong("an entry name with no surrounding spaces"));
    }
    let edited = match (&request.change, entry.value_type) {
        (EntryChangeRequest::Add { value }, ValueType::Flags { .. }) if value.is_object() => {
            EditedEntry::NewFlag(request.entry.clone())
        }
        (EntryChangeRequest::Add { .. }, _) => return Err(wrong("a new entry by its own name")),
        (
            EntryChangeRequest::Set { .. }
            | EntryChangeRequest::Rename { .. }
            | EntryChangeRequest::Remove
            | EntryChangeRequest::Move,
            _,
        ) => EditedEntry::Named(request.entry.clone()),
    };
    let change = match request.change {
        EntryChangeRequest::Set { value } | EntryChangeRequest::Add { value } => {
            EntryChange::Set(check_value(entry, &request.entry, value)?)
        }
        EntryChangeRequest::Rename { to } => {
            if !name_ok(&to) {
                return Err(wrong("an entry name with no surrounding spaces"));
            }
            match entry.value_type {
                // A preset is renamed by choosing another: its options are its own.
                ValueType::ChoiceList { .. } => return Err(wrong("a new entry rather than a renamed preset")),
                // Sessions and shortcuts name a flag by its key: its name is in its value.
                ValueType::Flags { .. } => return Err(wrong("a flag's new name, not a new key")),
                ValueType::Bool
                | ValueType::Text
                | ValueType::CommandLine
                | ValueType::TextList { .. }
                | ValueType::Integer { .. }
                | ValueType::IntegerOrWord { .. }
                | ValueType::Duration { .. }
                | ValueType::Choice { .. }
                | ValueType::Map { .. }
                | ValueType::TextPairs { .. }
                | ValueType::Models
                | ValueType::ModelProfiles
                | ValueType::SessionWidgets { .. }
                | ValueType::Token { .. } => {}
            }
            EntryChange::Rename(to)
        }
        EntryChangeRequest::Remove => EntryChange::Remove,
        EntryChangeRequest::Move => EntryChange::Move,
    };
    Ok(EntryEdit {
        scope: request.scope,
        key: entry.key,
        shape,
        entry: edited,
        file: request.file,
        change,
    })
}

/// A value for entry `name`: a map's value is one of its values; a list item is its name (a text list's, or a choice's
/// with only valid options); a profile is a model choice. Returned in the file's form.
fn check_value(entry: &CatalogEntry, name: &str, value: Value) -> Result<Value, SetError> {
    let (ok, expected) = match entry.value_type {
        ValueType::ModelProfiles => return models::written_profile(&value),
        ValueType::Flags { .. } => return flags::written(&value),
        ValueType::Map { values, .. } => (
            value.as_str().is_some_and(|v| values.iter().any(|c| c.name == v)),
            "one of the listed values",
        ),
        ValueType::TextList { .. } => (value.as_str() == Some(name), "the item's text"),
        ValueType::ChoiceList { choices } => (
            choices
                .iter()
                .find(|c| c.choice.name == name)
                .is_some_and(|choice| match &value {
                    Value::String(s) => s == name,
                    Value::Object(table) => table.iter().all(|(k, v)| match k.as_str() {
                        "name" => v.as_str() == Some(name),
                        option => choice
                            .option(option)
                            .is_some_and(|o| v.as_str().is_some_and(|v| o.values.iter().any(|c| c.name == v))),
                    }),
                    Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) => false,
                }),
            "a listed choice, by name or with its listed options",
        ),
        ValueType::Bool
        | ValueType::Text
        | ValueType::CommandLine
        | ValueType::Integer { .. }
        | ValueType::IntegerOrWord { .. }
        | ValueType::Duration { .. }
        | ValueType::Choice { .. }
        | ValueType::TextPairs { .. }
        | ValueType::Models
        | ValueType::SessionWidgets { .. }
        | ValueType::Token { .. } => return Err(SetError::Whole { key: entry.key.into() }),
    };
    match ok {
        true => Ok(value),
        false => Err(SetError::WrongType {
            key: entry.key.into(),
            expected,
        }),
    }
}

/// Writes a checked entry change to its file (and, for a move, the other one).
pub fn write_entry(paths: &Paths, edit: &EntryEdit) -> Result<(), SetError> {
    let entry = match &edit.entry {
        EditedEntry::Named(entry) => entry.clone(),
        EditedEntry::NewFlag(name) => flags::new_key(paths, name),
    };
    if edit.key == models::PROFILES {
        models::check_profile(paths, &entry, edit.file, &edit.change)?;
    }
    crate::config::set_global_entry(
        paths,
        edit.scope,
        &catalog_key(edit.key),
        edit.shape,
        &entry,
        edit.file,
        &edit.change,
    )?;
    Ok(())
}

impl EntryEdit {
    pub fn key(&self) -> &'static str {
        self.key
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }
}
