//! One entry of a value the levels merge entry by entry: a key of a map (`[sandbox.filesystem] "~/x"`) or an item of a
//! list (`presets`, `workers.clone.skipped_paths`), changed in one file of a pair and nowhere else. Setting, renaming, or removing an
//! entry touches only the file that holds it, so the other file's entries stay where they are; moving one writes it
//! into the other file, then removes it here, as [`FilePair::set`] moves a key.
//!
//! A map's entry may be a table of its own (`[models.profiles.openai]`): it's written as one, and keeps its place in the
//! file and the comment above it. One a person wrote inline stays inline.
//!
//! A list item is named by [`item_name`]: the string, or a table's `name` (a preset with options).

use std::path::Path;

use toml_edit::{Array, DocumentMut, Item, Value};

use super::edit::{
    EditError, document, get, insert, item_from_json, link_target, read, remove, replace, unplaced, write_document,
};
use crate::{
    config::{
        ConfigError,
        model::paths::{FilePair, Sharing},
    },
    project::private_files::{Over, RuleAdded},
};

/// The shape of the value an entry belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryShape {
    /// A table of keys to values.
    Map,
    /// An array of items, each a string or a table with a `name`.
    List,
}

/// What happens to one entry.
#[derive(Debug, Clone, PartialEq)]
pub enum EntryChange {
    /// Set its value: a map key's, or the list item itself (a name, or a table with its options). A new entry is added
    /// at the end.
    Set(serde_json::Value),
    /// Rename a map key, or replace a list item's name, keeping its value and place.
    Rename(String),
    Remove,
    /// Move it to the other file of the pair, as it is.
    Move,
}

/// Why an entry change was refused before any file was written.
#[derive(Debug, thiserror::Error)]
pub enum EntryError {
    #[error("{key} has no entry {entry:?} in {file}")]
    Missing { key: String, entry: String, file: String },
    #[error("{key} already has {entry:?} in {file}")]
    Taken { key: String, entry: String, file: String },
    #[error(transparent)]
    Edit(#[from] EditError),
}

/// A list item's name: the string, or a table's `name`.
pub fn item_name(item: &Value) -> Option<&str> {
    match item {
        Value::String(s) => Some(s.value()),
        Value::InlineTable(table) => table.get("name").and_then(Value::as_str),
        Value::Integer(_) | Value::Float(_) | Value::Boolean(_) | Value::Datetime(_) | Value::Array(_) => None,
    }
}

/// The entries of `key` in one file's document, as JSON: a map's keys to values, or a list's items.
pub fn entries(doc: &DocumentMut, key: &[&str], shape: EntryShape) -> Vec<(String, serde_json::Value)> {
    let Some(item) = get(doc, key) else {
        return Vec::new();
    };
    match shape {
        EntryShape::Map => match item.as_table_like() {
            Some(table) => table
                .iter()
                .filter_map(|(k, v)| v.clone().into_value().ok().map(|v| (k.to_string(), json(&v))))
                .collect(),
            None => Vec::new(),
        },
        EntryShape::List => match item.as_array() {
            Some(array) => array
                .iter()
                .filter_map(|v| item_name(v).map(|name| (name.to_string(), json(v))))
                .collect(),
            None => Vec::new(),
        },
    }
}

/// A TOML value as JSON.
fn json(value: &Value) -> serde_json::Value {
    let text = value.to_string();
    toml::from_str::<toml::Table>(&format!("v = {}", text.trim()))
        .ok()
        .and_then(|mut t| t.remove("v"))
        .and_then(|v| serde_json::to_value(v).ok())
        .unwrap_or(serde_json::Value::Null)
}

/// A JSON value as the TOML item written for one entry: a map's table on its own (`[models.profiles.openai]`), a list's
/// inline (a preset's is `{ name = …, login = … }`).
fn toml_item(value: &serde_json::Value, shape: EntryShape, entry: &str, path: &Path) -> Result<Item, EditError> {
    match shape {
        EntryShape::Map => item_from_json(&[entry], value, path),
        EntryShape::List => inline(value, path).map(Item::Value),
    }
}

fn inline(value: &serde_json::Value, path: &Path) -> Result<Value, EditError> {
    let invalid = |reason: String| EditError::Value {
        path: path.to_path_buf(),
        reason,
    };
    let text = toml::to_string(&serde_json::json!({ "v": value })).map_err(|e| invalid(e.to_string()))?;
    let mut doc = document(&text, path)?;
    let item = doc.as_table_mut().remove("v").unwrap_or(Item::None);
    let mut value = item
        .into_value()
        .map_err(|_| invalid("an entry is a value, not a table of tables".into()))?;
    value.decor_mut().clear();
    Ok(value)
}

/// Changes one entry of `key` in the file `sharing` names (and, for a move, the other one too). `validate` checks every
/// new file text before it's written; a refused move leaves both files as they were.
pub fn change_entry(
    files: &FilePair,
    key: &[&str],
    shape: EntryShape,
    entry: &str,
    sharing: Sharing,
    change: &EntryChange,
    validate: &dyn Fn(&str, &Path, Sharing) -> Result<(), ConfigError>,
) -> Result<Option<RuleAdded>, EntryError> {
    let path = files.path(sharing).ok_or_else(|| EditError::NoLocalFile {
        path: files.shared.clone(),
    })?;
    let name = |sharing: Sharing| files.path(sharing).map(display).unwrap_or_default();
    match change {
        EntryChange::Set(value) => {
            let value = toml_item(value, shape, entry, path)?;
            edit(path, sharing, validate, &mut |doc| {
                set(doc, key, shape, entry, value.clone(), path)
            })
        }
        EntryChange::Rename(to) => {
            if to == entry {
                return Ok(None);
            }
            edit(path, sharing, validate, &mut |doc| {
                rename(doc, key, shape, entry, to, path, &name(sharing))
            })
        }
        EntryChange::Remove => edit(path, sharing, validate, &mut |doc| {
            take(doc, key, shape, entry, path).map(|taken| taken.is_some())
        }),
        EntryChange::Move => {
            let other = sharing.other();
            let other_path = files.path(other).ok_or_else(|| EditError::NoLocalFile {
                path: files.shared.clone(),
            })?;
            let here = read(path)?.map(|text| document(&text, path)).transpose()?;
            let value = here
                .as_ref()
                .and_then(|doc| find(doc, key, shape, entry))
                .map(unplaced)
                .ok_or_else(|| EntryError::Missing {
                    key: key.join("."),
                    entry: entry.to_string(),
                    file: name(sharing),
                })?;
            // The destination first, so the entry is never in neither file; if removing it here then fails, the
            // destination goes back to what it was.
            let target = link_target(other_path)?;
            let previous = read(&target)?;
            // The other file has the same entry: moving would overwrite its value. Refused, checked again on the read
            // the write makes.
            let added = edit(other_path, other, validate, &mut |doc| {
                if find(doc, key, shape, entry).is_some() {
                    return Err(EntryError::Taken {
                        key: key.join("."),
                        entry: entry.to_string(),
                        file: name(other),
                    });
                }
                set(doc, key, shape, entry, value.clone(), other_path)
            })?;
            if let Err(e) = edit(path, sharing, validate, &mut |doc| {
                take(doc, key, shape, entry, path).map(|taken| taken.is_some())
            }) {
                match previous {
                    Some(text) => drop(replace(other_path, &target, &text, Over::Anything).map_err(EntryError::Edit)?),
                    None => {
                        let _ = std::fs::remove_file(&target);
                    }
                }
                return Err(e);
            }
            Ok(added)
        }
    }
}

fn display(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// One checked read-modify-write of `path`; an edit's own refusal (a missing entry) stops it.
fn edit(
    path: &Path,
    sharing: Sharing,
    validate: &dyn Fn(&str, &Path, Sharing) -> Result<(), ConfigError>,
    change: &mut dyn FnMut(&mut DocumentMut) -> Result<bool, EntryError>,
) -> Result<Option<RuleAdded>, EntryError> {
    let mut refused: Option<EntryError> = None;
    let result = write_document(
        path,
        &mut |doc| match change(doc) {
            Ok(changed) => Ok(changed),
            Err(EntryError::Edit(e)) => Err(e),
            Err(other) => {
                refused = Some(other);
                Ok(false)
            }
        },
        &|text, path| validate(text, path, sharing),
    );
    match refused {
        Some(refused) => Err(refused),
        None => result.map_err(EntryError::Edit),
    }
}

fn get_mut<'a>(doc: &'a mut DocumentMut, key: &[&str]) -> Option<&'a mut Item> {
    let mut item = doc.as_item_mut();
    for part in key {
        item = item.get_mut(part)?;
    }
    (!item.is_none()).then_some(item)
}

/// The entry as the document has it, if it does.
fn find(doc: &DocumentMut, key: &[&str], shape: EntryShape, entry: &str) -> Option<Item> {
    let item = get(doc, key)?;
    match shape {
        EntryShape::Map => item.as_table_like()?.get(entry).cloned(),
        EntryShape::List => item
            .as_array()?
            .iter()
            .find(|v| item_name(v) == Some(entry))
            .cloned()
            .map(Item::Value),
    }
}

/// An entry as a value: a table inline.
fn as_value(item: Item, path: &Path) -> Result<Value, EditError> {
    item.into_value().map_err(|_| EditError::Value {
        path: path.to_path_buf(),
        reason: "an entry is a value or a table".into(),
    })
}

/// Sets the entry, in place when it's there, else at the end.
fn set(
    doc: &mut DocumentMut,
    key: &[&str],
    shape: EntryShape,
    entry: &str,
    value: Item,
    path: &Path,
) -> Result<bool, EntryError> {
    match shape {
        EntryShape::Map => {
            let mut full: Vec<&str> = key.to_vec();
            full.push(entry);
            let value = match (find(doc, key, shape, entry), value) {
                // Written inline by hand: it stays inline.
                (Some(Item::Value(_)), value @ Item::Table(_)) => {
                    let mut value = as_value(value, path)?;
                    value.decor_mut().clear();
                    Item::Value(value)
                }
                (_, value) => value,
            };
            insert(doc, &full, value, path)?;
        }
        EntryShape::List => {
            let value = as_value(value, path)?;
            let mut array = get(doc, key)
                .and_then(Item::as_array)
                .cloned()
                .unwrap_or_else(Array::new);
            let index = array.iter().position(|v| item_name(v) == Some(entry));
            match index {
                Some(index) => {
                    let decor = array.get(index).map(|v| v.decor().clone());
                    array.replace(index, value);
                    if let (Some(decor), Some(slot)) = (decor, array.get_mut(index)) {
                        *slot.decor_mut() = decor;
                    }
                }
                None => array.push(value),
            }
            insert(doc, key, Item::Value(Value::Array(array)), path)?;
        }
    }
    Ok(true)
}

/// Removes the entry and returns its value; removes the map or list when it's left empty.
fn take(
    doc: &mut DocumentMut,
    key: &[&str],
    shape: EntryShape,
    entry: &str,
    path: &Path,
) -> Result<Option<Item>, EntryError> {
    let Some(value) = find(doc, key, shape, entry) else {
        return Ok(None);
    };
    match shape {
        EntryShape::Map => {
            let mut full: Vec<&str> = key.to_vec();
            full.push(entry);
            remove(doc, &full);
            if get(doc, key)
                .and_then(Item::as_table_like)
                .is_some_and(|t| t.is_empty())
            {
                remove(doc, key);
            }
        }
        EntryShape::List => {
            let mut array = get(doc, key)
                .and_then(Item::as_array)
                .cloned()
                .unwrap_or_else(Array::new);
            array.retain(|v| item_name(v) != Some(entry));
            match array.is_empty() {
                true => {
                    remove(doc, key);
                }
                false => insert(doc, key, Item::Value(Value::Array(array)), path)?,
            }
        }
    }
    Ok(Some(value))
}

/// Renames the entry in place: a map key keeps its value and comment; a list item its options.
fn rename(
    doc: &mut DocumentMut,
    key: &[&str],
    shape: EntryShape,
    entry: &str,
    to: &str,
    path: &Path,
    file: &str,
) -> Result<bool, EntryError> {
    if find(doc, key, shape, to).is_some() {
        return Err(EntryError::Taken {
            key: key.join("."),
            entry: to.to_string(),
            file: file.to_string(),
        });
    }
    let missing = || EntryError::Missing {
        key: key.join("."),
        entry: entry.to_string(),
        file: file.to_string(),
    };
    match shape {
        EntryShape::Map => {
            // A map's keys keep their order in the file: the table is rebuilt in place, with the new key where the old
            // one was, so the table itself keeps its place and comments. The comment above a `key = value` is the
            // key's, so each new key takes the old one's.
            let table = get_mut(doc, key)
                .and_then(Item::as_table_like_mut)
                .ok_or_else(missing)?;
            if table.get(entry).is_none() {
                return Err(missing());
            }
            let pairs: Vec<_> = table
                .iter()
                .map(|(k, v)| {
                    (
                        k.to_string(),
                        v.clone(),
                        table.key(k).map(|key| key.leaf_decor().clone()),
                    )
                })
                .collect();
            table.clear();
            for (k, v, decor) in pairs {
                let k = match k == entry {
                    true => to.to_string(),
                    false => k,
                };
                table.insert(&k, v);
                if let (Some(decor), Some(mut key)) = (decor, table.key_mut(&k)) {
                    *key.leaf_decor_mut() = decor;
                }
            }
        }
        EntryShape::List => {
            let mut array = get(doc, key).and_then(Item::as_array).cloned().ok_or_else(missing)?;
            let index = array
                .iter()
                .position(|v| item_name(v) == Some(entry))
                .ok_or_else(missing)?;
            let renamed = match array.get(index) {
                Some(Value::InlineTable(table)) => {
                    let mut table = table.clone();
                    table.insert("name", Value::from(to));
                    Value::InlineTable(table)
                }
                Some(_) | None => Value::from(to),
            };
            array.replace(index, renamed);
            insert(doc, key, Item::Value(Value::Array(array)), path)?;
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::model::paths::Scope;

    fn ok(_: &str, _: &Path, _: Sharing) -> Result<(), ConfigError> {
        Ok(())
    }

    fn pair(dir: &Path) -> FilePair {
        FilePair::of(dir, Scope::Project)
    }

    fn text(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    const FS: &[&str] = &["sandbox", "filesystem"];
    const PRESETS: &[&str] = &["sandbox", "presets"];

    /// Each change writes one entry of one file: the other file, and the other entries, are left as they were.
    #[test]
    fn map_entries_change_in_their_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let files = pair(dir.path());
        let local = files.local.clone().unwrap();
        std::fs::write(
            &files.shared,
            "# mine\n[sandbox.filesystem]\n\"~/a\" = \"read\" # a\n\"~/b\" = \"write\"\n",
        )
        .unwrap();
        std::fs::write(&local, "[sandbox.filesystem]\n\"~/c\" = \"deny\"\n").unwrap();
        let shared_before = text(&files.shared);
        let change = |entry: &str, sharing, change: EntryChange| {
            change_entry(&files, FS, EntryShape::Map, entry, sharing, &change, &ok).unwrap()
        };

        change("~/c", Sharing::Local, EntryChange::Set(serde_json::json!("read")));
        assert_eq!(text(&local), "[sandbox.filesystem]\n\"~/c\" = \"read\"\n");
        assert_eq!(text(&files.shared), shared_before, "the shared file is left alone");

        change("~/a", Sharing::Shared, EntryChange::Rename("~/z".into()));
        let shared = text(&files.shared);
        assert!(shared.starts_with("# mine\n"), "{shared}");
        let z = shared.find("\"~/z\"").unwrap();
        assert!(z < shared.find("\"~/b\"").unwrap(), "in place: {shared}");

        change("~/z", Sharing::Shared, EntryChange::Remove);
        assert!(!text(&files.shared).contains("~/z"));
        assert!(text(&files.shared).contains("\"~/b\" = \"write\""));

        change("~/b", Sharing::Shared, EntryChange::Move);
        assert!(!text(&files.shared).contains("filesystem"), "{}", text(&files.shared));
        assert!(text(&local).contains("\"~/b\" = \"write\""));
        assert!(text(&local).contains("\"~/c\" = \"read\""));
    }

    #[test]
    fn renaming_onto_an_existing_entry_or_a_missing_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let files = pair(dir.path());
        std::fs::write(
            &files.shared,
            "[sandbox.filesystem]\n\"~/a\" = \"read\"\n\"~/b\" = \"write\"\n",
        )
        .unwrap();
        let before = text(&files.shared);
        let rename = |entry: &str, to: &str| {
            change_entry(
                &files,
                FS,
                EntryShape::Map,
                entry,
                Sharing::Shared,
                &EntryChange::Rename(to.into()),
                &ok,
            )
        };
        assert!(matches!(rename("~/a", "~/b"), Err(EntryError::Taken { .. })));
        assert!(matches!(rename("~/x", "~/y"), Err(EntryError::Missing { .. })));
        assert_eq!(text(&files.shared), before);
    }

    /// A list item is found by its name, a table's too; setting a preset's options keeps its place.
    #[test]
    fn list_items_are_named_and_kept_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let files = pair(dir.path());
        std::fs::write(
            &files.shared,
            "[sandbox]\npresets = [\"rust\", \"pi-claude-code\", \"node\"]\n",
        )
        .unwrap();
        let change = |entry: &str, change: EntryChange| {
            change_entry(&files, PRESETS, EntryShape::List, entry, Sharing::Shared, &change, &ok).unwrap()
        };
        change(
            "pi-claude-code",
            EntryChange::Set(serde_json::json!({ "name": "pi-claude-code", "login": "keychain" })),
        );
        let doc = document(&text(&files.shared), &files.shared).unwrap();
        let names: Vec<_> = entries(&doc, PRESETS, EntryShape::List)
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(names, ["rust", "pi-claude-code", "node"]);
        assert_eq!(
            entries(&doc, PRESETS, EntryShape::List)[1].1,
            serde_json::json!({ "name": "pi-claude-code", "login": "keychain" })
        );
        change("pi-claude-code", EntryChange::Set(serde_json::json!("pi-claude-code")));
        assert!(
            text(&files.shared).contains("\"pi-claude-code\""),
            "{}",
            text(&files.shared)
        );
        change("swift", EntryChange::Set(serde_json::json!("swift")));
        change("rust", EntryChange::Remove);
        change("node", EntryChange::Remove);
        change("pi-claude-code", EntryChange::Remove);
        change("swift", EntryChange::Remove);
        assert!(!text(&files.shared).contains("presets"), "{}", text(&files.shared));
    }

    /// An entry that's a table of its own is changed in place, keeping the comment above it and everything around it.
    #[test]
    fn table_entries_keep_their_place() {
        const PROFILES: &[&str] = &["models", "profiles"];
        let dir = tempfile::tempdir().unwrap();
        let files = pair(dir.path());
        let local = files.local.clone().unwrap();
        let models = "# work\n[models.profiles.work]\nmain = \"p/a\" # best\nreviewer = \"@main\"\n";
        let rest = "\n[models.profiles.home]\nmain = \"p/b\"\n\n[workers.clone]\nskipped_paths = [\"x\"]\n";
        std::fs::write(&files.shared, format!("{models}{rest}")).unwrap();
        let change = |entry: &str, sharing, change: EntryChange| {
            change_entry(&files, PROFILES, EntryShape::Map, entry, sharing, &change, &ok).unwrap()
        };
        let listed = |path: &Path| entries(&document(&text(path), path).unwrap(), PROFILES, EntryShape::Map);
        assert_eq!(
            listed(&files.shared),
            [
                (
                    "work".to_string(),
                    serde_json::json!({ "main": "p/a", "reviewer": "@main" })
                ),
                ("home".to_string(), serde_json::json!({ "main": "p/b" })),
            ]
        );

        change(
            "work",
            Sharing::Shared,
            EntryChange::Set(serde_json::json!({ "main": "p/c:high" })),
        );
        assert_eq!(
            text(&files.shared),
            format!("# work\n[models.profiles.work]\nmain = \"p/c:high\"\n{rest}")
        );
        change("work", Sharing::Shared, EntryChange::Rename("job".into()));
        assert_eq!(
            text(&files.shared),
            format!("# work\n[models.profiles.job]\nmain = \"p/c:high\"\n{rest}")
        );

        // An empty one keeps its header; a move takes the table as it is.
        change("new", Sharing::Local, EntryChange::Set(serde_json::json!({})));
        assert_eq!(text(&local), "[models.profiles.new]\n");
        change("home", Sharing::Shared, EntryChange::Move);
        assert_eq!(
            text(&local),
            "[models.profiles.new]\n\n[models.profiles.home]\nmain = \"p/b\"\n"
        );
        change("job", Sharing::Shared, EntryChange::Remove);
        assert!(!text(&files.shared).contains("models"), "{}", text(&files.shared));
        assert!(text(&files.shared).contains("[workers.clone]\nskipped_paths = [\"x\"]\n"));
    }

    /// A table entry a person wrote inline stays inline.
    #[test]
    fn inline_table_entries_stay_inline() {
        let dir = tempfile::tempdir().unwrap();
        let files = pair(dir.path());
        std::fs::write(&files.shared, "[models.profiles]\nwork = { main = \"p/a\" } # mine\n").unwrap();
        change_entry(
            &files,
            &["models", "profiles"],
            EntryShape::Map,
            "work",
            Sharing::Shared,
            &EntryChange::Set(serde_json::json!({ "main": "p/b" })),
            &ok,
        )
        .unwrap();
        assert_eq!(
            text(&files.shared),
            "[models.profiles]\nwork = { main = \"p/b\" } # mine\n"
        );
    }

    /// Renaming an entry keeps the comments above it and above the others.
    #[test]
    fn a_rename_keeps_every_comment() {
        let dir = tempfile::tempdir().unwrap();
        let files = pair(dir.path());
        let before = "[sandbox.filesystem]\n# mine\n\"~/a\" = \"read\" # a\n\n# theirs\n\"~/b\" = \"write\"\n";
        std::fs::write(&files.shared, before).unwrap();
        let rename = EntryChange::Rename("~/z".into());
        change_entry(&files, FS, EntryShape::Map, "~/a", Sharing::Shared, &rename, &ok).unwrap();
        assert_eq!(text(&files.shared), before.replace("~/a", "~/z"));
    }

    /// Entries of a map that is itself written inline, at any depth, change in it.
    #[test]
    fn entries_of_an_inline_map_change_in_it() {
        const PROFILES: &[&str] = &["models", "profiles"];
        for (open, close) in [
            ("[models]\nprofiles = { ", " }\n"),
            ("models = { profiles = { ", " } }\n"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let files = pair(dir.path());
            let local = files.local.clone().unwrap();
            let shared = |entries: &str| format!("{open}{entries}{close}");
            std::fs::write(
                &files.shared,
                shared("work = { main = \"p/a\" }, home = { main = \"p/b\" }"),
            )
            .unwrap();
            let change = |entry: &str, change: EntryChange| {
                change_entry(&files, PROFILES, EntryShape::Map, entry, Sharing::Shared, &change, &ok).unwrap();
                entries(
                    &document(&text(&files.shared), &files.shared).unwrap(),
                    PROFILES,
                    EntryShape::Map,
                )
            };
            let entry = |name: &str, main: &str| (name.to_string(), serde_json::json!({ "main": main }));
            assert_eq!(
                change("work", EntryChange::Set(serde_json::json!({ "main": "p/c" }))),
                [entry("work", "p/c"), entry("home", "p/b")]
            );
            assert_eq!(
                change("new", EntryChange::Set(serde_json::json!({ "main": "p/n" }))),
                [entry("work", "p/c"), entry("home", "p/b"), entry("new", "p/n")]
            );
            assert_eq!(
                change("work", EntryChange::Rename("job".into())),
                [entry("job", "p/c"), entry("home", "p/b"), entry("new", "p/n")]
            );
            assert_eq!(
                change("home", EntryChange::Move),
                [entry("job", "p/c"), entry("new", "p/n")]
            );
            let moved = document(&text(&local), &local).unwrap();
            assert_eq!(entries(&moved, PROFILES, EntryShape::Map), [entry("home", "p/b")]);
            assert_eq!(change("job", EntryChange::Remove), [entry("new", "p/n")]);
            assert!(text(&files.shared).starts_with(open), "{}", text(&files.shared));
            assert_eq!(change("new", EntryChange::Remove), []);
            assert!(!text(&files.shared).contains("profiles"), "{}", text(&files.shared));
        }
    }

    /// A move onto an entry the other file has is refused: it would overwrite that file's value.
    #[test]
    fn a_move_never_overwrites_the_other_files_entry() {
        let dir = tempfile::tempdir().unwrap();
        let files = pair(dir.path());
        let local = files.local.clone().unwrap();
        std::fs::write(&files.shared, "[sandbox.filesystem]\n\"~/a\" = \"read\"\n").unwrap();
        std::fs::write(&local, "[sandbox.filesystem]\n\"~/a\" = \"write\"\n").unwrap();
        let result = change_entry(
            &files,
            FS,
            EntryShape::Map,
            "~/a",
            Sharing::Shared,
            &EntryChange::Move,
            &ok,
        );
        assert!(matches!(result, Err(EntryError::Taken { .. })));
        assert!(text(&local).contains("\"~/a\" = \"write\""));
        assert!(text(&files.shared).contains("\"~/a\" = \"read\""));
    }

    /// A move the destination refuses leaves both files as they were.
    #[test]
    fn a_refused_move_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let files = pair(dir.path());
        let local = files.local.clone().unwrap();
        std::fs::write(&files.shared, "[sandbox.filesystem]\n\"~/a\" = \"read\"\n").unwrap();
        let refuse_local = |_: &str, path: &Path, sharing: Sharing| match sharing {
            Sharing::Local => Err(ConfigError::invalid(path, "no")),
            Sharing::Shared => Ok(()),
        };
        let result = change_entry(
            &files,
            FS,
            EntryShape::Map,
            "~/a",
            Sharing::Shared,
            &EntryChange::Move,
            &refuse_local,
        );
        assert!(result.is_err());
        assert!(text(&files.shared).contains("\"~/a\" = \"read\""));
        assert!(!local.exists());
    }
}
