//! Editing `[[keyboard.shortcuts]]` in `config.client.toml` the way a person would. The apps' Settings sends one batch
//! of block edits: each changes bindings in the block it writes for one context and device (the last block with exactly
//! that context and device, or a new one at the end), or in a block it names by index (a binding the user wrote,
//! edited where it is). Every edit applies to one parsed document, written once: a batch lands whole or not at all.
//! Every other block, comment, and key stays as written. A removed binding takes the comment on it (above it, or after it
//! before a comma). A block whose last binding a batch removes goes too, unless it has a comment of its own. A block's
//! `bindings` may be an inline table or a sub-table (`[keyboard.shortcuts.bindings]`). An inline table Settings writes
//! to is laid out one binding per line (TOML 1.1), keeping the comments already between its lines:
//!
//! ```toml
//! bindings = {
//!     j = "app.select_next_session",
//! }
//! ```
//!
//! Keys are matched by their parsed sequence, so `"command+shift+k"` and `"shift+command+k"` are the same key. A change
//! sets a key's whole value (an action, `false`, or a table of row kinds, which the apps work out), written as given; a
//! table of row kinds is written inline on the key's line (`return = { project = "project_picker.choose_project" }`).

use std::path::Path;

use toml_edit::{ArrayOfTables, DocumentMut, InlineTable, Item, RawString, Table, Value};

use super::edit::{EditError, write_document};
use crate::config::model::{
    keyboard::{Binding, BlockDevice, ContextName, KeyAction, KeySequence},
    paths::{Paths, Scope},
};

/// One binding change: set a sequence to a binding, or remove it from the block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingChange {
    pub sequence: KeySequence,
    pub value: BindingEdit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindingEdit {
    Set(Binding),
    Remove,
}

/// Which block an edit goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockTarget {
    /// The last block with exactly that context and device, or a new one at the end.
    Last,
    /// The block at this index in `[[keyboard.shortcuts]]`, as the app read the file; it must still have exactly that
    /// context and device.
    At(usize),
}

/// One block's changes in a batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockEdit {
    pub context: Vec<ContextName>,
    pub device: Option<BlockDevice>,
    pub target: BlockTarget,
    pub changes: Vec<BindingChange>,
}

/// Applies every edit, in order, to the client file in one write, checked as every reader will read it.
pub fn edit_keymap(paths: &Paths, edits: &[BlockEdit]) -> Result<(), EditError> {
    let path = paths.global_files(Scope::Client).shared;
    write_document(
        &path,
        &mut |doc: &mut DocumentMut| {
            let mut changed = Vec::new();
            for edit in edits {
                changed.extend(apply(doc, edit, &path)?);
            }
            // After every edit: they name blocks by their index in the file the app read.
            remove_emptied(doc, &changed);
            Ok(!changed.is_empty())
        },
        &|text, path| super::file::WriteLevel::Client.validate_text(text, path),
    )
    .map(drop)
}

/// Removes the blocks at `indices` that have no binding left and no comment, and `keyboard` when nothing else is in it.
fn remove_emptied(doc: &mut DocumentMut, indices: &[usize]) {
    let Some(keyboard) = doc.get_mut("keyboard").and_then(Item::as_table_mut) else {
        return;
    };
    let Some(blocks) = keyboard.get_mut("shortcuts").and_then(Item::as_array_of_tables_mut) else {
        return;
    };
    for index in (0..blocks.len()).rev().filter(|index| indices.contains(index)) {
        if !blocks.get(index).is_some_and(is_empty_without_comments) {
            continue;
        }
        // The block after it takes its gap, so a file never starts with the blank line that was between them.
        let gap = blocks.get(index).and_then(|block| block.decor().prefix().cloned());
        blocks.remove(index);
        if let (Some(gap), Some(next)) = (gap, blocks.get_mut(index))
            && raw_text(next.decor().prefix()).trim().is_empty()
        {
            next.decor_mut().set_prefix(gap);
        }
    }
    if blocks.is_empty() {
        keyboard.remove("shortcuts");
        if keyboard.is_empty() && keyboard.is_implicit() {
            doc.remove("keyboard");
        }
    }
}

/// Whether a block binds nothing and has no comment left (one on a removed binding went with it). Its context and device never have a `#`, so any is a comment's.
fn is_empty_without_comments(block: &Table) -> bool {
    let bindings = block.get("bindings");
    let empty = bindings.is_none_or(|item| item.as_table_like().is_some_and(|bindings| bindings.is_empty()));
    // What's around a table's header isn't in its own text: the block's, and a `bindings` sub-table's.
    let headers = [Some(block), bindings.and_then(Item::as_table)];
    let around = headers.into_iter().flatten().flat_map(|table| {
        let decor = table.decor();
        [raw_text(decor.prefix()), raw_text(decor.suffix())]
    });
    empty && !around.chain([block.to_string()]).any(|text| text.contains('#'))
}

/// One block edit on a parsed document; the index of the block it changed, if any.
fn apply(doc: &mut DocumentMut, edit: &BlockEdit, path: &Path) -> Result<Option<usize>, EditError> {
    let BlockEdit {
        context,
        device,
        target,
        changes,
    } = edit;
    let (context, device) = (context.as_slice(), *device);
    let not_a_table = || EditError::NotATable {
        path: path.to_path_buf(),
        key: "keyboard.shortcuts".into(),
    };
    let keyboard = doc
        .as_table_mut()
        .entry("keyboard")
        .or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_mut()
        .ok_or_else(not_a_table)?;
    let blocks = keyboard
        .entry("shortcuts")
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()))
        .as_array_of_tables_mut()
        .ok_or_else(not_a_table)?;
    let existing = match target {
        BlockTarget::Last => blocks
            .iter()
            .enumerate()
            .filter(|(_, block)| targets(block, context, device))
            .map(|(index, _)| index)
            .last(),
        BlockTarget::At(index) => match blocks.get(*index) {
            Some(block) if targets(block, context, device) => Some(*index),
            Some(_) | None => {
                return Err(EditError::KeymapBlockChanged {
                    path: path.to_path_buf(),
                    index: *index,
                });
            }
        },
    };
    let index = match existing {
        Some(index) => index,
        None => {
            // Nothing to remove from a block that doesn't exist.
            if changes.iter().all(|change| change.value == BindingEdit::Remove) {
                return Ok(None);
            }
            blocks.push(new_block(context, device));
            blocks.len() - 1
        }
    };
    let block = blocks.get_mut(index).ok_or_else(not_a_table)?;
    let mut changed = false;
    for change in changes {
        changed |= set(block, change, path)?;
    }
    Ok(changed.then_some(index))
}

/// Whether `block` has exactly this context and device.
fn targets(block: &Table, context: &[ContextName], device: Option<BlockDevice>) -> bool {
    let block_context: Vec<&str> = match block.get("context") {
        None => Vec::new(),
        Some(item) => match item.as_array() {
            Some(array) => array.iter().filter_map(Value::as_str).collect(),
            None => return false,
        },
    };
    let block_device = block.get("device").and_then(Item::as_str);
    block_context == context.iter().map(|c| c.as_str()).collect::<Vec<_>>() && block_device == device.map(device_name)
}

fn device_name(device: BlockDevice) -> &'static str {
    match device {
        BlockDevice::Mac => "mac",
        BlockDevice::Mobile => "mobile",
        BlockDevice::Iphone => "iphone",
        BlockDevice::Ipad => "ipad",
    }
}

fn new_block(context: &[ContextName], device: Option<BlockDevice>) -> Table {
    let mut block = Table::new();
    if !context.is_empty() {
        let array: toml_edit::Array = context.iter().map(|c| c.as_str()).collect();
        block.insert("context", toml_edit::value(array));
    }
    if let Some(device) = device {
        block.insert("device", toml_edit::value(device_name(device)));
    }
    block.insert("bindings", toml_edit::value(InlineTable::new()));
    block.decor_mut().set_prefix("\n");
    block
}

/// Sets or removes one key in the block's bindings; whether it changed anything.
fn set(block: &mut Table, change: &BindingChange, path: &Path) -> Result<bool, EditError> {
    let not_a_table = || EditError::NotATable {
        path: path.to_path_buf(),
        key: "keyboard.shortcuts.bindings".into(),
    };
    let wanted = change.sequence.to_string();
    let value = match &change.value {
        BindingEdit::Set(binding) => Some(binding_value(binding)),
        BindingEdit::Remove => None,
    };
    if !block.contains_key("bindings") {
        if value.is_none() {
            return Ok(false);
        }
        block.insert("bindings", toml_edit::value(InlineTable::new()));
    }
    let bindings = block.get_mut("bindings").ok_or_else(not_a_table)?;
    // The key as the file spells it, when it's there in another form.
    let same = |key: &str| key.parse::<KeySequence>().is_ok_and(|s| s.to_string() == wanted);
    match bindings {
        Item::Value(Value::InlineTable(table)) => {
            let existing = table.iter().map(|(k, _)| k.to_string()).find(|k| same(k));
            let changed = match (existing, value) {
                (Some(key), Some(value)) => {
                    let unchanged = table.get(&key).is_some_and(|old| same_value(old, &value));
                    let decor = table.get(&key).map(|old| old.decor().clone());
                    let slot = table.get_mut(&key).ok_or_else(not_a_table)?;
                    *slot = value;
                    if let Some(decor) = decor {
                        *slot.decor_mut() = decor;
                    }
                    !unchanged
                }
                (None, Some(value)) => {
                    table.insert(&wanted, value);
                    true
                }
                (Some(key), None) => table.remove(&key).is_some(),
                (None, None) => false,
            };
            if changed {
                one_binding_per_line(table);
            }
            Ok(changed)
        }
        Item::Table(table) => {
            let existing = table.iter().map(|(k, _)| k.to_string()).find(|k| same(k));
            Ok(match (existing, value) {
                (Some(key), Some(value)) => {
                    let unchanged = table
                        .get(&key)
                        .and_then(Item::as_value)
                        .is_some_and(|old| same_value(old, &value));
                    let slot = table
                        .get_mut(&key)
                        .and_then(Item::as_value_mut)
                        .ok_or_else(not_a_table)?;
                    let decor = slot.decor().clone();
                    *slot = value;
                    *slot.decor_mut() = decor;
                    !unchanged
                }
                (None, Some(value)) => {
                    table.insert(&wanted, Item::Value(value));
                    true
                }
                (Some(key), None) => table.remove(&key).is_some(),
                (None, None) => false,
            })
        }
        Item::None | Item::Value(_) | Item::ArrayOfTables(_) => Err(not_a_table()),
    }
}

/// Lays out an inline bindings table one binding per line, each followed by a comma, and `}` on its own line; an
/// empty one is `{}`, or keeps only its comments. What a binding already on its own line has above it, and every comment, stay as written.
fn one_binding_per_line(table: &mut InlineTable) {
    if table.is_empty() {
        table.set_trailing_comma(false);
        if !raw_text(Some(table.trailing())).contains('#') {
            table.set_trailing("");
        }
        return;
    }
    // A comment after a value, before its comma (the last binding's, when the table had no trailing comma), moves
    // after the comma: to the start of the next binding's line gap, or before `}`.
    let mut carried = String::new();
    for (mut key, value) in table.iter_mut() {
        let gap = raw_text(key.leaf_decor().prefix());
        let gap = if gap.contains('\n') {
            gap
        } else {
            format!("\n{BINDING_INDENT}")
        };
        key.leaf_decor_mut().set_prefix(format!("{carried}{gap}"));
        key.leaf_decor_mut().set_suffix(" ");
        value.decor_mut().set_prefix(" ");
        carried = raw_text(value.decor().suffix()).trim_end().to_owned();
        value.decor_mut().set_suffix("");
    }
    let closing = raw_text(Some(table.trailing()));
    let closing = if closing.contains('\n') {
        closing
    } else {
        "\n".to_owned()
    };
    table.set_trailing(format!("{carried}{closing}"));
    table.set_trailing_comma(true);
}

/// The text of a parsed or set gap; empty when there is none.
fn raw_text(raw: Option<&RawString>) -> String {
    raw.and_then(RawString::as_str).unwrap_or("").to_owned()
}

const BINDING_INDENT: &str = "    ";

fn key_action_value(action: &KeyAction) -> Value {
    match action {
        KeyAction::Action(action) => Value::from(action.to_string()),
        KeyAction::Off => Value::from(false),
    }
}

/// A binding as TOML: a name, `false`, or a one-line table of row kinds.
fn binding_value(binding: &Binding) -> Value {
    match binding {
        Binding::Every(action) => key_action_value(action),
        Binding::PerKind(kinds) => {
            let mut table = InlineTable::new();
            for (kind, action) in kinds {
                table.insert(kind.as_str(), key_action_value(action));
            }
            table.fmt();
            Value::InlineTable(table)
        }
    }
}

fn same_value(old: &Value, new: &Value) -> bool {
    match (old, new) {
        (Value::String(a), Value::String(b)) => a.value() == b.value(),
        (Value::Boolean(a), Value::Boolean(b)) => a.value() == b.value(),
        (Value::InlineTable(a), Value::InlineTable(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|((ka, va), (kb, vb))| ka == kb && same_value(va, vb))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::model::client::ClientFile;

    fn paths(dir: &Path) -> Paths {
        Paths {
            home: dir.to_path_buf(),
            global: dir.join("piton"),
        }
    }

    fn change(sequence: &str, value: BindingEdit) -> BindingChange {
        BindingChange {
            sequence: sequence.parse().unwrap(),
            value,
        }
    }

    fn action(name: &str) -> BindingEdit {
        BindingEdit::Set(Binding::Every(KeyAction::Action(
            crate::config::model::keyboard::ActionName::parse(name).unwrap(),
        )))
    }

    const OFF: BindingEdit = BindingEdit::Set(Binding::Every(KeyAction::Off));

    /// One block edit alone.
    fn edit(
        paths: &Paths,
        context: &[ContextName],
        device: Option<BlockDevice>,
        target: BlockTarget,
        changes: &[BindingChange],
    ) -> Result<(), EditError> {
        edit_keymap(
            paths,
            &[BlockEdit {
                context: context.to_vec(),
                device,
                target,
                changes: changes.to_vec(),
            }],
        )
    }

    fn kinds(pairs: &[(&str, &str)]) -> BindingEdit {
        use crate::config::model::keyboard::{ActionName, RowKind};
        BindingEdit::Set(Binding::PerKind(
            pairs
                .iter()
                .map(|(kind, name)| {
                    (
                        RowKind::parse(kind).unwrap(),
                        KeyAction::Action(ActionName::parse(name).unwrap()),
                    )
                })
                .collect(),
        ))
    }

    #[test]
    fn a_key_is_set_to_a_table_of_row_kinds_and_back() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        write(
            &paths,
            "[[keyboard.shortcuts]]\ncontext = [\"picker\", \"project_picker\"]\nbindings = { \"command+c\" = \"project_picker.copy_absolute_path\" }\n",
        );
        let projects = vec![
            ContextName::parse("picker").unwrap(),
            ContextName::parse("project_picker").unwrap(),
        ];
        // Settings worked out the new value: copy_absolute_path keeps projects, folders get toggle_folder.
        edit(
            &paths,
            &projects,
            None,
            BlockTarget::Last,
            &[change(
                "command+c",
                kinds(&[
                    ("project", "project_picker.copy_absolute_path"),
                    ("folder", "project_picker.toggle_folder"),
                ]),
            )],
        )
        .unwrap();
        assert_eq!(
            file(&paths),
            "[[keyboard.shortcuts]]\ncontext = [\"picker\", \"project_picker\"]\nbindings = {\n\
             \x20   \"command+c\" = { project = \"project_picker.copy_absolute_path\", folder = \"project_picker.toggle_folder\" },\n\
             }\n"
        );
        // And back to a plain name.
        edit(
            &paths,
            &projects,
            None,
            BlockTarget::Last,
            &[change("command+c", action("project_picker.copy_absolute_path"))],
        )
        .unwrap();
        assert!(
            file(&paths).contains("\"command+c\" = \"project_picker.copy_absolute_path\","),
            "{}",
            file(&paths)
        );
        let parsed: ClientFile = toml::from_str(&file(&paths)).unwrap();
        assert_eq!(parsed.keyboard.shortcuts[0].bindings.len(), 1);
    }

    #[test]
    fn a_table_of_row_kinds_is_refused_where_rows_have_none() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        write(&paths, "");
        let refused = edit(
            &paths,
            &list(),
            None,
            BlockTarget::Last,
            &[change(
                "return",
                kinds(&[("project", "project_picker.copy_absolute_path")]),
            )],
        );
        assert!(refused.is_err(), "{refused:?}");
    }

    fn list() -> Vec<ContextName> {
        vec![ContextName::parse("session_list").unwrap()]
    }

    fn file(paths: &Paths) -> String {
        std::fs::read_to_string(paths.global.join("config.client.toml")).unwrap()
    }

    fn write(paths: &Paths, text: &str) {
        std::fs::create_dir_all(&paths.global).unwrap();
        std::fs::write(paths.global.join("config.client.toml"), text).unwrap();
    }

    #[test]
    fn a_new_block_is_appended_and_parses() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        write(&paths, "# fonts\n[appearance]\ntheme = \"neon\"\n");
        edit(
            &paths,
            &list(),
            Some(BlockDevice::Mac),
            BlockTarget::Last,
            &[
                change("j", action("app.select_next_session")),
                change("Command+Shift+K", OFF),
            ],
        )
        .unwrap();
        let text = file(&paths);
        assert!(text.starts_with("# fonts\n[appearance]\ntheme = \"neon\"\n"), "{text}");
        assert!(text.contains("context = [\"session_list\"]"), "{text}");
        assert!(text.contains("device = \"mac\""), "{text}");
        assert!(text.contains("\"shift+command+k\" = false"), "{text}");
        let parsed: ClientFile = toml::from_str(&text).unwrap();
        assert_eq!(parsed.keyboard.shortcuts.len(), 1);
        assert_eq!(parsed.keyboard.shortcuts[0].bindings.len(), 2);
    }

    #[test]
    fn the_last_matching_block_is_edited_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let before = "\
# mine
[[keyboard.shortcuts]]
context = [\"session_list\"]
bindings = { j = \"app.select_next_session\" }   # vim

[[keyboard.shortcuts]]
context = [\"session_list\"]
device = \"mac\"
bindings = { x = \"app.stop_session\" }

[[keyboard.shortcuts]]
context = [\"session_list\"]
[keyboard.shortcuts.bindings]
# down the list
\"command+shift+j\" = \"app.select_next_session\"
";
        write(&paths, before);
        edit(
            &paths,
            &list(),
            None,
            BlockTarget::Last,
            &[
                // The same key in another spelling replaces the value, keeping its comment.
                change("shift+command+j", action("app.select_previous_session")),
                change("k", action("app.select_previous_session")),
            ],
        )
        .unwrap();
        let text = file(&paths);
        // The first block and the Mac's are untouched.
        assert!(
            text.contains("bindings = { j = \"app.select_next_session\" }   # vim"),
            "{text}"
        );
        assert!(text.contains("bindings = { x = \"app.stop_session\" }"), "{text}");
        // The last plain block got both changes, in its sub-table.
        assert!(
            text.contains("# down the list\n\"command+shift+j\" = \"app.select_previous_session\""),
            "{text}"
        );
        assert!(text.contains("k = \"app.select_previous_session\""), "{text}");
        // Removing a key leaves the rest.
        edit(
            &paths,
            &list(),
            None,
            BlockTarget::Last,
            &[change("k", BindingEdit::Remove)],
        )
        .unwrap();
        let text = file(&paths);
        assert!(!text.contains("k = "), "{text}");
        assert!(text.contains("\"command+shift+j\""), "{text}");
        // A block named by index is edited where it is, even with a later matching one.
        edit(
            &paths,
            &list(),
            None,
            BlockTarget::At(0),
            &[change("j", BindingEdit::Remove)],
        )
        .unwrap();
        let parsed: ClientFile = toml::from_str(&file(&paths)).unwrap();
        assert_eq!(parsed.keyboard.shortcuts.len(), 3);
        assert!(parsed.keyboard.shortcuts[0].bindings.is_empty());
        assert_eq!(parsed.keyboard.shortcuts[2].bindings.len(), 1);
    }

    #[test]
    fn a_block_named_by_index_must_still_be_that_block() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let before = "[[keyboard.shortcuts]]\ncontext = [\"session_list\"]\ndevice = \"mac\"\nbindings = { x = \"app.stop_session\" }\n";
        write(&paths, before);
        // Another device, and an index past the end.
        for (device, index) in [(None, 0), (Some(BlockDevice::Mac), 1)] {
            let refused = edit(
                &paths,
                &list(),
                device,
                BlockTarget::At(index),
                &[change("x", BindingEdit::Remove)],
            );
            assert!(
                matches!(refused, Err(EditError::KeymapBlockChanged { index: i, .. }) if i == index),
                "{refused:?}"
            );
        }
        assert_eq!(file(&paths), before);
    }

    #[test]
    fn a_batch_is_written_whole_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let before = "[[keyboard.shortcuts]]\ncontext = [\"session_list\"]\nbindings = { x = \"app.stop_session\" }\n";
        write(&paths, before);
        let block = |target, device, changes: Vec<BindingChange>| BlockEdit {
            context: list(),
            device,
            target,
            changes,
        };
        // Two blocks in one write: the user's edited in place, the Mac's appended.
        edit_keymap(
            &paths,
            &[
                block(BlockTarget::At(0), None, vec![change("x", BindingEdit::Remove)]),
                block(
                    BlockTarget::Last,
                    Some(BlockDevice::Mac),
                    vec![change("x", action("app.rename_session"))],
                ),
            ],
        )
        .unwrap();
        let parsed: ClientFile = toml::from_str(&file(&paths)).unwrap();
        assert_eq!(parsed.keyboard.shortcuts.len(), 1, "the user's had nothing else");
        assert_eq!(parsed.keyboard.shortcuts[0].device, Some(BlockDevice::Mac));
        // A later edit that fails leaves the earlier ones unwritten.
        let now = file(&paths);
        let refused = edit_keymap(
            &paths,
            &[
                block(BlockTarget::At(0), Some(BlockDevice::Mac), vec![change("y", OFF)]),
                block(BlockTarget::At(7), None, vec![change("z", OFF)]),
            ],
        );
        assert!(refused.is_err());
        assert_eq!(file(&paths), now);
    }

    #[test]
    fn a_new_block_has_one_binding_per_line() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        write(&paths, "[appearance]\ntheme = \"neon\"\n");
        edit(
            &paths,
            &list(),
            Some(BlockDevice::Mac),
            BlockTarget::Last,
            &[change("x", action("app.stop_session"))],
        )
        .unwrap();
        assert_eq!(
            file(&paths),
            "[appearance]\ntheme = \"neon\"\n\n\
             [[keyboard.shortcuts]]\n\
             context = [\"session_list\"]\n\
             device = \"mac\"\n\
             bindings = {\n    x = \"app.stop_session\",\n}\n"
        );
    }

    #[test]
    fn inline_bindings_are_laid_out_one_per_line() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        // A one-line table, with the stray spaces Settings used to write.
        write(
            &paths,
            "[[keyboard.shortcuts]]\nbindings = { \"option+command+n\" = false , \"command+p\" = false }\n",
        );
        edit(
            &paths,
            &[],
            None,
            BlockTarget::Last,
            &[
                change("option+shift+command+n", OFF),
                change("shift+command+n", action("app.start_session_in_current_project")),
            ],
        )
        .unwrap();
        assert_eq!(
            file(&paths),
            "[[keyboard.shortcuts]]\nbindings = {\n\
             \x20   \"option+command+n\" = false,\n\
             \x20   \"command+p\" = false,\n\
             \x20   \"option+shift+command+n\" = false,\n\
             \x20   \"shift+command+n\" = \"app.start_session_in_current_project\",\n\
             }\n"
        );
        // Removing a binding takes its line; the rest stay as they are.
        edit(
            &paths,
            &[],
            None,
            BlockTarget::Last,
            &[change("shift+command+n", BindingEdit::Remove)],
        )
        .unwrap();
        assert_eq!(
            file(&paths),
            "[[keyboard.shortcuts]]\nbindings = {\n\
             \x20   \"option+command+n\" = false,\n\
             \x20   \"command+p\" = false,\n\
             \x20   \"option+shift+command+n\" = false,\n\
             }\n"
        );
        // Removing every binding removes the block.
        edit(
            &paths,
            &[],
            None,
            BlockTarget::Last,
            &[
                change("option+command+n", BindingEdit::Remove),
                change("command+p", BindingEdit::Remove),
                change("option+shift+command+n", BindingEdit::Remove),
            ],
        )
        .unwrap();
        assert_eq!(file(&paths), "");
    }

    #[test]
    fn a_block_goes_with_its_last_binding_unless_it_has_a_comment() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let remove = |index, context: &[ContextName]| {
            edit(
                &paths,
                context,
                None,
                BlockTarget::At(index),
                &[change("x", BindingEdit::Remove)],
            )
            .unwrap();
        };
        let kept = "[[keyboard.shortcuts]]\nbindings = { j = \"app.select_next_session\" }\n";
        // The first of two: the other starts the file.
        write(
            &paths,
            &format!(
                "[[keyboard.shortcuts]]\ncontext = [\"session_list\"]\nbindings = {{ x = \"app.stop_session\" }}\n\n{kept}"
            ),
        );
        remove(0, &list());
        assert_eq!(file(&paths), kept);
        // The only one, after another table.
        write(
            &paths,
            "[appearance]\ntheme = \"neon\"\n\n[[keyboard.shortcuts]]\nbindings = { x = \"app.stop_session\" }\n",
        );
        remove(0, &[]);
        assert_eq!(file(&paths), "[appearance]\ntheme = \"neon\"\n");
        // A comment on the binding is the binding's: it goes with it, and the block too.
        for bindings in [
            "bindings = {\n    # easier to reach\n    x = \"app.stop_session\",\n}\n",
            "bindings = { x = \"app.stop_session\" # easier to reach\n}\n",
            "[keyboard.shortcuts.bindings]\n# easier to reach\nx = \"app.stop_session\"\n",
        ] {
            write(&paths, &format!("[[keyboard.shortcuts]]\n{bindings}"));
            remove(0, &[]);
            assert_eq!(file(&paths), "", "{bindings}");
        }
        // One of the block's own (around its header, its context, or its bindings) keeps it. So does an edit that doesn't
        // touch it.
        for block in [
            "# mine\n[[keyboard.shortcuts]]\nbindings = { x = \"app.stop_session\" }\n",
            "[[keyboard.shortcuts]] # mine\nbindings = { x = \"app.stop_session\" }\n",
            "[[keyboard.shortcuts]]\nbindings = { x = \"app.stop_session\" } # mine\n",
            "[[keyboard.shortcuts]]\nbindings = {\n    x = \"app.stop_session\",\n    # mine\n}\n",
            "[[keyboard.shortcuts]]\n# mine\n[keyboard.shortcuts.bindings]\nx = \"app.stop_session\"\n",
        ] {
            write(&paths, &format!("{block}\n[[keyboard.shortcuts]]\nbindings = {{}}\n"));
            remove(0, &[]);
            let text = file(&paths);
            assert!(
                text.contains("# mine") && !text.contains("stop_session"),
                "{block}\n=>\n{text}"
            );
            let parsed: ClientFile = toml::from_str(&text).unwrap();
            assert_eq!(parsed.keyboard.shortcuts.len(), 2, "{text}");
        }
    }

    #[test]
    fn a_multi_line_table_keeps_its_comments() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let before = "\
[[keyboard.shortcuts]]
bindings = {
  # vim
  j = \"app.select_next_session\", # down
  k = \"app.select_previous_session\" # up
}
";
        write(&paths, before);
        edit(
            &paths,
            &[],
            None,
            BlockTarget::Last,
            &[change("x", action("app.stop_session"))],
        )
        .unwrap();
        let text = file(&paths);
        assert_eq!(
            text,
            "\
[[keyboard.shortcuts]]
bindings = {
  # vim
  j = \"app.select_next_session\", # down
  k = \"app.select_previous_session\", # up
    x = \"app.stop_session\",
}
"
        );
        let parsed: ClientFile = toml::from_str(&text).unwrap();
        assert_eq!(parsed.keyboard.shortcuts[0].bindings.len(), 3);
    }

    #[test]
    fn removing_from_a_missing_block_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        write(&paths, "[appearance]\ntheme = \"neon\"\n");
        edit(
            &paths,
            &[],
            None,
            BlockTarget::Last,
            &[change("command+k", BindingEdit::Remove)],
        )
        .unwrap();
        assert_eq!(file(&paths), "[appearance]\ntheme = \"neon\"\n");
    }

    #[test]
    fn a_result_the_reader_refuses_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        // An inline `keyboard` the edit can't extend: refused, the file as it was.
        let before = "keyboard = { shortcuts = 1 }\n";
        write(&paths, before);
        let result = edit(
            &paths,
            &[],
            None,
            BlockTarget::Last,
            &[change("command+k", action("app.start_session"))],
        );
        assert!(result.is_err());
        assert_eq!(file(&paths), before);
    }
}
