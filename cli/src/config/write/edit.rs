//! Writing one key of a `config.toml` / `config.local.toml` pair the way a person would: `toml_edit` keeps comments,
//! order, and formatting; the write goes to a symlink's target (a dotfiles repository keeps its link); and each write
//! rereads the file right before replacing it, so a hand edit made meanwhile is kept, not overwritten. [`edited`] is
//! the same change as text only, for a caller that writes the file another way (a protected file, through the daemon).

use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, InlineTable, Item, Table, TableLike, Value};

use super::layout;
use crate::{
    config::{
        ConfigError,
        model::paths::{FilePair, PITON_DIR, Sharing},
    },
    project::private_files::{Exposure, For, NewMode, Over, PrivateFile, RuleAdded, Write, WriteFailed, resolved},
};

/// Where a write puts the key: the file that sets it now, or one of the pair (moving it out of the other).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// The local file when it sets the key, else the shared one.
    Current,
    Move(Sharing),
}

#[derive(Debug, thiserror::Error)]
pub enum EditError {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("{path} isn't valid TOML: {reason}")]
    Parse { path: PathBuf, reason: String },
    #[error("{path}: `{key}` is inside a value that isn't a table")]
    NotATable { path: PathBuf, key: String },
    #[error(transparent)]
    Invalid(#[from] ConfigError),
    /// A project's local settings, which Git could pick up.
    #[error(transparent)]
    Exposed(#[from] Exposure),
    /// The line that makes Git ignore them was added, and it failed all the same.
    #[error("{failed}. {added}")]
    AfterRule { added: RuleAdded, failed: Box<EditError> },
    #[error("{path} kept changing while piton wrote it; try again")]
    Busy { path: PathBuf },
    #[error("{path}: {reason}")]
    Value { path: PathBuf, reason: String },
    #[error("{path} has no local file; its values are shared by every client")]
    NoLocalFile { path: PathBuf },
    /// A keymap edit named a `[[keyboard.shortcuts]]` block by its index, and the file has no block there with the
    /// context and device the edit expected: the file changed since the app read it.
    #[error("{path}: shortcut block {index} isn't the one Settings showed; the file changed, try again")]
    KeymapBlockChanged { path: PathBuf, index: usize },
}

impl FilePair {
    /// The file that sets `key`, if either does; the local file wins.
    pub fn placement(&self, key: &[&str]) -> Result<Option<Sharing>, EditError> {
        Ok(self.read()?.placement(key))
    }

    /// Both files, parsed once, to tell where many keys are set.
    pub fn read(&self) -> Result<Placements, EditError> {
        let parse = |sharing| -> Result<Option<DocumentMut>, EditError> {
            let Some(path) = self.path(sharing) else {
                return Ok(None);
            };
            read(path)?.map(|text| document(&text, path)).transpose()
        };
        Ok(Placements {
            shared: parse(Sharing::Shared)?,
            local: parse(Sharing::Local)?,
        })
    }

    /// The file of `sharing`, or why this pair has none.
    fn file(&self, sharing: Sharing) -> Result<&Path, EditError> {
        self.path(sharing).ok_or_else(|| EditError::NoLocalFile {
            path: self.shared.clone(),
        })
    }

    /// Sets `key` to `value` (removes it for `None`, back to its default) in the file `placement` names, removing it
    /// from the other one when it moves. `validate` checks each new file text before it's written, so an invalid result
    /// leaves both files as they were.
    pub fn set(
        &self,
        key: &[&str],
        value: Option<Item>,
        placement: Placement,
        validate: &dyn Fn(&str, &Path, Sharing) -> Result<(), ConfigError>,
    ) -> Result<Sharing, EditError> {
        let sharing = match placement {
            Placement::Current => self.placement(key)?.unwrap_or(Sharing::Shared),
            Placement::Move(sharing) => sharing,
        };
        let other = sharing.other();
        // The destination first, so the key is never in neither file; if removing it from the other file then fails,
        // the destination goes back to what it was, so a failed move changes nothing.
        let destination = self.file(sharing)?;
        let previous = read(&link_target(destination)?)?;
        write_key(destination, key, value.as_ref(), &|text, path| {
            validate(text, path, sharing)
        })?;
        if matches!(placement, Placement::Move(_))
            && let Some(other_path) = self.path(other)
            && let Err(e) = write_key(other_path, key, None, &|text, path| validate(text, path, other))
        {
            let target = link_target(destination)?;
            match previous {
                Some(text) => drop(replace(destination, &target, &text, Over::Anything)?),
                None => {
                    let _ = std::fs::remove_file(&target);
                }
            }
            return Err(e);
        }
        Ok(sharing)
    }
}

/// A file pair's parsed documents.
#[derive(Debug)]
pub struct Placements {
    shared: Option<DocumentMut>,
    local: Option<DocumentMut>,
}

impl Placements {
    /// The file that sets a dotted `key` (`pi.stop.kill_after`), if either does; the local file wins.
    pub fn of(&self, key: &str) -> Option<Sharing> {
        self.placement(&key.split('.').collect::<Vec<_>>())
    }

    /// The file that sets `key`, if either does; the local file wins.
    pub fn placement(&self, key: &[&str]) -> Option<Sharing> {
        let sets = |doc: &Option<DocumentMut>| doc.as_ref().is_some_and(|doc| get(doc, key).is_some());
        if sets(&self.local) {
            Some(Sharing::Local)
        } else if sets(&self.shared) {
            Some(Sharing::Shared)
        } else {
            None
        }
    }
}

/// Read-modify-write of one key, retried when the file changes underneath.
pub fn write_key(
    path: &Path,
    key: &[&str],
    value: Option<&Item>,
    validate: &dyn Fn(&str, &Path) -> Result<(), ConfigError>,
) -> Result<Option<RuleAdded>, EditError> {
    write_changes(path, &[Change { key, value }], validate)
}

/// One key of a file set to a value, or removed (`None`).
#[derive(Debug, Clone, Copy)]
pub struct Change<'a> {
    pub key: &'a [&'a str],
    pub value: Option<&'a Item>,
}

/// Appends `entry` to the array of tables at `key` (`[[sandbox.commands]]`), creating it; keeps the rest of the file.
pub fn append_table(
    path: &Path,
    key: &[&str],
    entry: &Table,
    validate: &dyn Fn(&str, &Path) -> Result<(), ConfigError>,
) -> Result<Option<RuleAdded>, EditError> {
    let Some((last, tables)) = key.split_last() else {
        return Ok(None);
    };
    let not_a_table = || EditError::NotATable {
        path: path.to_path_buf(),
        key: key.join("."),
    };
    write_with(path, validate, &mut || {}, &mut |text| {
        let mut doc = document(text.unwrap_or(""), path)?;
        let mut table: &mut Table = doc.as_table_mut();
        for part in tables {
            let entry = table.entry(part).or_insert_with(|| {
                let mut new = Table::new();
                new.set_implicit(true);
                Item::Table(new)
            });
            table = entry.as_table_mut().ok_or_else(not_a_table)?;
        }
        let array = table
            .entry(last)
            .or_insert_with(|| Item::ArrayOfTables(toml_edit::ArrayOfTables::new()))
            .as_array_of_tables_mut()
            .ok_or_else(not_a_table)?;
        let mut entry = entry.clone();
        entry.set_position(None);
        entry.decor_mut().set_prefix("\n");
        layout::table(&mut entry);
        array.push(entry);
        Ok(Some(doc.to_string().trim_start_matches('\n').to_string()))
    })
}

/// Several changes to one file, written together: one read-modify-write, checked as a whole.
pub fn write_changes(
    path: &Path,
    changes: &[Change],
    validate: &dyn Fn(&str, &Path) -> Result<(), ConfigError>,
) -> Result<Option<RuleAdded>, EditError> {
    write_key_with(path, changes, validate, &mut || {})
}

/// The file's text with the changes applied in order, or `None` when that changes nothing. `text` is the file's
/// current text, `None` when it doesn't exist.
pub fn edited(text: Option<&str>, changes: &[Change], path: &Path) -> Result<Option<String>, EditError> {
    let sets = changes.iter().any(|change| change.value.is_some());
    let Some(text) = text.or(sets.then_some("")) else {
        // Only removals from a file that doesn't exist: nothing to do.
        return Ok(None);
    };
    let mut doc = document(text, path)?;
    let mut changed = false;
    for change in changes {
        changed |= match change.value {
            Some(value) => {
                insert(&mut doc, change.key, value.clone(), path)?;
                true
            }
            None => remove(&mut doc, change.key),
        };
    }
    // A table added to an empty file brings the blank line that separates tables; the file doesn't start with one.
    let new = changed.then(|| doc.to_string().trim_start_matches('\n').to_string());
    Ok(new.filter(|new| new != text))
}

/// A JSON value as the TOML item a person would write for `key`: objects as `[tables]` (lists of objects as
/// `[[tables]]`), other values inline. `null` has no TOML form and is refused.
pub fn item_from_json(key: &[&str], value: &serde_json::Value, path: &Path) -> Result<Item, EditError> {
    let Some((last, _)) = key.split_last() else {
        return Err(EditError::Value {
            path: path.to_path_buf(),
            reason: "an empty key".into(),
        });
    };
    let wrapped = serde_json::json!({ *last: value });
    let text = toml::to_string(&wrapped).map_err(|e| EditError::Value {
        path: path.to_path_buf(),
        reason: format!("{}: {e}", key.join(".")),
    })?;
    let mut doc = document(&text, path)?;
    let mut item = doc.as_table_mut().remove(last).unwrap_or(Item::None);
    // Positions from the scratch document would reorder the file the item goes into; without them, tables follow the
    // table they're inserted after.
    place(&mut item, None);
    if let Item::Table(table) = &mut item {
        table.set_implicit(false);
        // A blank line before a new table, as the file's own tables have.
        table.decor_mut().set_prefix("\n");
    }
    Ok(item)
}

/// An item taken from one document, to insert into another: a table follows the one it's inserted after, with a blank
/// line before it.
pub(super) fn unplaced(mut item: Item) -> Item {
    place(&mut item, None);
    if let Item::Table(table) = &mut item {
        let above = table.decor().prefix().and_then(|raw| raw.as_str()).unwrap_or("");
        if !above.starts_with('\n') {
            let above = format!("\n{above}");
            table.decor_mut().set_prefix(above);
        }
    }
    item
}

/// Sets the document position of `item`'s tables (nested ones too).
fn place(item: &mut Item, position: Option<isize>) {
    match item {
        Item::Table(table) => {
            table.set_position(position);
            for (_, child) in table.iter_mut() {
                place(child, position);
            }
        }
        Item::ArrayOfTables(array) => {
            for table in array.iter_mut() {
                table.set_position(position);
                for (_, child) in table.iter_mut() {
                    place(child, position);
                }
            }
        }
        Item::None | Item::Value(_) => {}
    }
}

/// Read-modify-write of a whole document: `edit` changes the parsed file (or an empty one) and says whether it
/// changed anything. Checked, written through a symlink, and retried when the file changes underneath, as
/// [`write_changes`].
pub fn write_document(
    path: &Path,
    edit: &mut dyn FnMut(&mut DocumentMut) -> Result<bool, EditError>,
    validate: &dyn Fn(&str, &Path) -> Result<(), ConfigError>,
) -> Result<Option<RuleAdded>, EditError> {
    write_with(path, validate, &mut || {}, &mut |text| {
        let mut doc = document(text.unwrap_or(""), path)?;
        if !edit(&mut doc)? {
            return Ok(None);
        }
        let new = doc.to_string().trim_start_matches('\n').to_string();
        Ok((Some(new.as_str()) != text).then_some(new))
    })
}

fn write_key_with(
    path: &Path,
    changes: &[Change],
    validate: &dyn Fn(&str, &Path) -> Result<(), ConfigError>,
    before_commit: &mut dyn FnMut(),
) -> Result<Option<RuleAdded>, EditError> {
    write_with(path, validate, before_commit, &mut |text| edited(text, changes, path))
}

/// Turns a file's current text (`None`: it doesn't exist) into the new one (`None`: nothing to write).
type NewText<'a> = dyn FnMut(Option<&str>) -> Result<Option<String>, EditError> + 'a;

/// The retried read-modify-write.
fn write_with(
    path: &Path,
    validate: &dyn Fn(&str, &Path) -> Result<(), ConfigError>,
    before_commit: &mut dyn FnMut(),
    new: &mut NewText,
) -> Result<Option<RuleAdded>, EditError> {
    let target = link_target(path)?;
    let mut added = None;
    let mut attempt = || {
        let before = read(&target)?;
        let Some(new) = new(before.as_deref())? else {
            return Ok(true);
        };
        validate(&new, path)?;
        before_commit();
        // A hand edit since the read: do it again on the new text.
        if read(&target)? != before {
            return Ok(false);
        }
        let (rule, written) = match replace(path, &target, &new, Over::Exactly(before.as_deref())) {
            Ok(rule) => (rule, Ok(true)),
            Err(EditError::AfterRule { added, failed }) => (Some(added), Err(*failed)),
            Err(e) => (None, Err(e)),
        };
        added = added.take().or(rule);
        match written {
            Err(EditError::Busy { .. }) => Ok(false),
            written => written,
        }
    };
    let mut done = Ok(false);
    for _ in 0..5 {
        done = attempt();
        if !matches!(done, Ok(false)) {
            break;
        }
    }
    let failed = match done {
        Ok(true) => return Ok(added),
        Ok(false) => EditError::Busy {
            path: path.to_path_buf(),
        },
        Err(e) => e,
    };
    Err(failed.after(added))
}

impl EditError {
    /// Says too that `added` is there now.
    pub(super) fn after(self, added: Option<RuleAdded>) -> EditError {
        match added {
            Some(added) => EditError::AfterRule {
                added,
                failed: Box::new(self),
            },
            None => self,
        }
    }
}

/// The file a write replaces: a symlink's final target, so the link stays a link.
pub(super) fn link_target(path: &Path) -> Result<PathBuf, EditError> {
    match std::fs::canonicalize(path) {
        Ok(target) => Ok(target),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // A dangling link: write where it points.
            match std::fs::read_link(path) {
                Ok(target) if target.is_absolute() => Ok(target),
                Ok(target) => Ok(path.parent().unwrap_or(Path::new("/")).join(target)),
                Err(_) => Ok(path.to_path_buf()),
            }
        }
        Err(source) => Err(EditError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Replaces `target` atomically (a temporary file in its folder, then a rename), keeping its permissions. `path` is the
/// file's name in its level: a project's local settings are written only while Git can't pick them up and they're what
/// `over` says (else [`EditError::Busy`]), and the user is told of a rule that was added for that.
pub(super) fn replace(path: &Path, target: &Path, text: &str, over: Over<'_>) -> Result<Option<RuleAdded>, EditError> {
    let io = |path: &Path, source| EditError::Io {
        path: path.to_path_buf(),
        source,
    };
    if let Some(private) = private(path, target)? {
        let write = Write {
            content: text,
            root: None,
            over,
            new: NewMode::Umask,
        };
        return private.write(write).map_err(|e| {
            let (added, failed) = e.split();
            let failed = match failed {
                WriteFailed::Exposed(exposure) => EditError::Exposed(exposure),
                WriteFailed::Edited { path } => EditError::Busy { path },
                WriteFailed::Io(source) => io(target, source),
                failed @ WriteFailed::AfterRule { .. } => io(target, std::io::Error::other(failed.to_string())),
            };
            failed.after(added)
        });
    }
    let dir = target.parent().unwrap_or(Path::new("/"));
    std::fs::create_dir_all(dir).map_err(|e| io(dir, e))?;
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // Unique per write, so concurrent writers never share a temporary file.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temporary = dir.join(format!(".{name}.piton-{}-{n}", std::process::id()));
    std::fs::write(&temporary, text).map_err(|e| io(&temporary, e))?;
    if let Ok(meta) = std::fs::metadata(target) {
        let _ = std::fs::set_permissions(&temporary, meta.permissions());
    }
    std::fs::rename(&temporary, target).map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        io(target, e)
    })?;
    Ok(None)
}

/// The private file a project's settings file is: by its name, or because its local settings are a link to it. The global
/// files are no project's.
fn private(path: &Path, target: &Path) -> Result<Option<PrivateFile>, Exposure> {
    let Some(checkout) = path
        .parent()
        .filter(|folder| folder.ends_with(PITON_DIR))
        .and_then(Path::parent)
    else {
        return Ok(None);
    };
    let source = std::fs::canonicalize(checkout).unwrap_or_else(|_| checkout.to_path_buf());
    let project = For {
        source: &source,
        checkout: &source,
    };
    PrivateFile::of(project, path, &resolved(target)?)
}

pub(super) fn read(path: &Path) -> Result<Option<String>, EditError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(EditError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

pub(super) fn document(text: &str, path: &Path) -> Result<DocumentMut, EditError> {
    text.parse().map_err(|e: toml_edit::TomlError| EditError::Parse {
        path: path.to_path_buf(),
        reason: e.to_string(),
    })
}

pub(super) fn get<'a>(doc: &'a DocumentMut, key: &[&str]) -> Option<&'a Item> {
    let mut item = doc.as_item();
    for part in key {
        item = item.get(part)?;
    }
    (!item.is_none()).then_some(item)
}

/// How a table on the way to a key is written: a `[table]` (the document itself, a dotted key's too), or `{ … }` on its
/// key's line, where everything below it is written inline too.
#[derive(Clone, Copy)]
enum TableForm {
    Standard,
    Inline,
}

/// Why a key can't be set: something on its way isn't a table, or the value has no inline form.
struct NotATable;

/// Sets `key`, creating the tables on its way: `[tables]`, or inline ones inside an inline table.
pub(super) fn insert(doc: &mut DocumentMut, key: &[&str], value: Item, path: &Path) -> Result<(), EditError> {
    insert_in(doc.as_table_mut(), TableForm::Standard, key, value).map_err(|NotATable| EditError::NotATable {
        path: path.to_path_buf(),
        key: key.join("."),
    })
}

fn insert_in(table: &mut dyn TableLike, form: TableForm, key: &[&str], value: Item) -> Result<(), NotATable> {
    match key {
        [] => Ok(()),
        [last] => insert_value(table, form, last, value),
        [first, rest @ ..] => {
            if table.get(first).is_none_or(Item::is_none) {
                let new = match form {
                    TableForm::Standard => {
                        let mut new = Table::new();
                        new.set_implicit(true);
                        Item::Table(new)
                    }
                    TableForm::Inline => Item::Value(Value::InlineTable(InlineTable::new())),
                };
                table.insert(first, new);
            }
            match table.get_mut(first) {
                Some(Item::Table(inner)) => insert_in(inner, TableForm::Standard, rest, value),
                Some(Item::Value(Value::InlineTable(inner))) => {
                    let one_line = on_one_line(inner);
                    let keys = inner.len();
                    insert_in(inner, TableForm::Inline, rest, value)?;
                    if one_line && inner.len() != keys {
                        inner.fmt();
                    }
                    Ok(())
                }
                Some(Item::None | Item::Value(_) | Item::ArrayOfTables(_)) | None => Err(NotATable),
            }
        }
    }
}

/// Whether an inline table is on one line, so its spacing can be redone when its keys change; one written over several
/// lines keeps its lines and comments.
fn on_one_line(table: &InlineTable) -> bool {
    !table.to_string().contains('\n')
}

fn insert_value(table: &mut dyn TableLike, form: TableForm, last: &str, value: Item) -> Result<(), NotATable> {
    let value = match form {
        TableForm::Standard => value,
        TableForm::Inline => {
            let mut value = value.into_value().map_err(|_| NotATable)?;
            value.decor_mut().clear();
            Item::Value(value)
        }
    };
    match (table.get_mut(last), value) {
        // Keep the comment and spacing around an existing value.
        (Some(Item::Value(existing)), Item::Value(mut value)) => {
            match form {
                TableForm::Standard => layout::replacing(&mut value, existing),
                // On one line, an array stays there with the table it's in; one over several lines keeps its layout.
                TableForm::Inline => {
                    if existing.to_string().contains('\n') {
                        layout::replacing(&mut value, existing);
                    }
                }
            }
            let decor = existing.decor().clone();
            *existing = value;
            *existing.decor_mut() = decor;
        }
        // A replaced table keeps its place in the file and the comment above it.
        (Some(Item::Table(existing)), Item::Table(value)) => {
            let position = existing.position();
            let decor = existing.decor().clone();
            let mut value = Item::Table(value);
            place(&mut value, position);
            layout::item(&mut value);
            if let Item::Table(value) = value {
                *existing = value;
                *existing.decor_mut() = decor;
            }
        }
        (_, mut value) => {
            match form {
                TableForm::Standard => layout::item(&mut value),
                // An array inside an inline table stays inline.
                TableForm::Inline => {}
            }
            table.insert(last, value);
        }
    }
    Ok(())
}

/// Removes `key`, and the tables it leaves empty, inline ones too. Whether anything was removed.
pub(super) fn remove(doc: &mut DocumentMut, key: &[&str]) -> bool {
    fn remove_in(table: &mut dyn TableLike, key: &[&str]) -> bool {
        match key {
            [] => false,
            [last] => table.remove(last).is_some(),
            [first, rest @ ..] => {
                let (removed, empty) = match table.get_mut(first) {
                    Some(Item::Table(inner)) => (remove_in(inner, rest), inner.is_empty()),
                    Some(Item::Value(Value::InlineTable(inner))) => {
                        let one_line = on_one_line(inner);
                        let keys = inner.len();
                        let removed = remove_in(inner, rest);
                        if one_line && inner.len() != keys {
                            inner.fmt();
                        }
                        (removed, inner.is_empty())
                    }
                    Some(Item::None | Item::Value(_) | Item::ArrayOfTables(_)) | None => return false,
                };
                if removed && empty {
                    table.remove(first);
                }
                removed
            }
        }
    }
    remove_in(doc.as_table_mut(), key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::model::paths::Scope;

    /// A pair of files. The editor takes any TOML, so its samples have top-level keys too, which no schema has.
    fn host_pair(dir: &Path) -> FilePair {
        FilePair::of(dir, Scope::Host)
    }

    fn local(files: &FilePair) -> &Path {
        files.local.as_deref().unwrap()
    }

    fn ok(_: &str, _: &Path, _: Sharing) -> Result<(), ConfigError> {
        Ok(())
    }

    fn strings(values: &[&str]) -> Item {
        Item::Value(Value::Array(values.iter().copied().collect()))
    }

    /// A JSON object becomes a `[table]` a person would write; setting it again replaces the table, keeping what's
    /// around it.
    #[test]
    fn writes_a_table_from_json() {
        let path = Path::new("config.toml");
        let value = serde_json::json!({"provider": "github", "repository": {"owner": "o", "repo": "r"}});
        let item = item_from_json(&["forge"], &value, path).unwrap();
        let text = "# mine\n[workflows.branches]\nformat = \"tracker\"\n";
        let set = |item| {
            [Change {
                key: &["forge"],
                value: Some(item),
            }]
        };
        let new = edited(Some(text), &set(&item), path).unwrap().unwrap();
        assert_eq!(
            new,
            "# mine\n[workflows.branches]\nformat = \"tracker\"\n\n[forge]\nprovider = \"github\"\n\n[forge.repository]\nowner = \"o\"\nrepo = \"r\"\n"
        );
        let again = item_from_json(&["forge"], &serde_json::json!({"provider": "github"}), path).unwrap();
        let replaced = edited(Some(&new), &set(&again), path).unwrap().unwrap();
        assert_eq!(
            replaced,
            "# mine\n[workflows.branches]\nformat = \"tracker\"\n\n[forge]\nprovider = \"github\"\n"
        );
        assert_eq!(edited(Some(&replaced), &set(&again), path).unwrap(), None);
        assert!(item_from_json(&["x"], &serde_json::Value::Null, path).is_err());

        // Several changes in one edit: a key removed, two set.
        let format = item_from_json(
            &["workflows", "branches", "format"],
            &serde_json::json!("identifier-title"),
            path,
        )
        .unwrap();
        let many = edited(
            Some(&replaced),
            &[
                Change {
                    key: &["forge"],
                    value: None,
                },
                Change {
                    key: &["workflows", "branches", "format"],
                    value: Some(&format),
                },
                Change {
                    key: &["workflows", "tracker"],
                    value: Some(&again),
                },
            ],
            path,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            many,
            "# mine\n[workflows.branches]\nformat = \"identifier-title\"\n\n[workflows.tracker]\nprovider = \"github\"\n"
        );
    }

    #[test]
    fn keeps_comments_order_and_formatting() {
        let dir = tempfile::tempdir().unwrap();
        let files = host_pair(dir.path());
        std::fs::write(
            &files.shared,
            "# my settings\n# where I work\nitems = [\"~/a\"]   # trailing\nswitch = true\n\n[table]\nkey = \"8s\"\n",
        )
        .unwrap();
        files
            .set(&["items"], Some(strings(&["~/b"])), Placement::Current, &ok)
            .unwrap();
        files
            .set(&["others"], Some(strings(&["~/c"])), Placement::Current, &ok)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&files.shared).unwrap(),
            "# my settings\n# where I work\nitems = [\"~/b\"]   # trailing\nswitch = true\nothers = [\"~/c\"]\n\n[table]\nkey = \"8s\"\n"
        );
        // Back to the default: the key goes, the rest stays.
        files.set(&["others"], None, Placement::Current, &ok).unwrap();
        files.set(&["table", "key"], None, Placement::Current, &ok).unwrap();
        assert_eq!(
            std::fs::read_to_string(&files.shared).unwrap(),
            "# my settings\n# where I work\nitems = [\"~/b\"]   # trailing\nswitch = true\n"
        );
    }

    #[test]
    fn writes_through_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let dotfiles = dir.path().join("dotfiles");
        let global = dir.path().join("global");
        std::fs::create_dir_all(&dotfiles).unwrap();
        std::fs::create_dir_all(&global).unwrap();
        std::fs::write(dotfiles.join("config.host.toml"), "items = []\n").unwrap();
        std::os::unix::fs::symlink(dotfiles.join("config.host.toml"), global.join("config.host.toml")).unwrap();
        let files = host_pair(&global);
        files
            .set(&["items"], Some(strings(&["~/p"])), Placement::Current, &ok)
            .unwrap();
        assert!(
            global
                .join("config.host.toml")
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            std::fs::read_to_string(dotfiles.join("config.host.toml")).unwrap(),
            "items = [\"~/p\"]\n"
        );
    }

    #[test]
    fn a_hand_edit_during_a_write_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let files = host_pair(dir.path());
        std::fs::write(&files.shared, "items = []\n").unwrap();
        let mut edited = false;
        let shared = files.shared.clone();
        let off = Item::Value(Value::from(false));
        write_key_with(
            &files.shared,
            &[Change {
                key: &["switch"],
                value: Some(&off),
            }],
            &|_, _| Ok(()),
            &mut || {
                if !edited {
                    edited = true;
                    std::fs::write(&shared, "items = [\"~/hand\"]\n").unwrap();
                }
            },
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&files.shared).unwrap(),
            "items = [\"~/hand\"]\nswitch = false\n"
        );
    }

    #[test]
    fn an_invalid_result_or_file_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let files = host_pair(dir.path());
        std::fs::write(&files.shared, "items = []\n").unwrap();
        let refuse = |_: &str, path: &Path, _: Sharing| Err(ConfigError::invalid(path, "no"));
        assert!(matches!(
            files.set(&["x"], Some(Item::Value(Value::from(1))), Placement::Current, &refuse),
            Err(EditError::Invalid(_))
        ));
        assert_eq!(std::fs::read_to_string(&files.shared).unwrap(), "items = []\n");

        std::fs::write(&files.shared, "[host\n").unwrap();
        assert!(matches!(
            files.set(&["items"], Some(strings(&[])), Placement::Current, &ok),
            Err(EditError::Parse { .. })
        ));
        assert_eq!(std::fs::read_to_string(&files.shared).unwrap(), "[host\n");
    }

    /// A key inside an inline table is set, added, and removed beside its siblings, which stay inline; an emptied one
    /// goes. One written over several lines keeps its lines and comments.
    #[test]
    fn keys_inside_inline_tables() {
        let path = Path::new("config.toml");
        let change = |text: &str, key: &[&str], value: Option<serde_json::Value>| {
            let item = value.map(|value| item_from_json(key, &value, path).unwrap());
            let new = edited(
                Some(text),
                &[Change {
                    key,
                    value: item.as_ref(),
                }],
                path,
            )
            .unwrap()
            .unwrap();
            toml::from_str::<toml::Table>(&new).unwrap();
            new
        };
        let mode = ["chats", "assistant", "memory", "write_mode"];
        let budget = ["chats", "assistant", "memory", "budget"];
        let text =
            "[chats.assistant]\nmemory = { budget = 1500, write_mode = \"manual\" }   # mine\ntimestamps = true\n";
        assert_eq!(
            change(text, &mode, Some(serde_json::json!("always-ask"))),
            "[chats.assistant]\nmemory = { budget = 1500, write_mode = \"always-ask\" }   # mine\ntimestamps = true\n"
        );
        let one = change(text, &mode, None);
        assert_eq!(
            one,
            "[chats.assistant]\nmemory = { budget = 1500 }   # mine\ntimestamps = true\n"
        );
        assert_eq!(
            change(&one, &mode, Some(serde_json::json!("manual"))),
            text,
            "added after its siblings"
        );
        assert_eq!(change(&one, &budget, None), "[chats.assistant]\ntimestamps = true\n");
        // The tables between are inline too.
        assert_eq!(
            change(
                "chats = { assistant = { timestamps = true } }\n",
                &mode,
                Some(serde_json::json!("manual"))
            ),
            "chats = { assistant = { timestamps = true, memory = { write_mode = \"manual\" } } }\n"
        );
        let lines =
            "[chats.assistant]\nmemory = {\n  # how much\n  budget = 1500,\n  write_mode = \"manual\", # why\n}\n";
        assert_eq!(
            change(lines, &budget, Some(serde_json::json!(2000))),
            lines.replace("1500", "2000")
        );
        let kept = change(lines, &mode, None);
        assert!(kept.contains("  # how much\n  budget = 1500"), "{kept}");
        // A list in a one-line table stays on its line.
        assert_eq!(
            change(
                "sandbox = { presets = [\"rust\"], profile = \"strict\" }\n",
                &["sandbox", "presets"],
                Some(serde_json::json!(["rust", "swift"]))
            ),
            "sandbox = { presets = [\"rust\", \"swift\"], profile = \"strict\" }\n"
        );
        // A value on the way that isn't a table is still refused.
        let item = Item::Value(Value::from(1));
        assert!(matches!(
            edited(
                Some("chats = 1\n"),
                &[Change {
                    key: &budget,
                    value: Some(&item)
                }],
                path
            ),
            Err(EditError::NotATable { .. })
        ));
    }

    /// A key inside an inline table moves between the files, leaving its siblings where they are.
    #[test]
    fn moves_a_key_inside_an_inline_table() {
        let dir = tempfile::tempdir().unwrap();
        let files = host_pair(dir.path());
        let text = |path: &Path| std::fs::read_to_string(path).unwrap();
        std::fs::write(&files.shared, "table = { other = \"5s\", key = \"8s\" }\n").unwrap();
        let key = ["table", "key"];
        let value = || Some(Item::Value(Value::from("8s")));
        files.set(&key, value(), Placement::Move(Sharing::Local), &ok).unwrap();
        assert_eq!(text(&files.shared), "table = { other = \"5s\" }\n");
        assert_eq!(files.placement(&key).unwrap(), Some(Sharing::Local));
        files.set(&key, value(), Placement::Move(Sharing::Shared), &ok).unwrap();
        assert_eq!(text(&files.shared), "table = { other = \"5s\", key = \"8s\" }\n");
        assert_eq!(text(local(&files)), "");
        assert_eq!(files.placement(&key).unwrap(), Some(Sharing::Shared));
    }

    /// A move whose second write fails leaves both files as they were.
    #[test]
    fn a_failed_move_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let files = host_pair(dir.path());
        std::fs::write(&files.shared, "switch = true\n").unwrap();
        std::fs::write(local(&files), "items = [\"~/here\"]\n").unwrap();
        // Removing the key from the local file is refused (validation of the local file's new text).
        let local_path = local(&files).to_path_buf();
        let refuse_local = move |_: &str, path: &Path, _: Sharing| {
            if path == local_path {
                Err(ConfigError::invalid(path, "no"))
            } else {
                Ok(())
            }
        };
        assert!(
            files
                .set(
                    &["items"],
                    Some(strings(&["~/all"])),
                    Placement::Move(Sharing::Shared),
                    &refuse_local
                )
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&files.shared).unwrap(), "switch = true\n");
        assert_eq!(
            std::fs::read_to_string(local(&files)).unwrap(),
            "items = [\"~/here\"]\n"
        );
    }

    #[test]
    fn local_moves_a_key_between_the_files() {
        let dir = tempfile::tempdir().unwrap();
        let files = host_pair(dir.path());
        std::fs::write(&files.shared, "items = [\"~/a\"]\nswitch = true\n").unwrap();
        let items = ["items"];
        assert_eq!(files.placement(&items).unwrap(), Some(Sharing::Shared));

        files
            .set(&items, Some(strings(&["~/here"])), Placement::Move(Sharing::Local), &ok)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(local(&files)).unwrap(),
            "items = [\"~/here\"]\n"
        );
        assert_eq!(std::fs::read_to_string(&files.shared).unwrap(), "switch = true\n");
        assert_eq!(files.placement(&items).unwrap(), Some(Sharing::Local));
        // A later write without a placement stays where the key is.
        files
            .set(&items, Some(strings(&["~/there"])), Placement::Current, &ok)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(local(&files)).unwrap(),
            "items = [\"~/there\"]\n"
        );

        files
            .set(&items, Some(strings(&["~/all"])), Placement::Move(Sharing::Shared), &ok)
            .unwrap();
        assert_eq!(std::fs::read_to_string(local(&files)).unwrap(), "");
        assert_eq!(
            std::fs::read_to_string(&files.shared).unwrap(),
            "switch = true\nitems = [\"~/all\"]\n"
        );
    }
}
